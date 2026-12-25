//! Fallback global hotkeys read straight from evdev devices.
//!
//! For desktops without a GlobalShortcuts portal (or users who prefer not to
//! use it), this listens to `/dev/input/event*` keyboards and mice. It only
//! *observes*: devices are never grabbed, so every key still reaches the
//! compositor and the focused application. That also means a hotkey such as
//! `alt+d` is seen by the game too.
//!
//! Chords are matched by evdev key code with an exact modifier match:
//! `ctrl+d` does not fire while Shift is also held. Which key code a chord
//! means is decided by the seat's keyboard layout ([`HotkeyListener::spawn`]
//! asks the compositor for it), so `alt+q` fires on the key labelled Q on
//! AZERTY as it does through the GlobalShortcuts portal;
//! [`HotkeyListener::keymap_source`] says whether the seat layout was
//! available. Mouse buttons (`mouse4`, `ctrl+mouse3`) and numpad keys are
//! identified by their fixed codes.
//!
//! Permission is a state, not a surprise: [`input_access`] says whether the
//! devices are readable and what to do when they are not, and a running
//! listener reports [`HotkeyListener::state`].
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

use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use evdev::raw_stream::RawDevice;
use evdev::{KeyCode, RelativeAxisCode};

use crate::error::{Error, Result};
use crate::input::KeymapSource;
use crate::keys::Modifiers;
use crate::layout::Layout;
use crate::status::BackendState;
use crate::wl::{self, WakerWrite};

pub use crate::hotkeys_common::{
    Binding, ChordMatcher, HotkeyEvent, HotkeyOptions, InputAccess, RawInput, SwallowSwitch,
    WheelDirection,
};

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

/// A background evdev listener reporting configured hotkeys.
pub struct HotkeyListener {
    events: Receiver<HotkeyEvent>,
    held: Arc<AtomicU8>,
    waker: WakerWrite,
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
    devices: usize,
    counts: Arc<Counts>,
    keymap: KeymapSource,
}

/// Live device counts shared with the worker thread.
#[derive(Default)]
struct Counts {
    open: AtomicUsize,
    denied: AtomicUsize,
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

/// What the kernel queues for us, as `(event type, bits of the codes let through)`, one bit a
/// code; type 0 holds the types themselves. Everything [`Worker::drain`] acts on must be here:
/// keys and buttons (no mask of their own, so all of them pass) and the wheel. `EV_SYN`, and with
/// it `SYN_DROPPED`, is never held back by the kernel.
///
/// A bitmap is one `usize`, because the kernel takes only whole longs; codes past its end are
/// held back, and `REL_CNT` and `EV_CNT` both fit.
const EVENT_MASKS: [(u16, usize); 2] = [
    (EV_REL, 1 << REL_WHEEL),
    (EV_SYN, 1 << EV_SYN | 1 << EV_KEY | 1 << EV_REL),
];

/// The kernel's `struct input_mask`.
#[repr(C)]
struct InputMask {
    kind: u32,
    codes_size: u32,
    codes_ptr: u64,
}

const EVIOCSMASK: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<InputMask>(b'E', 0x93);

/// Asks the kernel to queue only the events of [`EVENT_MASKS`] for this open file; other readers
/// of the device are not affected. A mouse reports motion up to 8000 times a second, and each
/// report would wake the thread to throw it away. A kernel without event masks (before 4.4)
/// refuses, and then everything is read and sorted out here, only at a higher price.
fn mask_events(device: &RawDevice) {
    for (kind, codes) in EVENT_MASKS {
        let mask = InputMask { kind: kind.into(), codes_size: size_of_val(&codes) as u32, codes_ptr: (&raw const codes).addr() as u64 };
        // SAFETY: EVIOCSMASK reads an `input_mask` and the `codes_size` bytes at `codes_ptr`,
        // and `codes` outlives the call.
        let _ = unsafe { rustix::ioctl::ioctl(device.as_fd(), rustix::ioctl::Setter::<EVIOCSMASK, InputMask>::new(mask)) };
    }
}

/// Opens a device if it is a keyboard or a mouse. `Ok(None)` means "not interesting".
fn open_device(path: &Path) -> std::io::Result<Option<RawDevice>> {
    let device = RawDevice::open(path)?;
    if !is_keyboard_or_mouse(&device) {
        return Ok(None);
    }
    rustix::fs::fcntl_setfl(
        device.as_fd(),
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK,
    )?;
    mask_events(&device);
    Ok(Some(device))
}

/// A keyboard or a mouse other than our own virtual one: the devices hotkeys are read from.
fn is_keyboard_or_mouse(device: &RawDevice) -> bool {
    if device.name() == Some(OWN_DEVICE) {
        return false;
    }
    let keyboard = device
        .supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::KEY_A) || keys.contains(KeyCode::KEY_LEFTCTRL));
    let wheel = device
        .supported_relative_axes()
        .is_some_and(|axes| axes.contains(RelativeAxisCode::REL_WHEEL));
    let buttons = device
        .supported_keys()
        .is_some_and(|keys| keys.contains(KeyCode::BTN_LEFT));
    keyboard || wheel || buttons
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

/// Told of every press of an evdev button code (see [`HotkeyListener::spawn_button_observer`]).
pub(crate) type ButtonHook = Box<dyn FnMut(u16) + Send>;

struct Worker {
    matcher: ChordMatcher,
    on_button: Option<ButtonHook>,
    devices: Vec<OpenDevice>,
    next_id: u32,
    tx: Sender<HotkeyEvent>,
    held: Arc<AtomicU8>,
    counts: Arc<Counts>,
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
        self.counts.open.store(self.devices.len(), Ordering::Relaxed);
        self.counts.denied.store(denied, Ordering::Relaxed);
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
                if kind == EV_KEY
                    && value == 1
                    && let Some(hook) = &mut self.on_button
                {
                    hook(code);
                }
                let events = match (kind, code) {
                    (EV_KEY, _) => self.matcher.feed(id, RawInput::Key { code, value }),
                    (EV_REL, REL_WHEEL) => self.matcher.feed(id, RawInput::Wheel { delta: value }),
                    (EV_SYN, SYN_DROPPED) => {
                        // The kernel dropped events: re-read which keys are down.
                        match entry.device.get_key_state() {
                            Ok(keys) => self.matcher.resync_device(id, keys.iter().map(|key| key.code())),
                            Err(_) => Vec::new(),
                        }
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
    /// Starts listening on all keyboards and mice, resolving chords through
    /// the seat's keyboard layout (asked from the Wayland compositor).
    ///
    /// When the seat's layout cannot be had (no Wayland session, or the seat
    /// has no keyboard) chords are resolved on US QWERTY and
    /// [`keymap_source`](Self::keymap_source) says so.
    pub fn spawn(bindings: Vec<(String, Binding)>) -> Result<HotkeyListener> {
        let chosen = crate::input::best_layout()?;
        Self::spawn_in(
            Path::new("/dev/input"),
            ChordMatcher::new(bindings, Some(&chosen.layout))?,
            chosen.source,
        )
    }

    /// Like [`spawn`](Self::spawn), with options. The evdev listener only
    /// observes, so [`HotkeyOptions::swallow`] is refused with
    /// [`Error::Unsupported`] here: bind the key through the compositor (or
    /// the GlobalShortcuts portal) to keep it from the game.
    pub fn spawn_with_options(
        bindings: Vec<(String, Binding)>,
        options: HotkeyOptions,
    ) -> Result<HotkeyListener> {
        if options.swallow {
            return Err(Error::unsupported(
                "swallowing hotkeys",
                "the evdev listener can only observe keys; bind the hotkey in the compositor (or \
                 through the GlobalShortcuts portal) to keep it from reaching the game",
            ));
        }
        Self::spawn(bindings)
    }

    /// Starts listening with chords resolved by US QWERTY key position,
    /// whatever the active layout.
    pub fn spawn_us(bindings: Vec<(String, Binding)>) -> Result<HotkeyListener> {
        Self::spawn_in(
            Path::new("/dev/input"),
            ChordMatcher::new(bindings, None)?,
            KeymapSource::GeneratedUs,
        )
    }

    /// Starts listening with chords resolved through the given layout.
    pub fn spawn_with_layout(
        bindings: Vec<(String, Binding)>,
        layout: &Layout,
    ) -> Result<HotkeyListener> {
        Self::spawn_in(
            Path::new("/dev/input"),
            ChordMatcher::new(bindings, Some(layout))?,
            KeymapSource::Seat,
        )
    }

    /// Starts a listener without bindings, for observing which modifiers
    /// are physically held ([`held_modifiers`](Self::held_modifiers),
    /// [`wait_released`](Self::wait_released)).
    pub fn spawn_observer() -> Result<HotkeyListener> {
        // The same layout as the hotkey listener: with Alt and Super swapped, the key held is
        // Alt to both, and the wait for it to come up waits for the right key.
        match crate::input::best_layout() {
            Ok(chosen) => Self::spawn_in(Path::new("/dev/input"), ChordMatcher::new(Vec::new(), Some(&chosen.layout))?, chosen.source),
            Err(_) => Self::spawn_us(Vec::new()),
        }
    }

    /// Starts a listener without bindings that tells `on_button` of every key or button press,
    /// by evdev code: what sees clicks in a game no other way reports
    /// ([`crate::clicks::ClickWatcher`]). Fails when no input device can be read.
    pub(crate) fn spawn_button_observer(on_button: ButtonHook) -> Result<HotkeyListener> {
        Self::spawn_hooked(Path::new("/dev/input"), ChordMatcher::new(Vec::new(), None)?, KeymapSource::GeneratedUs, Some(on_button))
    }

    fn spawn_in(dir: &Path, matcher: ChordMatcher, keymap: KeymapSource) -> Result<HotkeyListener> {
        Self::spawn_hooked(dir, matcher, keymap, None)
    }

    fn spawn_hooked(dir: &Path, matcher: ChordMatcher, keymap: KeymapSource, on_button: Option<ButtonHook>) -> Result<HotkeyListener> {
        let (tx, events) = channel();
        let held = Arc::new(AtomicU8::new(0));
        let counts = Arc::new(Counts::default());
        let mut worker = Worker {
            matcher,
            on_button,
            devices: Vec::new(),
            next_id: 0,
            tx,
            held: Arc::clone(&held),
            counts: Arc::clone(&counts),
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
                        worker
                            .counts
                            .open
                            .store(worker.devices.len(), Ordering::Relaxed);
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
            counts,
            keymap,
        })
    }

    /// The evdev listener never swallows, so there is nothing to turn on or
    /// off; this exists so callers need no `cfg` (see the Windows listener).
    pub fn set_swallowing(&self, _on: bool) {}

    /// An inert [`SwallowSwitch`], for the same reason.
    pub fn swallow_switch(&self) -> SwallowSwitch {
        SwallowSwitch::default()
    }

    /// How many input devices were opened at start-up.
    pub fn device_count(&self) -> usize {
        self.devices
    }

    /// How many input devices are open right now (devices come and go).
    pub fn open_devices(&self) -> usize {
        self.counts.open.load(Ordering::Relaxed)
    }

    /// Where the layout used to resolve chords came from.
    /// [`KeymapSource::GeneratedUs`] means chords fire by US key position.
    pub fn keymap_source(&self) -> KeymapSource {
        self.keymap
    }

    /// How well the listener works right now, for a settings page.
    pub fn state(&self) -> BackendState {
        let open = self.open_devices();
        let denied = self.counts.denied.load(Ordering::Relaxed);
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return BackendState::unavailable(
                "the hotkey listener thread stopped",
                "restart Sextant",
            );
        }
        if open == 0 {
            return if denied > 0 {
                BackendState::unavailable(
                    "no input device can be read",
                    input_access().remedy().unwrap_or(INPUT_GROUP_HINT),
                )
            } else {
                BackendState::degraded_with(
                    "no keyboard or mouse is connected; hotkeys start working when one is plugged in",
                    "connect a keyboard",
                )
            };
        }
        if self.keymap == KeymapSource::GeneratedUs {
            return BackendState::degraded(
                "the seat's keyboard layout is unknown, so chords fire by US QWERTY key position",
            );
        }
        if denied > 0 {
            return BackendState::degraded(if denied == 1 {
                "1 input device cannot be read and is ignored".to_owned()
            } else {
                format!("{denied} input devices cannot be read and are ignored")
            });
        }
        BackendState::Working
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

/// How the account relates to the `input` group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Membership {
    /// The running process has the group.
    Active,
    /// The account was added to the group, but this login session predates it.
    PendingLogin,
    /// The account is not in the group.
    Absent,
    /// The system has no `input` group, or it could not be determined.
    Unknown,
}

/// Parses `/etc/group` for the `input` group: its gid and listed members.
pub(crate) fn parse_input_group(group_file: &str) -> Option<(u32, Vec<String>)> {
    group_file.lines().find_map(|line| {
        let mut fields = line.split(':');
        if fields.next()? != "input" {
            return None;
        }
        let gid = fields.nth(1)?.parse().ok()?;
        let members = fields
            .next()
            .unwrap_or_default()
            .split(',')
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .collect();
        Some((gid, members))
    })
}

pub(crate) fn membership(
    group_file: &str,
    process_groups: &[u32],
    user: Option<&str>,
) -> Membership {
    let Some((gid, members)) = parse_input_group(group_file) else {
        return Membership::Unknown;
    };
    if process_groups.contains(&gid) {
        Membership::Active
    } else if user.is_some_and(|user| members.iter().any(|m| m == user)) {
        Membership::PendingLogin
    } else {
        Membership::Absent
    }
}

/// The remedy fitting the account's relation to the `input` group.
pub(crate) fn remedy_for(membership: Membership) -> String {
    match membership {
        Membership::PendingLogin => "your account is already in the `input` group, but this login session started before that: log out and in again (or reboot)"
            .to_string(),
        Membership::Active => "this process is in the `input` group and the devices still refuse to open; check the device permissions with `ls -l /dev/input/` (they should be `root input rw-rw----`) and whether a sandbox (Flatpak, Snap) hides them"
            .to_string(),
        Membership::Absent | Membership::Unknown => INPUT_GROUP_HINT.to_string(),
    }
}

fn current_membership() -> Membership {
    let Ok(group_file) = std::fs::read_to_string("/etc/group") else {
        return Membership::Unknown;
    };
    let mut groups: Vec<u32> = rustix::process::getgroups()
        .map(|groups| groups.into_iter().map(|g| g.as_raw()).collect())
        .unwrap_or_default();
    groups.push(rustix::process::getegid().as_raw());
    let user = std::env::var("USER").ok().filter(|u| !u.is_empty());
    membership(&group_file, &groups, user.as_deref())
}

fn input_access_in(dir: &Path, membership: impl FnOnce() -> Membership) -> InputAccess {
    let nodes = event_nodes(dir);
    if nodes.is_empty() {
        return InputAccess::NoDevices;
    }
    let (mut readable, mut denied) = (0, 0);
    for node in &nodes {
        match std::fs::File::open(node) {
            // A game controller anyone logged in may read says nothing about the keyboard.
            Ok(_) => match RawDevice::open(node) {
                Ok(device) if !is_keyboard_or_mouse(&device) => {}
                _ => readable += 1,
            },
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
            Err(_) => {}
        }
    }
    if readable > 0 {
        InputAccess::Granted { readable, denied }
    } else if denied > 0 {
        InputAccess::Denied {
            remedy: remedy_for(membership()),
        }
    } else {
        InputAccess::NoDevices
    }
}

/// Queries the evdev permission state. Cheap enough to call whenever the
/// settings page is shown; opens each event node read-only and closes it.
pub fn input_access() -> InputAccess {
    input_access_in(Path::new("/dev/input"), current_membership)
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

    /// The kernel's rule (`__evdev_is_filtered` in drivers/input/evdev.c) with our masks set.
    fn queued(kind: u16, code: u16) -> bool {
        let bits = |kind| EVENT_MASKS.iter().find(|(k, _)| *k == kind).map(|(_, bits)| *bits);
        let passes = |bits: Option<usize>, code: u16| bits.is_none_or(|bits| bits.checked_shr(code.into()).unwrap_or(0) & 1 == 1);
        kind == EV_SYN || passes(bits(EV_SYN), kind) && passes(bits(kind), code)
    }

    #[test]
    fn the_kernel_queues_only_what_is_read() {
        // Of the relative axes only REL_WHEEL (8): not X and Y (0, 1), the horizontal wheel (6),
        // REL_MISC (9), or the high resolution wheels (11, 12) sent along with every detent.
        assert_eq!((0..=0xf).filter(|code| queued(EV_REL, *code)).collect::<Vec<_>>(), [8]);
        // Every key and button up to KEY_MAX, and every EV_SYN code: SYN_REPORT and SYN_DROPPED.
        assert!((0..=0x2ff).all(|code| queued(EV_KEY, code)));
        assert!((0..=0xf).all(|code| queued(EV_SYN, code)));
        // No other type: EV_ABS (3), EV_MSC (4, the scan code sent along with a key), EV_LED (17)...
        assert_eq!((0..=0x1f).filter(|kind| queued(*kind, 8)).collect::<Vec<_>>(), [EV_SYN, EV_KEY, EV_REL]);
    }

    #[test]
    fn the_mask_request_is_the_kernels() {
        assert_eq!(EVIOCSMASK, 0x4010_4593);
        assert_eq!((size_of::<InputMask>(), std::mem::offset_of!(InputMask, codes_size), std::mem::offset_of!(InputMask, codes_ptr)), (16, 4, 8));
        // Whole longs, or the kernel answers EINVAL.
        assert!(EVENT_MASKS.iter().all(|(_, codes)| size_of_val(codes) % size_of::<std::ffi::c_long>() == 0));
    }

    /// Opens a real kernel device, which no desktop acts on: udev calls it a bare accelerometer,
    /// which libinput refuses. It could scroll (what makes it one of ours) and never does.
    #[test]
    #[ignore = "creates a virtual input device; needs write access to /dev/uinput"]
    fn a_report_nobody_reads_does_not_reach_the_listener() {
        use evdev::{AttributeSet, InputEvent, PropType};
        const REL_MISC: u16 = 9;
        let mut virtual_device = evdev::uinput::VirtualDevice::builder()
            .and_then(|b| b.name("Sextant event mask test").with_relative_axes(&AttributeSet::from_iter([RelativeAxisCode::REL_MISC, RelativeAxisCode::REL_WHEEL])))
            .and_then(|b| b.with_properties(&AttributeSet::from_iter([PropType::ACCELEROMETER])))
            .and_then(|b| b.build())
            .unwrap();
        let node = virtual_device.enumerate_dev_nodes_blocking().unwrap().flatten().next().unwrap();
        let until = |what: &str, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Readable once udev has applied its rules.
        until("the device can be opened", &|| std::fs::File::open(&node).is_ok());

        let mut unmasked = RawDevice::open(&node).unwrap();
        rustix::fs::fcntl_setfl(unmasked.as_fd(), rustix::fs::OFlags::NONBLOCK).unwrap();
        let mut ours = open_device(&node).unwrap().expect("a device with a wheel is opened");
        // Plugged in after the start, as inotify tells it.
        let dir = tempfile::tempdir().unwrap();
        let listener = HotkeyListener::spawn_in(dir.path(), matcher(), KeymapSource::GeneratedUs).unwrap();
        assert_eq!(listener.open_devices(), 0);
        std::os::unix::fs::symlink(&node, dir.path().join("event0")).unwrap();
        until("the listener opens a device plugged in later", &|| listener.open_devices() == 1);

        for _ in 0..10 {
            virtual_device.emit(&[InputEvent::new(EV_REL, REL_MISC, 1)]).unwrap();
        }
        assert_eq!(unmasked.fetch_events().unwrap().count(), 20);
        assert_eq!(ours.fetch_events().map(Iterator::count).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        // Unplugging still wakes the listener.
        drop(virtual_device);
        until("the listener lets go of an unplugged device", &|| listener.open_devices() == 0);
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
    fn mouse_buttons_and_numpad_keys_are_chords() {
        let mut m = ChordMatcher::new(
            vec![
                ("back".into(), Binding::Key("mouse4".parse().unwrap())),
                ("mid".into(), Binding::Key("ctrl+mouse3".parse().unwrap())),
                ("np".into(), Binding::Key("numpad1".parse().unwrap())),
            ],
            // A layout must not move mouse buttons or numpad keys.
            Some(&Layout::us().unwrap()),
        )
        .unwrap();
        // BTN_SIDE and BTN_BACK are the same button to the user.
        assert_eq!(m.feed(MOUSE, key(0x113, 1)), vec![pressed("back")]);
        assert_eq!(m.feed(MOUSE, key(0x113, 0)), vec![released("back")]);
        assert_eq!(m.feed(MOUSE, key(0x116, 1)), vec![pressed("back")]);
        assert_eq!(m.feed(MOUSE, key(0x116, 0)), vec![released("back")]);
        // Modifier on the keyboard, button on the mouse.
        assert!(m.feed(MOUSE, key(0x112, 1)).is_empty());
        m.feed(MOUSE, key(0x112, 0));
        m.feed(KBD, key(LCTRL, 1));
        assert_eq!(m.feed(MOUSE, key(0x112, 1)), vec![pressed("mid")]);
        assert_eq!(m.feed(MOUSE, key(0x112, 0)), vec![released("mid")]);
        m.feed(KBD, key(LCTRL, 0));
        // KEY_KP1 = 79.
        assert_eq!(m.feed(KBD, key(79, 1)), vec![pressed("np")]);
    }

    #[test]
    fn chords_follow_the_layout() {
        // On AZERTY the key labelled Q sits where US has A (KEY_A = 30),
        // and the key labelled A where US has Q (KEY_Q = 16).
        let azerty = Layout::named("fr", "").unwrap();
        let bindings = || vec![("q".to_string(), Binding::Key("alt+q".parse().unwrap()))];
        let mut by_layout = ChordMatcher::new(bindings(), Some(&azerty)).unwrap();
        let mut by_us = ChordMatcher::new(bindings(), None).unwrap();
        for m in [&mut by_layout, &mut by_us] {
            m.feed(KBD, key(LALT, 1));
        }
        assert_eq!(by_layout.feed(KBD, key(30, 1)), vec![pressed("q")]);
        assert!(by_us.feed(KBD, key(30, 1)).is_empty());
        assert_eq!(by_us.feed(KBD, key(16, 1)), vec![pressed("q")]);
    }

    #[test]
    fn a_dropped_release_does_not_keep_a_hotkey_held() {
        let mut m = matcher();
        m.feed(KBD, key(LALT, 1));
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("price")]);
        // The releases of D and Alt were dropped; only the overflow arrives.
        assert_eq!(m.resync_device(KBD, []), vec![released("price")]);
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
        m.feed(KBD, key(LALT, 1));
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("price")]);
        // A key still down stays pressed.
        assert!(m.resync_device(KBD, [LALT, KEY_D]).is_empty());
    }

    #[test]
    fn modifier_keys_follow_the_layout() {
        const RALT: u16 = 100;
        const CAPS: u16 = 58;
        const LWIN: u16 = 125;
        const KEY_Q: u16 = 16;
        let bindings = || vec![("q".to_string(), Binding::Key("alt+q".parse().unwrap())), ("d".to_string(), Binding::Key("ctrl+d".parse().unwrap()))];
        let (Ok(german), Ok(caps_ctrl), Ok(swapped), Ok(us)) =
            (Layout::named("de", ""), Layout::with_options("us", "", "caps:ctrl_modifier"), Layout::with_options("us", "", "altwin:swap_alt_win"), Layout::us())
        else {
            eprintln!("skipping: no xkeyboard-config data");
            return;
        };
        // German AltGr+Q types "@": it is no Alt+Q, and no chord fires while AltGr is held.
        let mut m = ChordMatcher::new(bindings(), Some(&german)).unwrap();
        m.feed(KBD, key(RALT, 1));
        assert_eq!(m.held_modifiers(), Modifiers::NONE);
        assert!(m.feed(KBD, key(KEY_Q, 1)).is_empty());
        m.feed(KBD, key(KEY_Q, 0));
        m.feed(KBD, key(RALT, 0));
        m.feed(KBD, key(LALT, 1));
        assert_eq!(m.feed(KBD, key(KEY_Q, 1)), vec![pressed("q")]);
        // On US the right Alt is an Alt.
        let mut m = ChordMatcher::new(bindings(), Some(&us)).unwrap();
        m.feed(KBD, key(RALT, 1));
        assert_eq!(m.feed(KBD, key(KEY_Q, 1)), vec![pressed("q")]);
        // Caps Lock made a Control key is one.
        let mut m = ChordMatcher::new(bindings(), Some(&caps_ctrl)).unwrap();
        m.feed(KBD, key(CAPS, 1));
        assert_eq!(m.feed(KBD, key(KEY_D, 1)), vec![pressed("d")]);
        // Alt and Super swapped: the key the desktop calls Alt is the Windows key.
        let mut m = ChordMatcher::new(bindings(), Some(&swapped)).unwrap();
        m.feed(KBD, key(LALT, 1));
        assert_eq!(m.held_modifiers(), Modifiers::SUPER);
        assert!(m.feed(KBD, key(KEY_Q, 1)).is_empty());
        m.feed(KBD, key(KEY_Q, 0));
        m.feed(KBD, key(LALT, 0));
        m.feed(KBD, key(LWIN, 1));
        assert_eq!(m.feed(KBD, key(KEY_Q, 1)), vec![pressed("q")]);
    }

    #[test]
    fn permission_state_names_the_right_remedy() {
        let group = "root:x:0:\ninput:x:995:alice,bob\nvideo:x:44:alice\n";
        assert_eq!(
            parse_input_group(group),
            Some((995, vec!["alice".to_string(), "bob".to_string()]))
        );
        assert_eq!(membership(group, &[1000, 995], Some("carol")), Membership::Active);
        assert_eq!(membership(group, &[1000], Some("alice")), Membership::PendingLogin);
        assert_eq!(membership(group, &[1000], Some("carol")), Membership::Absent);
        assert_eq!(membership("root:x:0:\n", &[0], Some("root")), Membership::Unknown);
        assert!(remedy_for(Membership::PendingLogin).contains("log out and in again"));
        assert!(remedy_for(Membership::Absent).contains("usermod -aG input"));
        assert!(remedy_for(Membership::Active).contains("ls -l /dev/input/"));
        for membership in [Membership::Active, Membership::PendingLogin, Membership::Absent, Membership::Unknown] {
            assert!(!remedy_for(membership).contains("  "), "{membership:?}");
        }

        // No event nodes at all.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(input_access_in(dir.path(), || Membership::Absent), InputAccess::NoDevices);
        // A readable node (a plain file stands in for a device).
        std::fs::write(dir.path().join("event0"), b"").unwrap();
        std::fs::write(dir.path().join("mouse0"), b"").unwrap();
        let access = input_access_in(dir.path(), || Membership::Absent);
        assert_eq!(access, InputAccess::Granted { readable: 1, denied: 0 });
        assert!(access.state().is_working());
        // An unreadable node (not meaningful as root, who may read anything).
        if !rustix::process::geteuid().is_root() {
            use std::os::unix::fs::PermissionsExt;
            let node = dir.path().join("event0");
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o000)).unwrap();
            let access = input_access_in(dir.path(), || Membership::PendingLogin);
            assert!(!access.is_granted());
            assert!(access.remedy().unwrap().contains("log out and in again"));
            assert_eq!(access.state().label(), "unavailable");
        }
    }

    #[test]
    fn listener_on_empty_directory_starts_and_stops() {
        let dir = tempfile::tempdir().unwrap();
        let listener =
            HotkeyListener::spawn_in(dir.path(), matcher(), KeymapSource::Seat).unwrap();
        assert_eq!(listener.device_count(), 0);
        assert_eq!(listener.open_devices(), 0);
        assert_eq!(listener.keymap_source(), KeymapSource::Seat);
        // No devices and none refused: usable once a keyboard appears.
        assert_eq!(listener.state().label(), "degraded");
        assert_eq!(listener.held_modifiers(), Modifiers::NONE);
        assert!(listener.wait_released(Modifiers::ALL, Duration::from_millis(10)));
        assert_eq!(listener.try_recv().unwrap(), None);
    }
}
