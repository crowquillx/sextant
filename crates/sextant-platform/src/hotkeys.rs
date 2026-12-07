//! Fallback global hotkeys read straight from evdev devices.
//!
//! For desktops without a GlobalShortcuts portal (or users who prefer not to
//! use it), this listens to `/dev/input/event*` keyboards and mice. It only
//! *observes*: devices are never grabbed, so every key still reaches the
//! compositor and the focused application. That also means a hotkey such as
//! `alt+d` is seen by the game too.
//!
//! Chords are matched by physical key position (evdev key codes resolved on
//! a US QWERTY layout, or on a [`Layout`] you pass in), with an exact
//! modifier match: `ctrl+d` does not fire while Shift is also held.
//!
//! ```no_run
//! use sextant_platform::hotkeys::{Binding, HotkeyEvent, HotkeyListener, WheelDirection};
//! use sextant_platform::Modifiers;
//!
//! let listener = HotkeyListener::spawn(vec![
//!     ("price-check".to_string(), Binding::Key("alt+d".parse()?)),
//!     ("stash-prev".to_string(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Up }),
//!     ("stash-next".to_string(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Down }),
//! ])?;
//! while let Ok(event) = listener.recv() {
//!     if let HotkeyEvent::Pressed { id } = &event { println!("{id} pressed"); }
//! }
//! # Ok::<(), sextant_platform::Error>(())
//! ```

use std::collections::{HashMap, HashSet};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use evdev::raw_stream::RawDevice;
use evdev::{KeyCode, RelativeAxisCode};

use crate::error::{Error, Result};
use crate::keys::{Chord, Modifiers};
use crate::layout::Layout;
use crate::wl::{self, WakerWrite};

/// What to tell a user whose account may not read `/dev/input/event*`.
pub const INPUT_GROUP_HINT: &str = "reading /dev/input/event* requires membership of the `input` group: run \
     `sudo usermod -aG input $USER` and log in again (note that this lets every program you run observe all \
     keystrokes; prefer the GlobalShortcuts portal where it exists)";

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const SYN_DROPPED: u16 = 3;
const REL_WHEEL: u16 = 8;
/// Name of our own uinput device, which must not feed back into hotkeys.
const OWN_DEVICE: &str = "Sextant virtual keyboard";

/// Scroll direction of a vertical mouse wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WheelDirection {
    /// Away from the user.
    Up,
    /// Towards the user.
    Down,
}

/// Something that can be bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Binding {
    /// A key chord; reported on press and on release.
    Key(Chord),
    /// Wheel movement while exactly `mods` are held; reported per detent.
    Wheel {
        /// Modifiers that must be held (may be empty).
        mods: Modifiers,
        /// Scroll direction.
        direction: WheelDirection,
    },
}

/// A hotkey firing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The chord's key went down with exactly its modifiers held.
    Pressed {
        /// The binding's id.
        id: String,
    },
    /// The chord's key was released (or its device disappeared).
    Released {
        /// The binding's id.
        id: String,
    },
    /// The wheel moved while the binding's modifiers were held.
    Wheel {
        /// The binding's id.
        id: String,
        /// Scroll direction.
        direction: WheelDirection,
        /// Number of detents in this report (normally 1).
        steps: u32,
    },
}

/// A low-level input report fed to the [`ChordMatcher`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawInput {
    /// `EV_KEY`: `value` 0 = release, 1 = press, 2 = auto-repeat.
    Key {
        /// evdev key code.
        code: u16,
        /// Key state.
        value: i32,
    },
    /// `REL_WHEEL`: positive is up.
    Wheel {
        /// Signed number of detents.
        delta: i32,
    },
}

enum Resolved {
    Key {
        code: u16,
        mods: Modifiers,
    },
    Wheel {
        mods: Modifiers,
        direction: WheelDirection,
    },
}

/// The hotkey state machine, independent of any device I/O.
///
/// Devices are identified by caller-chosen numbers; modifier state is the
/// union over all devices (Ctrl on the keyboard + wheel on the mouse).
pub struct ChordMatcher {
    bindings: Vec<(String, Resolved)>,
    /// Modifier key codes currently down, per device.
    modifiers_down: HashMap<u32, HashSet<u16>>,
    /// Bindings currently pressed: binding index -> (device, key code).
    active: HashMap<usize, (u32, u16)>,
}

impl std::fmt::Debug for ChordMatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChordMatcher")
            .field("bindings", &self.bindings.len())
            .finish()
    }
}

impl ChordMatcher {
    /// Builds a matcher. Key chords are resolved to key codes through
    /// `layout` when given, else on US QWERTY.
    pub fn new(bindings: Vec<(String, Binding)>, layout: Option<&Layout>) -> Result<ChordMatcher> {
        let mut resolved = Vec::with_capacity(bindings.len());
        for (id, binding) in bindings {
            let entry = match binding {
                Binding::Wheel { mods, direction } => Resolved::Wheel { mods, direction },
                Binding::Key(chord) => {
                    let from_layout = layout
                        .and_then(|l| l.find_key(chord.key))
                        .map(|pos| pos.evdev() as u16);
                    let code = from_layout
                        .or_else(|| chord.key.evdev_us().map(|(code, _)| code))
                        .ok_or_else(|| Error::Unmappable(format!("`{chord}` (hotkey `{id}`)")))?;
                    Resolved::Key {
                        code,
                        mods: chord.mods,
                    }
                }
            };
            resolved.push((id, entry));
        }
        Ok(ChordMatcher {
            bindings: resolved,
            modifiers_down: HashMap::new(),
            active: HashMap::new(),
        })
    }

    /// The modifiers currently held on any device.
    pub fn held_modifiers(&self) -> Modifiers {
        self.modifiers_down
            .values()
            .flatten()
            .filter_map(|code| Modifiers::from_evdev(*code))
            .fold(Modifiers::NONE, Modifiers::with)
    }

    /// Feeds one input report from `device`; returns the hotkey events it causes.
    pub fn feed(&mut self, device: u32, input: RawInput) -> Vec<HotkeyEvent> {
        let mut events = Vec::new();
        match input {
            RawInput::Key { code, value } if Modifiers::from_evdev(code).is_some() => {
                let down = self.modifiers_down.entry(device).or_default();
                match value {
                    0 => {
                        down.remove(&code);
                    }
                    1 => {
                        down.insert(code);
                    }
                    _ => {}
                }
            }
            RawInput::Key { code, value: 1 } => {
                let held = self.held_modifiers();
                for (index, (id, binding)) in self.bindings.iter().enumerate() {
                    if matches!(binding, Resolved::Key { code: c, mods } if *c == code && *mods == held)
                        && !self.active.contains_key(&index)
                    {
                        self.active.insert(index, (device, code));
                        events.push(HotkeyEvent::Pressed { id: id.clone() });
                    }
                }
            }
            RawInput::Key { code, value: 0 } => {
                let bindings = &self.bindings;
                self.active.retain(|index, (dev, key)| {
                    if *dev == device && *key == code {
                        events.push(HotkeyEvent::Released {
                            id: bindings[*index].0.clone(),
                        });
                        false
                    } else {
                        true
                    }
                });
            }
            RawInput::Key { .. } => {}
            RawInput::Wheel { delta } if delta != 0 => {
                let held = self.held_modifiers();
                let moved = if delta > 0 {
                    WheelDirection::Up
                } else {
                    WheelDirection::Down
                };
                for (id, binding) in &self.bindings {
                    if matches!(binding, Resolved::Wheel { mods, direction } if *mods == held && *direction == moved)
                    {
                        events.push(HotkeyEvent::Wheel {
                            id: id.clone(),
                            direction: moved,
                            steps: delta.unsigned_abs(),
                        });
                    }
                }
            }
            RawInput::Wheel { .. } => {}
        }
        events
    }

    /// Replaces a device's modifier state (after `SYN_DROPPED` or on open).
    pub fn sync_modifiers(&mut self, device: u32, keys_down: impl IntoIterator<Item = u16>) {
        let down = keys_down
            .into_iter()
            .filter(|code| Modifiers::from_evdev(*code).is_some())
            .collect();
        self.modifiers_down.insert(device, down);
    }

    /// Forgets a device: its modifiers are released and its pressed hotkeys
    /// report [`HotkeyEvent::Released`].
    pub fn remove_device(&mut self, device: u32) -> Vec<HotkeyEvent> {
        self.modifiers_down.remove(&device);
        let mut events = Vec::new();
        let bindings = &self.bindings;
        self.active.retain(|index, (dev, _)| {
            if *dev == device {
                events.push(HotkeyEvent::Released {
                    id: bindings[*index].0.clone(),
                });
                false
            } else {
                true
            }
        });
        events
    }
}

/// A background evdev listener reporting configured hotkeys.
pub struct HotkeyListener {
    events: Receiver<HotkeyEvent>,
    held: Arc<AtomicU8>,
    waker: WakerWrite,
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
    devices: usize,
}

impl std::fmt::Debug for HotkeyListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotkeyListener")
            .field("devices", &self.devices)
            .finish()
    }
}

struct OpenDevice {
    id: u32,
    path: PathBuf,
    device: RawDevice,
}

/// Opens a device if it is a keyboard or a wheel mouse. `Ok(None)` means "not interesting".
fn open_device(path: &Path) -> std::io::Result<Option<RawDevice>> {
    let device = RawDevice::open(path)?;
    if device.name() == Some(OWN_DEVICE) {
        return Ok(None);
    }
    let keyboard = device
        .supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::KEY_A) || keys.contains(KeyCode::KEY_LEFTCTRL));
    let wheel = device
        .supported_relative_axes()
        .is_some_and(|axes| axes.contains(RelativeAxisCode::REL_WHEEL));
    if !keyboard && !wheel {
        return Ok(None);
    }
    rustix::fs::fcntl_setfl(
        device.as_fd(),
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK,
    )?;
    Ok(Some(device))
}

fn event_nodes(dir: &Path) -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("event"))
        })
        .collect();
    nodes.sort();
    nodes
}

struct Worker {
    matcher: ChordMatcher,
    devices: Vec<OpenDevice>,
    next_id: u32,
    tx: Sender<HotkeyEvent>,
    held: Arc<AtomicU8>,
}

impl Worker {
    /// Opens every not-yet-open event node. Returns (opened, permission failures).
    fn scan(&mut self, dir: &Path) -> (usize, usize) {
        let (mut opened, mut denied) = (0, 0);
        for path in event_nodes(dir) {
            if self.devices.iter().any(|d| d.path == path) {
                continue;
            }
            match open_device(&path) {
                Ok(Some(device)) => {
                    let id = self.next_id;
                    self.next_id += 1;
                    if let Ok(keys) = device.get_key_state() {
                        self.matcher
                            .sync_modifiers(id, keys.iter().map(|key| key.code()));
                    }
                    self.devices.push(OpenDevice { id, path, device });
                    opened += 1;
                }
                Ok(None) => {}
                Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
                Err(_) => {}
            }
        }
        self.publish_held();
        (opened, denied)
    }

    fn publish_held(&self) {
        self.held
            .store(self.matcher.held_modifiers().bits(), Ordering::Relaxed);
    }

    fn emit(&self, events: Vec<HotkeyEvent>) {
        for event in events {
            let _ = self.tx.send(event);
        }
    }

    /// Drains one device. Returns false when the device is gone.
    fn drain(&mut self, index: usize) -> bool {
        let entry = &mut self.devices[index];
        let id = entry.id;
        loop {
            let batch: Vec<(u16, u16, i32)> = match entry.device.fetch_events() {
                Ok(events) => events
                    .map(|e| (e.event_type().0, e.code(), e.value()))
                    .collect(),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return true,
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            };
            if batch.is_empty() {
                return true;
            }
            for (kind, code, value) in batch {
                let events = match (kind, code) {
                    (EV_KEY, _) => self.matcher.feed(id, RawInput::Key { code, value }),
                    (EV_REL, REL_WHEEL) => self.matcher.feed(id, RawInput::Wheel { delta: value }),
                    (EV_SYN, SYN_DROPPED) => {
                        // The kernel dropped events: re-read which modifiers are down.
                        if let Ok(keys) = entry.device.get_key_state() {
                            self.matcher
                                .sync_modifiers(id, keys.iter().map(|key| key.code()));
                        }
                        Vec::new()
                    }
                    _ => Vec::new(),
                };
                for event in events {
                    let _ = self.tx.send(event);
                }
            }
            self.held
                .store(self.matcher.held_modifiers().bits(), Ordering::Relaxed);
        }
    }
}

impl HotkeyListener {
    /// Starts listening on all keyboards and mice, resolving chords on US QWERTY.
    pub fn spawn(bindings: Vec<(String, Binding)>) -> Result<HotkeyListener> {
        Self::spawn_in(Path::new("/dev/input"), ChordMatcher::new(bindings, None)?)
    }

    /// Starts listening with chords resolved through the given layout.
    pub fn spawn_with_layout(
        bindings: Vec<(String, Binding)>,
        layout: &Layout,
    ) -> Result<HotkeyListener> {
        Self::spawn_in(
            Path::new("/dev/input"),
            ChordMatcher::new(bindings, Some(layout))?,
        )
    }

    fn spawn_in(dir: &Path, matcher: ChordMatcher) -> Result<HotkeyListener> {
        let (tx, events) = channel();
        let held = Arc::new(AtomicU8::new(0));
        let mut worker = Worker {
            matcher,
            devices: Vec::new(),
            next_id: 0,
            tx,
            held: Arc::clone(&held),
        };
        let (opened, denied) = worker.scan(dir);
        if opened == 0 && denied > 0 {
            return Err(Error::denied("/dev/input/event*", INPUT_GROUP_HINT));
        }
        // Hotplug: new nodes appear (CREATE) root-only and become readable
        // once udev has applied permissions (ATTRIB).
        let inotify = watch_directory(dir).ok();
        let (wake_read, waker) = wl::waker()?;
        let (stop, stop_rx) = channel::<()>();
        let dir = dir.to_path_buf();
        let thread = std::thread::Builder::new()
            .name("sextant-hotkeys".into())
            .spawn(move || {
                loop {
                    let ready = {
                        let mut fds = vec![wake_read.fd()];
                        if let Some(inotify) = &inotify {
                            fds.push(inotify.as_fd());
                        }
                        fds.extend(worker.devices.iter().map(|d| d.device.as_fd()));
                        // Without inotify, fall back to rescanning periodically.
                        let timeout = inotify.is_none().then_some(Duration::from_secs(3));
                        match wl::poll_readable(&fds, timeout) {
                            Ok(ready) => ready,
                            Err(_) => return,
                        }
                    };
                    if stop_rx.try_recv().is_ok() {
                        return;
                    }
                    let fixed = 1 + usize::from(inotify.is_some());
                    let mut rescan = inotify.is_none();
                    if let Some(inotify) = &inotify
                        && ready[1]
                    {
                        let mut buf = [0u8; 4096];
                        while matches!(rustix::io::read(inotify, &mut buf), Ok(n) if n > 0) {}
                        rescan = true;
                    }
                    let mut gone = Vec::new();
                    for index in 0..worker.devices.len() {
                        if ready.get(fixed + index).copied().unwrap_or(false)
                            && !worker.drain(index)
                        {
                            gone.push(index);
                        }
                    }
                    for index in gone.into_iter().rev() {
                        let device = worker.devices.remove(index);
                        let released = worker.matcher.remove_device(device.id);
                        worker.emit(released);
                        worker.publish_held();
                    }
                    if rescan {
                        worker.scan(&dir);
                    }
                }
            })?;
        Ok(HotkeyListener {
            events,
            held,
            waker,
            stop,
            thread: Some(thread),
            devices: opened,
        })
    }

    /// How many input devices were opened at start-up.
    pub fn device_count(&self) -> usize {
        self.devices
    }

    /// The modifiers physically held right now (useful as the `held`
    /// argument of [`KeySender::tap_clean`](crate::input::KeySender::tap_clean)).
    pub fn held_modifiers(&self) -> Modifiers {
        Modifiers::from_bits(self.held.load(Ordering::Relaxed))
    }

    /// Waits until none of `mods` is physically held. Returns false on timeout.
    pub fn wait_released(&self, mods: Modifiers, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self
                .held_modifiers()
                .without(Modifiers::ALL.without(mods))
                .is_empty()
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Blocks until the next hotkey event.
    pub fn recv(&self) -> Result<HotkeyEvent> {
        self.events
            .recv()
            .map_err(|_| Error::Disconnected("hotkey listener stopped".into()))
    }

    /// Waits up to `timeout` for the next hotkey event; `Ok(None)` on timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<HotkeyEvent>> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Ok(Some(event)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Error::Disconnected("hotkey listener stopped".into()))
            }
        }
    }

    /// Returns a pending hotkey event without blocking.
    pub fn try_recv(&self) -> Result<Option<HotkeyEvent>> {
        match self.events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(Error::Disconnected("hotkey listener stopped".into()))
            }
        }
    }
}

impl Drop for HotkeyListener {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch_directory(dir: &Path) -> Result<OwnedFd> {
    use rustix::fs::inotify;
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    inotify::add_watch(
        &fd,
        dir,
        inotify::WatchFlags::CREATE | inotify::WatchFlags::ATTRIB,
    )?;
    Ok(fd)
}

/// Whether the current user can read at least one `/dev/input/event*` node.
/// `Ok(false)` means there are devices but none is readable.
pub fn can_read_input_devices() -> bool {
    let nodes = event_nodes(Path::new("/dev/input"));
    nodes.is_empty() || nodes.iter().any(|path| std::fs::File::open(path).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KBD: u32 = 0;
    const MOUSE: u32 = 1;
    const LCTRL: u16 = 29;
    const RCTRL: u16 = 97;
    const LSHIFT: u16 = 42;
    const LALT: u16 = 56;
    const KEY_D: u16 = 32;
    const KEY_F5: u16 = 63;

    fn matcher() -> ChordMatcher {
        ChordMatcher::new(
            vec![
                ("price".into(), Binding::Key("alt+d".parse().unwrap())),
                ("adv".into(), Binding::Key("ctrl+alt+d".parse().unwrap())),
                ("hideout".into(), Binding::Key("f5".parse().unwrap())),
                (
                    "prev".into(),
                    Binding::Wheel {
                        mods: Modifiers::CTRL,
                        direction: WheelDirection::Up,
                    },
                ),
                (
                    "next".into(),
                    Binding::Wheel {
                        mods: Modifiers::CTRL,
                        direction: WheelDirection::Down,
                    },
                ),
            ],
            None,
        )
        .unwrap()
    }

    fn key(code: u16, value: i32) -> RawInput {
        RawInput::Key { code, value }
    }

    fn pressed(id: &str) -> HotkeyEvent {
        HotkeyEvent::Pressed { id: id.into() }
    }

    fn released(id: &str) -> HotkeyEvent {
        HotkeyEvent::Released { id: id.into() }
    }

    #[test]
    fn chord_press_and_release() {
        let mut m = matcher();
        assert!(m.feed(KBD, key(LALT, 1)).is_empty());
        assert_eq!(m.held_modifiers(), Modifiers::ALT);
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("price")]);
        // Auto-repeat does not re-fire.
        assert!(m.feed(KBD, key(KEY_D, 2)).is_empty());
        // Letting go of the modifier first keeps the hotkey down until its key is released.
        assert!(m.feed(KBD, key(LALT, 0)).is_empty());
        assert_eq!(m.feed(KBD, key(KEY_D, 0)), vec![released("price")]);
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
    }

    #[test]
    fn modifiers_must_match_exactly() {
        let mut m = matcher();
        m.feed(KBD, key(LALT, 1));
        m.feed(KBD, key(LSHIFT, 1));
        assert!(m.feed(KBD, key(KEY_D, 1)).is_empty());
        assert!(m.feed(KBD, key(KEY_D, 0)).is_empty());
        m.feed(KBD, key(LSHIFT, 0));
        m.feed(KBD, key(RCTRL, 1));
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("adv")]);
        assert_eq!(m.feed(KBD, key(KEY_D, 0)), vec![released("adv")]);
        // Bare key without modifiers.
        m.feed(KBD, key(RCTRL, 0));
        m.feed(KBD, key(LALT, 0));
        assert!(m.feed(KBD, key(KEY_D, 1)).is_empty());
        m.feed(KBD, key(KEY_D, 0));
        assert_eq!(m.feed(KBD, key(KEY_F5, 1)), vec![pressed("hideout")]);
        assert_eq!(m.feed(KBD, key(KEY_F5, 0)), vec![released("hideout")]);
    }

    #[test]
    fn left_and_right_modifiers_are_tracked_separately() {
        let mut m = matcher();
        m.feed(KBD, key(LCTRL, 1));
        m.feed(KBD, key(RCTRL, 1));
        m.feed(KBD, key(LCTRL, 0));
        assert_eq!(m.held_modifiers(), Modifiers::CTRL);
        m.feed(KBD, key(RCTRL, 0));
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
    }

    #[test]
    fn ctrl_wheel_across_devices() {
        let mut m = matcher();
        assert!(m.feed(MOUSE, RawInput::Wheel { delta: 1 }).is_empty());
        m.feed(KBD, key(LCTRL, 1));
        assert_eq!(
            m.feed(MOUSE, RawInput::Wheel { delta: 1 }),
            vec![HotkeyEvent::Wheel {
                id: "prev".into(),
                direction: WheelDirection::Up,
                steps: 1
            }]
        );
        assert_eq!(
            m.feed(MOUSE, RawInput::Wheel { delta: -2 }),
            vec![HotkeyEvent::Wheel {
                id: "next".into(),
                direction: WheelDirection::Down,
                steps: 2
            }]
        );
        m.feed(KBD, key(LSHIFT, 1));
        assert!(m.feed(MOUSE, RawInput::Wheel { delta: -1 }).is_empty());
        assert!(m.feed(MOUSE, RawInput::Wheel { delta: 0 }).is_empty());
    }

    #[test]
    fn unplugging_releases_keys_and_modifiers() {
        let mut m = matcher();
        m.feed(KBD, key(LALT, 1));
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("price")]);
        assert_eq!(m.remove_device(KBD), vec![released("price")]);
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
        assert!(m.feed(KBD, key(KEY_D, 0)).is_empty());
    }

    #[test]
    fn sync_replaces_modifier_state() {
        let mut m = matcher();
        m.feed(KBD, key(LALT, 1));
        m.sync_modifiers(KBD, [LCTRL, KEY_D]);
        assert_eq!(m.held_modifiers(), Modifiers::CTRL);
        m.sync_modifiers(KBD, []);
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
    }

    #[test]
    fn unmappable_chord_is_an_error() {
        let err = ChordMatcher::new(
            vec![("x".into(), Binding::Key("ctrl+é".parse().unwrap()))],
            None,
        );
        assert!(matches!(err, Err(Error::Unmappable(_))));
    }

    #[test]
    fn listener_on_empty_directory_starts_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let listener = HotkeyListener::spawn_in(dir.path(), matcher()).unwrap();
        assert_eq!(listener.device_count(), 0);
        assert_eq!(listener.held_modifiers(), Modifiers::NONE);
        assert!(listener.wait_released(Modifiers::ALL, Duration::from_millis(10)));
        assert_eq!(listener.try_recv().unwrap(), None);
    }
}
