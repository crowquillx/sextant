//! The platform-neutral half of global hotkeys: bindings, events, the chord
//! state machine and the permission state. The listeners (evdev on Linux,
//! low-level hooks on Windows) feed it evdev key codes.

use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};
use crate::keys::{Chord, Modifiers};
use crate::layout::Layout;
use crate::status::BackendState;

pub(crate) const BTN_SIDE: u16 = 0x113;
pub(crate) const BTN_EXTRA: u16 = 0x114;
const BTN_FORWARD: u16 = 0x115;
const BTN_BACK: u16 = 0x116;

/// Mice disagree on the thumb buttons: some report `BTN_BACK`/`BTN_FORWARD`
/// where others report `BTN_SIDE`/`BTN_EXTRA`. Chords use the latter.
pub(crate) fn normalise_code(code: u16) -> u16 {
    match code {
        BTN_BACK => BTN_SIDE,
        BTN_FORWARD => BTN_EXTRA,
        other => other,
    }
}

/// Turns swallowing on and off for a listener spawned with
/// [`HotkeyOptions::swallow`], from any thread
/// ([`HotkeyListener::swallow_switch`](crate::HotkeyListener::swallow_switch)).
/// Swallowing is on until set otherwise. A key whose press was swallowed has
/// its repeats and release swallowed too. Inert on Linux, whose listener never
/// swallows.
#[derive(Clone, Debug, Default)]
pub struct SwallowSwitch(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl SwallowSwitch {
    /// Swallow hotkeys (`true`) or only observe them (`false`).
    pub fn set_swallowing(&self, on: bool) {
        self.0.store(!on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether swallowing is paused.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn paused(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// How a hotkey listener treats the keys it recognises.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotkeyOptions {
    /// Keep the hotkey's key press (with its auto-repeats and release) and
    /// matching wheel movement from reaching the focused application.
    ///
    /// Supported on Windows (the low-level hook drops the event). The evdev
    /// listener on Linux only observes and refuses this option with
    /// [`Error::Unsupported`]; bind through the
    /// compositor there to keep a key from the game.
    pub swallow: bool,
}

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

/// What a key does as a modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModRole {
    /// One of the modifiers chords are written with.
    Mod(Modifiers),
    /// A key that picks another level of the keys for typing (AltGr on most European
    /// layouts): no chord is made with it, and while it is held no chord fires, since the
    /// keys type characters (`@` is AltGr+Q in German).
    Level3,
}

/// Modifier keys by evdev code: the fixed table, with what `layout` says its keys do
/// instead.
fn modifier_roles(layout: Option<&Layout>) -> HashMap<u16, ModRole> {
    let mut roles: HashMap<u16, ModRole> = Modifiers::EACH.iter().flat_map(|m| m.evdev_codes().map(|code| (code, ModRole::Mod(*m)))).collect();
    for (code, role) in layout.map(Layout::modifier_roles).unwrap_or_default() {
        match role {
            Some(role) => roles.insert(*code, *role),
            None => roles.remove(code),
        };
    }
    roles
}

/// The hotkey state machine, independent of any device I/O.
///
/// Devices are identified by caller-chosen numbers; modifier state is the
/// union over all devices (Ctrl on the keyboard + wheel on the mouse).
pub struct ChordMatcher {
    bindings: Vec<(String, Resolved)>,
    /// What the keys of the layout do as modifiers, by evdev code.
    roles: HashMap<u16, ModRole>,
    /// The bindings as given, for re-resolving after a layout change.
    #[cfg_attr(not(windows), allow(dead_code))]
    original: Vec<Binding>,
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
        let original = bindings.iter().map(|(_, binding)| *binding).collect();
        Ok(ChordMatcher {
            bindings: resolve(bindings, layout)?,
            roles: modifier_roles(layout),
            original,
            modifiers_down: HashMap::new(),
            active: HashMap::new(),
        })
    }

    /// Resolves the chords again through another layout, keeping the
    /// modifier state and the hotkeys currently held (they are released by
    /// the key code they were pressed with).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn relayout(&mut self, layout: Option<&Layout>) -> Result<()> {
        let bindings = self
            .bindings
            .iter()
            .map(|(id, _)| id.clone())
            .zip(self.original.iter().copied())
            .collect();
        self.bindings = resolve(bindings, layout)?;
        self.roles = modifier_roles(layout);
        Ok(())
    }

    /// True when wheel movement in `direction` with the modifiers held now
    /// would fire a binding.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn wheel_is_bound(&self, direction: WheelDirection) -> bool {
        let held = self.held_modifiers();
        !self.level3_held()
            && self.bindings.iter().any(|(_, binding)| {
                matches!(binding, Resolved::Wheel { mods, direction: d } if *mods == held && *d == direction)
            })
    }

    /// The (device, key code) of every hotkey currently held.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn held_hotkey_keys(&self) -> Vec<(u32, u16)> {
        let mut keys: Vec<(u32, u16)> = self.active.values().copied().collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    /// The modifiers currently held on any device.
    pub fn held_modifiers(&self) -> Modifiers {
        self.modifiers_down
            .values()
            .flatten()
            .filter_map(|code| match self.roles.get(code) {
                Some(ModRole::Mod(m)) => Some(*m),
                _ => None,
            })
            .fold(Modifiers::NONE, Modifiers::with)
    }

    /// Whether a key that selects typing levels (AltGr) is held on any device.
    fn level3_held(&self) -> bool {
        self.modifiers_down.values().flatten().any(|code| self.roles.get(code) == Some(&ModRole::Level3))
    }

    /// Feeds one input report from `device`; returns the hotkey events it causes.
    pub fn feed(&mut self, device: u32, input: RawInput) -> Vec<HotkeyEvent> {
        let mut events = Vec::new();
        let input = match input {
            RawInput::Key { code, value } => RawInput::Key {
                code: normalise_code(code),
                value,
            },
            other => other,
        };
        match input {
            RawInput::Key { code, value } if self.roles.contains_key(&code) => {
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
            RawInput::Key { code, value: 1 } if !self.level3_held() => {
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
            RawInput::Wheel { delta } if delta != 0 && !self.level3_held() => {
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
            .filter(|code| self.roles.contains_key(code))
            .collect();
        self.modifiers_down.insert(device, down);
    }

    /// Replaces a device's state after the kernel dropped events: its modifiers are read again,
    /// and a held hotkey whose key is no longer down is released (its release was among the
    /// dropped events, and would otherwise swallow the next press).
    pub fn resync_device(&mut self, device: u32, keys_down: impl IntoIterator<Item = u16>) -> Vec<HotkeyEvent> {
        let down: HashSet<u16> = keys_down.into_iter().map(normalise_code).collect();
        self.sync_modifiers(device, down.iter().copied());
        let mut events = Vec::new();
        let bindings = &self.bindings;
        self.active.retain(|index, (dev, key)| {
            if *dev == device && !down.contains(key) {
                events.push(HotkeyEvent::Released { id: bindings[*index].0.clone() });
                false
            } else {
                true
            }
        });
        events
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

/// Resolves key chords to evdev codes through `layout`, else on US QWERTY.
fn resolve(bindings: Vec<(String, Binding)>, layout: Option<&Layout>) -> Result<Vec<(String, Resolved)>> {
    let mut resolved = Vec::with_capacity(bindings.len());
    for (id, binding) in bindings {
        let entry = match binding {
            Binding::Wheel { mods, direction } => Resolved::Wheel { mods, direction },
            Binding::Key(chord) => {
                // Code 0: the layout has the character on a key outside the table (a Brazilian
                // or Japanese extra key on Windows); such a binding would never fire.
                let from_layout = layout
                    .and_then(|l| l.find_key(chord.key))
                    .map(|pos| pos.evdev() as u16)
                    .filter(|code| *code != 0);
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
    Ok(resolved)
}

/// Whether this process may observe the keyboard and mouse: on Linux, read
/// the evdev devices (the permission state behind evdev hotkeys, Ctrl+wheel
/// stash scrolling and the uinput backend's knowledge of physically held
/// modifiers); on Windows always granted (low-level hooks need no permission).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAccess {
    /// Devices can be read.
    Granted {
        /// Readable keyboards and mice.
        readable: usize,
        /// Event nodes that refused to open.
        denied: usize,
    },
    /// Devices exist and none can be read.
    Denied {
        /// What the user has to do, given the account's group membership.
        remedy: String,
    },
    /// `/dev/input` has no event nodes at all (container, no devices).
    NoDevices,
}

impl InputAccess {
    /// True when at least one device can be read.
    pub fn is_granted(&self) -> bool {
        matches!(self, InputAccess::Granted { .. })
    }

    /// What the user has to do, when access is denied.
    pub fn remedy(&self) -> Option<&str> {
        match self {
            InputAccess::Denied { remedy } => Some(remedy),
            _ => None,
        }
    }

    /// The same information as a [`BackendState`].
    pub fn state(&self) -> BackendState {
        match self {
            InputAccess::Granted { denied: 0, .. } => BackendState::Working,
            InputAccess::Granted { readable, denied } => BackendState::degraded(format!(
                "{readable} input {} readable, {denied} not",
                if *readable == 1 { "device" } else { "devices" }
            )),
            InputAccess::Denied { remedy } => BackendState::unavailable(
                if cfg!(windows) {
                    "Windows refuses to observe the keyboard and mouse"
                } else {
                    "this account may not read /dev/input/event*"
                },
                remedy.clone(),
            ),
            InputAccess::NoDevices => BackendState::unavailable(
                if cfg!(windows) { "no keyboard or mouse is present" } else { "/dev/input has no event devices" },
                if cfg!(windows) {
                    "connect a keyboard"
                } else {
                    "connect a keyboard; inside a container or sandbox, pass /dev/input through"
                },
            ),
        }
    }
}

