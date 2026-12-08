//! Global hotkeys on Windows, through low-level keyboard and mouse hooks
//! (`WH_KEYBOARD_LL`, `WH_MOUSE_LL`).
//!
//! `RegisterHotKey` alone cannot do what Sextant needs: it has no mouse
//! buttons or wheel (`ctrl+wheel` stash scrolling), reports no key release,
//! always swallows the key, and fails for chords another program
//! registered. The hooks see every key and button press before any window
//! does, which is what AutoHotkey, Awakened PoE Trade (through uiohook-napi)
//! and Exiled Exchange 2 rely on as well.
//!
//! The same [`ChordMatcher`] as on Linux decides: key events are translated
//! to evdev codes by **scan code** (the physical key), and chords are
//! resolved through the keyboard layout of the foreground window, which is
//! followed when the user switches layouts. So `alt+q` fires on the key
//! labelled Q on AZERTY, as it does on Linux.
//!
//! By default the listener only observes: the key still reaches the game.
//! With [`HotkeyOptions::swallow`] the hook drops a hotkey's key press, its
//! auto-repeats and its release (and matching wheel movement), so the game
//! never sees them. When a swallowed key is pressed with Alt or Win held,
//! the listener sends an unassigned key (`vkE8`, AutoHotkey's default
//! "menu mask key") so that releasing Alt/Win alone does not open the
//! window menu or the Start menu.
//!
//! Limits, reported through [`HotkeyListener::state`]:
//!
//! * User Interface Privilege Isolation: while a window of a process with a
//!   higher integrity level (a game started as administrator) is focused,
//!   the hooks of a non-elevated Sextant are not called. The state turns
//!   degraded with the remedy.
//! * Windows silently removes a low-level hook whose callback takes longer
//!   than `LowLevelHooksTimeout`. A watchdog compares the system's last
//!   input time with the last event the hooks saw and reinstalls them.
//!
//! Events Sextant injects itself (they carry a marker in `dwExtraInfo`)
//! are ignored.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, LASTINPUTINFO, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_UP,
    MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP, XBUTTON1, XBUTTON2,
};

use crate::error::{Error, Result};
use crate::hotkeys_common::{BTN_EXTRA, BTN_SIDE, normalise_code};
use crate::input::KeymapSource;
use crate::keys::Modifiers;
use crate::layout::Layout;
use crate::status::BackendState;
use crate::vk;
use crate::win32::{ELEVATION_REMEDY, INJECTED_MARK, foreground_uipi_blocks, os_error, wait_for_messages};

pub use crate::hotkeys_common::{
    Binding, ChordMatcher, HotkeyEvent, HotkeyOptions, InputAccess, RawInput, SwallowSwitch,
    WheelDirection,
};

/// The Linux text explains the `input` group; on Windows observing the
/// keyboard and mouse needs no permission, so there is nothing to do.
pub const INPUT_GROUP_HINT: &str = "nothing to do on Windows: the keyboard and mouse hooks need no \
     permission (only a game running as administrator hides its input from a non-elevated Sextant)";

/// Device numbers fed to the matcher.
const KEYBOARD: u32 = 0;
const MOUSE: u32 = 1;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
/// The wheel reports multiples of `WHEEL_DELTA` per detent; high-resolution
/// wheels report fractions, which are added up.
const WHEEL_DETENT: i32 = 120;
/// An unassigned virtual key, sent to keep Alt/Win from acting alone.
const MENU_MASK_VK: u16 = 0xE8;
/// Thread message asking the hook thread to send the menu mask key.
const WM_SEND_MENU_MASK: u32 = WM_APP + 0x5E;
/// How often the hook thread checks layout, privileges and hook health.
const WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// The system saw input this much later than the hooks: they were removed.
const HOOK_SILENCE_MS: u32 = 1500;
/// How long a hook reinstallation stays visible in the state.
const REINSTALL_NOTICE: Duration = Duration::from_secs(60);

/// Whether this process may observe the keyboard and mouse. Always true on
/// Windows: low-level hooks need no permission.
pub fn can_read_input_devices() -> bool {
    true
}

/// The permission state behind hotkeys. Always granted on Windows (the
/// "devices" are the keyboard hook and the mouse hook); privilege problems
/// with an elevated game are reported by [`HotkeyListener::state`].
pub fn input_access() -> InputAccess {
    InputAccess::Granted { readable: 2, denied: 0 }
}

/// What the hook thread shares with the listener handle.
#[derive(Default)]
struct Shared {
    held: AtomicU8,
    /// The foreground window belongs to a process our hooks cannot see.
    elevated: AtomicBool,
    /// Swallowing is paused ([`HotkeyListener::set_swallowing`]): hotkeys are
    /// only observed.
    swallow_paused: SwallowSwitch,
    /// Hooks installed (0 once the thread ended).
    hooks: AtomicU32,
    last_reinstall: Mutex<Option<Instant>>,
    reinstalls: AtomicU32,
    /// Why chords could not follow the current layout, if they could not.
    layout_problem: Mutex<Option<String>>,
}

/// The hook thread's state; hook callbacks are plain functions, so it lives
/// in a thread-local of the thread that installed them.
struct HookState {
    matcher: ChordMatcher,
    tx: Sender<HotkeyEvent>,
    swallow: bool,
    shared: Arc<Shared>,
    thread_id: u32,
    /// Keys and buttons down (to tell auto-repeat from a press).
    down: HashSet<(u32, u16)>,
    /// Keys whose press was swallowed: their repeats and release are too.
    swallowed: HashSet<(u32, u16)>,
    /// Wheel movement not yet amounting to a detent.
    wheel: i32,
    /// `GetTickCount` time of the last event a hook saw.
    last_event: u32,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

/// Runs `f` on the hook state; `None` when there is none or it is busy
/// (never expected: callbacks do not re-enter).
fn with_state<T>(f: impl FnOnce(&mut HookState) -> T) -> Option<T> {
    STATE.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

impl HookState {
    /// Feeds a key or button; returns true when the event is to be swallowed.
    fn key(&mut self, device: u32, code: u16, up: bool) -> bool {
        let id = (device, normalise_code(code));
        let value = if up {
            self.down.remove(&id);
            0
        } else if self.down.insert(id) {
            1
        } else {
            2
        };
        let events = self.matcher.feed(device, RawInput::Key { code: id.1, value });
        // A key whose press was swallowed keeps its repeats and release
        // swallowed even if swallowing was paused in between.
        let swallow = self.swallow
            && match value {
                1 => {
                    !self.shared.swallow_paused.paused()
                        && events.iter().any(|e| matches!(e, HotkeyEvent::Pressed { .. }))
                }
                _ => self.swallowed.contains(&id),
            };
        if value == 0 {
            self.swallowed.remove(&id);
        } else if value == 1 && swallow {
            self.swallowed.insert(id);
            let held = self.matcher.held_modifiers();
            if held.contains(Modifiers::ALT) || held.contains(Modifiers::SUPER) {
                // SAFETY: plain call; sent after the hook returns (no SendInput inside a hook).
                unsafe { PostThreadMessageW(self.thread_id, WM_SEND_MENU_MASK, 0, 0) };
            }
        }
        self.emit(events);
        swallow
    }

    /// Feeds wheel movement (in `WHEEL_DELTA` units); true to swallow.
    fn wheel(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        // A change of direction drops the unfinished part.
        if self.wheel.signum() == -delta.signum() {
            self.wheel = 0;
        }
        self.wheel += delta;
        let steps = self.wheel / WHEEL_DETENT;
        self.wheel -= steps * WHEEL_DETENT;
        let direction = if delta > 0 { WheelDirection::Up } else { WheelDirection::Down };
        let bound = self.matcher.wheel_is_bound(direction);
        if steps != 0 {
            let events = self.matcher.feed(MOUSE, RawInput::Wheel { delta: steps });
            self.emit(events);
        }
        self.swallow && bound && !self.shared.swallow_paused.paused()
    }

    fn emit(&self, events: Vec<HotkeyEvent>) {
        for event in events {
            let _ = self.tx.send(event);
        }
        self.publish_held();
    }

    fn publish_held(&self) {
        self.shared
            .held
            .store(self.matcher.held_modifiers().bits(), Ordering::Relaxed);
    }

    /// Re-reads what is physically down when the hooks may have missed
    /// events (a window they cannot see was focused, or they were removed):
    /// modifiers are synced, and held hotkeys whose key is up are released.
    fn resync(&mut self, layout: Option<&Layout>) {
        let now_down = |vk: u16| vk != 0 && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
        // AltGr holds a synthesized Left Ctrl down that the hook ignores
        // (see `vk::hook_key_evdev`); keep ignoring it here unless the hook
        // saw a real Left Ctrl press.
        const LEFT_CTRL: u16 = 29;
        const RIGHT_ALT: u16 = 100;
        let altgr_ctrl = |code: u16| {
            code == LEFT_CTRL
                && vk::evdev_to_vk(RIGHT_ALT).is_some_and(now_down)
                && !self.down.contains(&(KEYBOARD, LEFT_CTRL))
        };
        let modifiers: Vec<u16> = Modifiers::EACH
            .iter()
            .flat_map(|m| m.evdev_codes())
            .filter(|code| vk::evdev_to_vk(*code).is_some_and(now_down) && !altgr_ctrl(*code))
            .collect();
        self.matcher.sync_modifiers(KEYBOARD, modifiers);
        let elevated = self.shared.elevated.load(Ordering::Relaxed);
        for (device, code) in self.matcher.held_hotkey_keys() {
            // A swallowed key never reaches the system key state; trust the
            // hook for it, unless the hook is blind right now.
            if self.swallowed.contains(&(device, code)) && !elevated {
                continue;
            }
            if code_vk(device, code, layout).is_some_and(|vk| !now_down(vk)) {
                self.down.remove(&(device, code));
                self.swallowed.remove(&(device, code));
                let events = self.matcher.feed(device, RawInput::Key { code, value: 0 });
                self.emit(events);
            }
        }
        // Keys we believe down but are not would make their next press look
        // like an auto-repeat.
        let stale: Vec<(u32, u16)> = self
            .down
            .iter()
            .copied()
            .filter(|(device, code)| {
                !self.swallowed.contains(&(*device, *code))
                    && code_vk(*device, *code, layout).is_some_and(|vk| !now_down(vk))
            })
            .collect();
        for key in stale {
            self.down.remove(&key);
        }
        self.publish_held();
    }
}

/// The virtual key to ask `GetAsyncKeyState` about for an evdev code.
fn code_vk(device: u32, code: u16, layout: Option<&Layout>) -> Option<u16> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2,
    };
    if device == MOUSE {
        return match code {
            BTN_LEFT => Some(VK_LBUTTON),
            BTN_RIGHT => Some(VK_RBUTTON),
            BTN_MIDDLE => Some(VK_MBUTTON),
            BTN_SIDE => Some(VK_XBUTTON1),
            BTN_EXTRA => Some(VK_XBUTTON2),
            _ => None,
        };
    }
    vk::evdev_to_vk(code).or_else(|| {
        let scancode = vk::evdev_to_scancode(code)?;
        match layout {
            Some(layout) => layout.scancode_vk(scancode),
            None => Layout::us().ok()?.scancode_vk(scancode),
        }
    })
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points at a KBDLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let swallow = with_state(|state| {
            state.last_event = info.time;
            if info.dwExtraInfo == INJECTED_MARK {
                return false;
            }
            let extended = info.flags & LLKHF_EXTENDED != 0;
            match vk::hook_key_evdev(info.vkCode as u16, info.scanCode as u16, extended) {
                Some(key) => state.key(KEYBOARD, key, info.flags & LLKHF_UP != 0),
                None => false,
            }
        });
        if swallow == Some(true) {
            return 1;
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lparam points at an MSLLHOOKSTRUCT.
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        let swallow = with_state(|state| {
            state.last_event = info.time;
            if info.dwExtraInfo == INJECTED_MARK {
                return false;
            }
            let high = (info.mouseData >> 16) as u16;
            let button = |down: bool| match wparam as u32 {
                WM_XBUTTONDOWN | WM_XBUTTONUP => match high {
                    XBUTTON1 => Some((BTN_SIDE, down)),
                    XBUTTON2 => Some((BTN_EXTRA, down)),
                    _ => None,
                },
                WM_LBUTTONDOWN | WM_LBUTTONUP => Some((BTN_LEFT, down)),
                WM_RBUTTONDOWN | WM_RBUTTONUP => Some((BTN_RIGHT, down)),
                WM_MBUTTONDOWN | WM_MBUTTONUP => Some((BTN_MIDDLE, down)),
                _ => None,
            };
            match wparam as u32 {
                WM_MOUSEWHEEL => state.wheel(i32::from(high as i16)),
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
                    button(true).is_some_and(|(code, _)| state.key(MOUSE, code, false))
                }
                WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
                    button(false).is_some_and(|(code, _)| state.key(MOUSE, code, true))
                }
                _ => false,
            }
        });
        if swallow == Some(true) {
            return 1;
        }
    }
    // SAFETY: passing the event on unchanged.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// The two installed hooks; removed on drop.
struct Hooks {
    keyboard: HHOOK,
    mouse: HHOOK,
}

impl Hooks {
    fn install() -> Result<Hooks> {
        // SAFETY: plain calls; the procedures live as long as the program.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0);
            if keyboard.is_null() {
                return Err(os_error("SetWindowsHookExW(WH_KEYBOARD_LL)"));
            }
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0);
            if mouse.is_null() {
                let err = os_error("SetWindowsHookExW(WH_MOUSE_LL)");
                UnhookWindowsHookEx(keyboard);
                return Err(err);
            }
            Ok(Hooks { keyboard, mouse })
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        // SAFETY: hooks we installed and have not removed.
        unsafe {
            UnhookWindowsHookEx(self.keyboard);
            UnhookWindowsHookEx(self.mouse);
        }
    }
}

fn send_menu_mask() {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: MENU_MASK_VK,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_MARK,
            },
        },
    };
    let events = [key(0), key(KEYEVENTF_KEYUP)];
    // SAFETY: two initialised INPUTs and their size. Failure only means
    // Alt/Win may act alone; nothing to report per key press.
    unsafe { SendInput(2, events.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
}

/// `GetTickCount` of the last input the system saw, any program's.
fn last_system_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: valid, sized out structure.
    (unsafe { GetLastInputInfo(&mut info) } != 0).then_some(info.dwTime)
}

/// How chords are resolved.
enum Keymap {
    /// Through the foreground window's layout, followed as it changes.
    Follow(Layout),
    /// Through a fixed layout, or US positions (`None`).
    Fixed(Option<Layout>),
}

impl Keymap {
    fn layout(&self) -> Option<&Layout> {
        match self {
            Keymap::Follow(layout) => Some(layout),
            Keymap::Fixed(layout) => layout.as_ref(),
        }
    }
}

/// The hook thread: installs the hooks, pumps messages (which runs the
/// callbacks) and watches layout, privileges and hook health.
fn run(
    state: HookState,
    mut keymap: Keymap,
    stop: Arc<AtomicBool>,
    ready: std::sync::mpsc::SyncSender<Result<u32>>,
) {
    let shared = Arc::clone(&state.shared);
    // Make sure this thread has a message queue before anyone posts to it.
    // SAFETY: MSG is plain data; PM_NOREMOVE leaves the queue as is.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    STATE.with(|cell| *cell.borrow_mut() = Some(state));
    let mut hooks = match Hooks::install() {
        Ok(hooks) => Some(hooks),
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };
    shared.hooks.store(2, Ordering::Relaxed);
    // SAFETY: plain call.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut next_watch = Instant::now();
    'serve: while !stop.load(Ordering::Relaxed) {
        let timeout = next_watch.saturating_duration_since(Instant::now());
        if wait_for_messages(None, Some(timeout)).is_err() {
            break;
        }
        // SAFETY: valid out pointer; null HWND covers thread messages too.
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            match msg.message {
                WM_QUIT => break 'serve,
                WM_SEND_MENU_MASK => send_menu_mask(),
                // SAFETY: msg came from PeekMessageW.
                _ => unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                },
            }
        }
        if Instant::now() < next_watch {
            continue;
        }
        next_watch = Instant::now() + WATCH_INTERVAL;

        let elevated = foreground_uipi_blocks() == Some(true);
        shared.elevated.store(elevated, Ordering::Relaxed);

        // Follow the foreground window's layout.
        if let Keymap::Follow(current) = &mut keymap
            && let Ok(now) = Layout::foreground()
            && now != *current
        {
            let result = with_state(|state| state.matcher.relayout(Some(&now)));
            let problem = match result {
                Some(Ok(())) => {
                    *current = now;
                    None
                }
                Some(Err(err)) => Some(format!(
                    "the hotkeys cannot all be typed on the current keyboard layout ({err}); \
                     they keep the keys of the previous layout"
                )),
                None => None,
            };
            if let Ok(mut slot) = shared.layout_problem.lock() {
                *slot = problem;
            }
        }

        // Catch up with what the hooks could not see.
        // SAFETY: plain call.
        let now_tick = unsafe { GetTickCount() };
        let last_event = with_state(|state| state.last_event).unwrap_or(now_tick);
        let quiet = now_tick.wrapping_sub(last_event) > WATCH_INTERVAL.as_millis() as u32;
        if quiet || elevated {
            with_state(|state| state.resync(keymap.layout()));
        }

        // Windows removes hooks that answered too slowly, without telling.
        if !elevated
            && let Some(input) = last_system_input()
            && input.wrapping_sub(last_event) > HOOK_SILENCE_MS
            && input.wrapping_sub(last_event) < u32::MAX / 2
        {
            hooks = None;
            match Hooks::install() {
                Ok(fresh) => hooks = Some(fresh),
                Err(_) => break 'serve,
            }
            with_state(|state| state.last_event = input);
            shared.reinstalls.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut slot) = shared.last_reinstall.lock() {
                *slot = Some(Instant::now());
            }
        }
    }
    drop(hooks);
    shared.hooks.store(0, Ordering::Relaxed);
    // Hotkeys held at the end are released for the listener's reader.
    if let Some(state) = STATE.with(|cell| cell.borrow_mut().take()) {
        let mut matcher = state.matcher;
        for device in [KEYBOARD, MOUSE] {
            for event in matcher.remove_device(device) {
                let _ = state.tx.send(event);
            }
        }
    }
}

/// A background hook listener reporting configured hotkeys.
pub struct HotkeyListener {
    events: Receiver<HotkeyEvent>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    keymap: KeymapSource,
}

impl std::fmt::Debug for HotkeyListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotkeyListener")
            .field("hooks", &self.open_devices())
            .field("keymap", &self.keymap)
            .finish()
    }
}

impl HotkeyListener {
    /// Starts listening, resolving chords through the foreground window's
    /// keyboard layout and following it when the user switches layouts.
    pub fn spawn(bindings: Vec<(String, Binding)>) -> Result<HotkeyListener> {
        Self::spawn_with_options(bindings, HotkeyOptions::default())
    }

    /// Like [`spawn`](Self::spawn), with options; see [`HotkeyOptions`].
    pub fn spawn_with_options(
        bindings: Vec<(String, Binding)>,
        options: HotkeyOptions,
    ) -> Result<HotkeyListener> {
        let layout = Layout::foreground()?;
        let matcher = ChordMatcher::new(bindings, Some(&layout))?;
        Self::spawn_in(matcher, Keymap::Follow(layout), KeymapSource::Seat, options)
    }

    /// Starts listening with chords resolved by US QWERTY key position,
    /// whatever the active layout.
    pub fn spawn_us(bindings: Vec<(String, Binding)>) -> Result<HotkeyListener> {
        let matcher = ChordMatcher::new(bindings, None)?;
        Self::spawn_in(matcher, Keymap::Fixed(None), KeymapSource::GeneratedUs, HotkeyOptions::default())
    }

    /// Starts listening with chords resolved through the given layout (not
    /// followed when the user switches layouts).
    pub fn spawn_with_layout(
        bindings: Vec<(String, Binding)>,
        layout: &Layout,
    ) -> Result<HotkeyListener> {
        let matcher = ChordMatcher::new(bindings, Some(layout))?;
        let source = if layout.is_us_fallback() { KeymapSource::GeneratedUs } else { KeymapSource::Seat };
        Self::spawn_in(matcher, Keymap::Fixed(Some(*layout)), source, HotkeyOptions::default())
    }

    /// Starts a listener without bindings, for observing which modifiers
    /// are physically held ([`held_modifiers`](Self::held_modifiers),
    /// [`wait_released`](Self::wait_released)).
    pub fn spawn_observer() -> Result<HotkeyListener> {
        Self::spawn_us(Vec::new())
    }

    fn spawn_in(
        matcher: ChordMatcher,
        keymap: Keymap,
        source: KeymapSource,
        options: HotkeyOptions,
    ) -> Result<HotkeyListener> {
        let (tx, events) = channel();
        let shared = Arc::new(Shared::default());
        let stop = Arc::new(AtomicBool::new(false));
        let state = HookState {
            matcher,
            tx,
            swallow: options.swallow,
            shared: Arc::clone(&shared),
            thread_id: 0,
            down: HashSet::new(),
            swallowed: HashSet::new(),
            wheel: 0,
            // SAFETY: plain call.
            last_event: unsafe { GetTickCount() },
        };
        let (ready_tx, ready_rx) = sync_channel(1);
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("sextant-hotkeys".into())
            .spawn(move || {
                let mut state = state;
                // SAFETY: plain call.
                state.thread_id = unsafe { GetCurrentThreadId() };
                run(state, keymap, thread_stop, ready_tx)
            })?;
        let thread_id = match ready_rx.recv() {
            Ok(Ok(id)) => id,
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(Error::Disconnected("the hotkey thread ended while starting".into()));
            }
        };
        Ok(HotkeyListener {
            events,
            shared,
            stop,
            thread_id,
            thread: Some(thread),
            keymap: source,
        })
    }

    /// Turns swallowing on or off for a listener spawned with
    /// [`HotkeyOptions::swallow`], for example so hotkeys are kept from the
    /// game while it has focus and only observed elsewhere. Hotkey events are
    /// delivered either way. A key whose press was swallowed has its repeats
    /// and release swallowed too. Without `swallow` this does nothing.
    pub fn set_swallowing(&self, on: bool) {
        self.shared.swallow_paused.set_swallowing(on);
    }

    /// A handle to [`set_swallowing`](Self::set_swallowing) that can be kept
    /// and used from any thread (the listener itself is not `Sync`).
    pub fn swallow_switch(&self) -> SwallowSwitch {
        self.shared.swallow_paused.clone()
    }

    /// The number of hooks installed at start-up (keyboard and mouse: 2).
    /// The Linux listener counts input devices here.
    pub fn device_count(&self) -> usize {
        2
    }

    /// The number of hooks installed right now: 2, or 0 once the listener
    /// thread ended.
    pub fn open_devices(&self) -> usize {
        self.shared.hooks.load(Ordering::Relaxed) as usize
    }

    /// Where the layout used to resolve chords came from.
    /// [`KeymapSource::GeneratedUs`] means chords fire by US key position.
    pub fn keymap_source(&self) -> KeymapSource {
        self.keymap
    }

    /// How well the listener works right now, for a settings page.
    pub fn state(&self) -> BackendState {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) || self.open_devices() == 0 {
            return BackendState::unavailable(
                "the hotkey listener thread stopped (its keyboard and mouse hooks could not be \
                 reinstalled)",
                "restart Sextant",
            );
        }
        if self.shared.elevated.load(Ordering::Relaxed) {
            return BackendState::degraded_with(
                "the focused window runs with higher privileges than Sextant, so Windows hides its \
                 keyboard and mouse input from Sextant's hooks: hotkeys do not fire there",
                ELEVATION_REMEDY,
            );
        }
        if let Some(problem) = self.shared.layout_problem.lock().ok().and_then(|p| p.clone()) {
            return BackendState::degraded_with(problem, "choose hotkeys that exist on every layout you use");
        }
        if self.keymap == KeymapSource::GeneratedUs {
            return BackendState::degraded(
                "chords are resolved by US QWERTY key position, not by the active keyboard layout",
            );
        }
        let recent_reinstall = self
            .shared
            .last_reinstall
            .lock()
            .ok()
            .and_then(|at| *at)
            .is_some_and(|at| at.elapsed() < REINSTALL_NOTICE);
        if recent_reinstall {
            return BackendState::degraded_with(
                format!(
                    "Windows removed the keyboard and mouse hooks (they answered too slowly, e.g. \
                     while the system was overloaded); they were reinstalled ({} time(s) so far), \
                     and key presses in between were missed",
                    self.shared.reinstalls.load(Ordering::Relaxed)
                ),
                "nothing to do unless this repeats; then check what keeps the system busy",
            );
        }
        BackendState::Working
    }

    /// The modifiers physically held right now (useful as the `held`
    /// argument of [`KeySender::tap_clean`](crate::input::KeySender::tap_clean)).
    pub fn held_modifiers(&self) -> Modifiers {
        Modifiers::from_bits(self.shared.held.load(Ordering::Relaxed))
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
        self.stop.store(true, Ordering::Relaxed);
        // SAFETY: plain call; failure (thread already gone) is fine, and the
        // thread also checks `stop` at least every WATCH_INTERVAL.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(swallow: bool, bindings: Vec<(String, Binding)>) -> (HookState, Receiver<HotkeyEvent>) {
        let (tx, rx) = channel();
        (
            HookState {
                matcher: ChordMatcher::new(bindings, None).unwrap(),
                tx,
                swallow,
                shared: Arc::new(Shared::default()),
                thread_id: 0,
                down: HashSet::new(),
                swallowed: HashSet::new(),
                wheel: 0,
                last_event: 0,
            },
            rx,
        )
    }

    const LALT: u16 = 56;
    const KEY_D: u16 = 32;
    const LCTRL: u16 = 29;

    #[test]
    fn swallowing_takes_the_press_its_repeats_and_its_release() {
        let (mut s, rx) = state(true, vec![("price".into(), Binding::Key("alt+d".parse().unwrap()))]);
        assert!(!s.key(KEYBOARD, LALT, false));
        assert!(s.key(KEYBOARD, KEY_D, false));
        assert!(s.key(KEYBOARD, KEY_D, false)); // auto-repeat
        assert!(!s.key(KEYBOARD, LALT, true));
        assert!(s.key(KEYBOARD, KEY_D, true));
        // Without Alt, D is just a key.
        assert!(!s.key(KEYBOARD, KEY_D, false));
        assert!(!s.key(KEYBOARD, KEY_D, true));
        let events: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            events,
            vec![
                HotkeyEvent::Pressed { id: "price".into() },
                HotkeyEvent::Released { id: "price".into() }
            ]
        );
    }

    #[test]
    fn paused_swallowing_observes_but_finishes_a_swallowed_key() {
        let (mut s, rx) = state(true, vec![("price".into(), Binding::Key("alt+d".parse().unwrap()))]);
        s.shared.swallow_paused.set_swallowing(false);
        s.key(KEYBOARD, LALT, false);
        assert!(!s.key(KEYBOARD, KEY_D, false));
        assert!(!s.key(KEYBOARD, KEY_D, true));
        // Swallowed while on, paused before the release: the release is swallowed too.
        s.shared.swallow_paused.set_swallowing(true);
        assert!(s.key(KEYBOARD, KEY_D, false));
        s.shared.swallow_paused.set_swallowing(false);
        assert!(s.key(KEYBOARD, KEY_D, true));
        assert_eq!(rx.try_iter().filter(|e| matches!(e, HotkeyEvent::Pressed { .. })).count(), 2);
    }

    #[test]
    fn observing_never_swallows() {
        let (mut s, rx) = state(false, vec![("price".into(), Binding::Key("alt+d".parse().unwrap()))]);
        s.key(KEYBOARD, LALT, false);
        assert!(!s.key(KEYBOARD, KEY_D, false));
        assert_eq!(rx.try_recv().unwrap(), HotkeyEvent::Pressed { id: "price".into() });
    }

    #[test]
    fn high_resolution_wheels_add_up_to_detents() {
        let wheel = |direction| Binding::Wheel { mods: Modifiers::CTRL, direction };
        let (mut s, rx) = state(
            true,
            vec![("prev".into(), wheel(WheelDirection::Up)), ("next".into(), wheel(WheelDirection::Down))],
        );
        // Without Ctrl nothing is bound or swallowed.
        assert!(!s.wheel(120));
        s.key(KEYBOARD, LCTRL, false);
        assert!(s.wheel(40));
        assert!(s.wheel(40));
        assert!(rx.try_recv().is_err());
        assert!(s.wheel(40));
        assert_eq!(
            rx.try_recv().unwrap(),
            HotkeyEvent::Wheel { id: "prev".into(), direction: WheelDirection::Up, steps: 1 }
        );
        // Turning back drops the unfinished part; two detents at once count as two.
        s.wheel(60);
        assert!(s.wheel(-240));
        assert_eq!(
            rx.try_recv().unwrap(),
            HotkeyEvent::Wheel { id: "next".into(), direction: WheelDirection::Down, steps: 2 }
        );
    }

    #[test]
    fn thumb_buttons_are_chords() {
        let (mut s, rx) = state(false, vec![("back".into(), Binding::Key("mouse4".parse().unwrap()))]);
        s.key(MOUSE, BTN_SIDE, false);
        s.key(MOUSE, BTN_SIDE, true);
        assert_eq!(rx.try_iter().count(), 2);
        assert_eq!(code_vk(MOUSE, BTN_SIDE, None), Some(0x05));
        assert_eq!(code_vk(KEYBOARD, KEY_D, None), Some(0x44));
        assert_eq!(code_vk(KEYBOARD, LALT, None), Some(0xA4));
    }

    /// Needs an interactive Windows session: the hooks install and the
    /// listener starts, reports itself and stops promptly.
    #[test]
    fn hooks_install_and_stop() {
        let listener = HotkeyListener::spawn(vec![(
            "price".into(),
            Binding::Key("alt+d".parse().unwrap()),
        )])
        .unwrap();
        assert_eq!(listener.open_devices(), 2);
        assert_eq!(listener.keymap_source(), KeymapSource::Seat);
        assert!(listener.state().is_usable(), "{}", listener.state());
        assert_eq!(listener.try_recv().unwrap(), None);
        let started = Instant::now();
        drop(listener);
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}
