//! Focused-window tracking.
//!
//! ```no_run
//! use sextant_platform::windows::{FocusEvent, FocusWatcher};
//!
//! let watcher = FocusWatcher::spawn()?;
//! println!("focus backend: {:?} ({})", watcher.backend(), watcher.reason());
//! while let Ok(event) = watcher.recv() {
//!     match event {
//!         FocusEvent::Changed(Some(window)) => println!("{:?} -> {:?}", window.game(), window.geometry),
//!         FocusEvent::Changed(None) => println!("nothing focused"),
//!         FocusEvent::Lost(why) => { eprintln!("focus tracking stopped: {why}"); break }
//!     }
//! }
//! # Ok::<(), sextant_platform::Error>(())
//! ```

#[cfg(target_os = "linux")]
pub(crate) mod hyprland;
mod matcher;
#[cfg(target_os = "linux")]
mod merged;
#[cfg(target_os = "linux")]
mod niri;
#[cfg(target_os = "linux")]
mod outputs;
mod supervisor;
#[cfg(target_os = "linux")]
mod sway;
#[cfg(target_os = "linux")]
mod umbriel;
#[cfg(windows)]
mod win32;
mod win32_logic;
#[cfg(target_os = "linux")]
mod wlr;
#[cfg(target_os = "linux")]
mod x11;

pub use matcher::{GameMatcher, WindowRule};
pub use supervisor::{FocusStatus, FocusTracker, TrackerEvent};

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::status::BackendState;

/// A game Sextant knows how to assist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Game {
    /// Path of Exile (Steam app 238960).
    Poe1,
    /// Path of Exile 2 (Steam app 2694490).
    Poe2,
}

/// A rectangle in the desktop's global coordinate space: the compositor's
/// logical coordinates on Linux; physical pixels of the virtual screen on
/// Windows (the primary monitor's top-left corner is the origin).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

/// What is known about the focused window. Backends fill in what they can.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowInfo {
    /// Compositor-specific window identifier, when there is one.
    pub id: Option<String>,
    /// Wayland app id, or the X11 class for XWayland windows. On Windows:
    /// the executable's file name (`PathOfExile_x64Steam.exe`), or the
    /// Win32 window class when the executable cannot be read (and always
    /// `POEWindowClass` for a game window whose executable has an
    /// unexpected name).
    pub app_id: String,
    /// Window title.
    pub title: String,
    /// Owning process, when the compositor reports it.
    pub pid: Option<u32>,
    /// Window geometry in global logical coordinates. Exact on Umbriel,
    /// Hyprland, sway and niri, and for X11 windows through XWayland; on
    /// `wlr-foreign-toplevel` alone it is only known for fullscreen windows
    /// (the output's box). `None` means "unknown", never "empty".
    pub geometry: Option<Rect>,
    /// Name of the output the window is on (`DP-1`).
    pub output: Option<String>,
    /// That output's box in global logical coordinates.
    pub output_geometry: Option<Rect>,
    /// Whether the window is fullscreen (including Umbriel's windowed fullscreen: see `windowed_fullscreen`).
    pub fullscreen: bool,
    /// Umbriel only: the application believes it is fullscreen but keeps its tile.
    pub windowed_fullscreen: bool,
    /// Whether this is an XWayland window, when known (always `None` on Windows).
    pub xwayland: Option<bool>,
    /// The effective DPI of the window's monitor (96 = 100 % scaling), when
    /// the backend knows it. Windows only so far; `None` on Linux backends,
    /// whose geometry is already in logical units.
    pub dpi: Option<u32>,
}

impl WindowInfo {
    /// The supported game this window belongs to, if any, by the built-in rules.
    pub fn game(&self) -> Option<Game> {
        is_game_window(&self.app_id, &self.title)
    }

    /// Like [`game`](Self::game), consulting the user's own window rules first.
    pub fn game_with(&self, matcher: &GameMatcher) -> Option<Game> {
        matcher.classify(&self.app_id, &self.title)
    }

    /// The window's position relative to its output's top-left corner, which
    /// is what a layer-shell surface anchored to that output needs.
    pub fn geometry_on_output(&self) -> Option<Rect> {
        let (window, output) = (self.geometry?, self.output_geometry?);
        Some(Rect {
            x: window.x - output.x,
            y: window.y - output.y,
            ..window
        })
    }
}

/// Recognises Path of Exile windows as they appear under Proton/XWayland
/// (and natively), by the built-in rules:
///
/// * Steam app id (`steam_app_238960`, `steam_app_2694490`).
/// * Executable-like class (`pathofexile_x64steam.exe`, `PathOfExile2...`).
///   The standalone Path of Exile 2 client is also called `PathOfExile.exe`,
///   so for a class that says only "Path of Exile" the exact title
///   `Path of Exile 2` decides.
/// * Exact window title, but only when the class says nothing about the
///   program: empty, `steam_app_<anything>`, `<anything>.exe`, `wine`, or
///   `gamescope` (a nested gamescope window carries the game's title but its
///   own class). A browser tab called "Path of Exile" does not count.
///
/// * On Windows: executables named `PathOfExile*.exe` (as above), and the
///   game's window class `POEWindowClass`, which both games use; the title
///   `Path of Exile 2` again tells the second game apart (Sidekick's
///   `WindowsProcessProvider.cs`, Exile UI's `CheckClient` in
///   `modules/_functions.ahk`, and electron-overlay-window's title matching
///   in Awakened PoE Trade / Exiled Exchange 2; see `docs/WINDOWS.md`).
///
/// Launchers that produce some other class need a user rule: see
/// [`GameMatcher`].
pub fn is_game_window(app_id: &str, title: &str) -> Option<Game> {
    let app = app_id.trim().to_lowercase();
    match app.as_str() {
        "steam_app_238960" => return Some(Game::Poe1),
        "steam_app_2694490" => return Some(Game::Poe2),
        "poewindowclass" => {
            return Some(if title.trim() == "Path of Exile 2" {
                Game::Poe2
            } else {
                Game::Poe1
            });
        }
        _ => {}
    }
    let title = title.trim();
    let compact: String = app.chars().filter(|c| c.is_alphanumeric()).collect();
    if compact.starts_with("pathofexile2") {
        return Some(Game::Poe2);
    }
    if compact.starts_with("pathofexile") {
        return Some(if title == "Path of Exile 2" {
            Game::Poe2
        } else {
            Game::Poe1
        });
    }
    // Titles are only trusted when the class does not point elsewhere: a
    // browser tab called "Path of Exile" must not count.
    // An `.exe` class is Wine's spelling of "some Windows program". On
    // Windows itself the executable name is the truth (Explorer showing the
    // game's install folder is titled "Path of Exile" too), so there it
    // says nothing generic.
    let exe_is_generic = cfg!(not(windows)) && app.ends_with(".exe");
    let class_is_generic = app.is_empty()
        || app.starts_with("steam_app_")
        || exe_is_generic
        || app == "wine"
        || app == "gamescope";
    if class_is_generic {
        match title {
            "Path of Exile" => return Some(Game::Poe1),
            "Path of Exile 2" => return Some(Game::Poe2),
            _ => {}
        }
    }
    None
}

/// A change in keyboard focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FocusEvent {
    /// The focused window changed, or one of its reported properties did.
    /// `None` means no window has focus.
    Changed(Option<WindowInfo>),
    /// The backend stopped (compositor exited, socket closed). No further events follow.
    Lost(String),
}

/// How focus is being tracked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FocusBackend {
    /// Umbriel's IPC socket (exact geometry and output).
    Umbriel,
    /// Hyprland's event socket.
    Hyprland,
    /// niri's event stream (geometry from window layouts and `Outputs`).
    Niri,
    /// sway / i3 IPC.
    Sway,
    /// `wlr-foreign-toplevel-management-unstable-v1`, with geometry for X11
    /// windows added from XWayland when a display is reachable.
    WlrForeignToplevel,
    /// The X11 window manager state the compositor keeps on its XWayland
    /// server (`_NET_ACTIVE_WINDOW`). Works on any compositor that runs
    /// XWayland (KDE Plasma, GNOME, COSMIC) and in a plain X11 session. It
    /// sees only X11 windows: while a native Wayland window has focus it
    /// reports "nothing focused", which for a game running under Proton is
    /// exactly "the game is not focused".
    XWayland,
    /// Windows: `SetWinEventHook` foreground and location events, with
    /// geometry from the window's client area and its monitor's rectangle
    /// and DPI.
    Win32,
    /// Nothing usable: no events are produced and the caller should assume
    /// the game is always focused.
    Assumed,
}

impl FocusBackend {
    /// Display name.
    pub fn name(self) -> &'static str {
        match self {
            FocusBackend::Umbriel => "Umbriel IPC",
            FocusBackend::Hyprland => "Hyprland IPC",
            FocusBackend::Niri => "niri IPC",
            FocusBackend::Sway => "sway IPC",
            FocusBackend::WlrForeignToplevel => "wlr-foreign-toplevel",
            FocusBackend::XWayland => "XWayland",
            FocusBackend::Win32 => "Win32 WinEvents",
            FocusBackend::Assumed => "none",
        }
    }

    /// The limits inherent to this backend, as a state for a settings page.
    ///
    /// A running [`FocusWatcher`] refines this with what it actually found
    /// (see [`FocusWatcher::state`]).
    pub fn inherent_state(self) -> BackendState {
        match self {
            FocusBackend::Umbriel
            | FocusBackend::Hyprland
            | FocusBackend::Sway
            | FocusBackend::Win32 => BackendState::Working,
            FocusBackend::Niri => BackendState::degraded(
                "niri reports no fullscreen flag (it is inferred from the window covering its \
                 output), and no window position for tiled windows on niri 25.11 and older or \
                 for windows scrolled out of view",
            ),
            FocusBackend::WlrForeignToplevel => BackendState::degraded_with(
                "the protocol reports no window position, size or process: geometry is known \
                 only for fullscreen windows",
                "run the game fullscreen (or borderless), or start the compositor with XWayland \
                 so that X11 windows can be measured",
            ),
            FocusBackend::XWayland => BackendState::degraded(
                "only X11 windows are visible: a native Wayland window counts as \"nothing \
                 focused\" (correct for a game under Proton; a nested gamescope window is not seen)",
            ),
            FocusBackend::Assumed => BackendState::unavailable(
                "no way to learn which window has focus on this compositor",
                "the game is assumed to be focused, so hotkeys that type into the game must stay \
                 off unless you opt in; start the compositor with XWayland to enable tracking",
            ),
        }
    }
}

type StopFn = Box<dyn FnOnce() + Send>;
type Sink = Box<dyn FnMut(FocusEvent) + Send>;

/// Emits de-duplicated focus events and remembers the latest one.
pub(crate) struct Emitter {
    sink: Sink,
    current: Arc<Mutex<Option<WindowInfo>>>,
    primed: bool,
}

impl Emitter {
    fn channel() -> (Emitter, Receiver<FocusEvent>, Arc<Mutex<Option<WindowInfo>>>) {
        let (tx, events): (Sender<FocusEvent>, _) = channel();
        let (emitter, current) = Emitter::with_sink(Box::new(move |event| {
            let _ = tx.send(event);
        }));
        (emitter, events, current)
    }

    /// An emitter that hands its events to `sink`.
    pub(crate) fn with_sink(sink: Sink) -> (Emitter, Arc<Mutex<Option<WindowInfo>>>) {
        let current = Arc::new(Mutex::new(None));
        let emitter = Emitter {
            sink,
            current: Arc::clone(&current),
            primed: false,
        };
        (emitter, current)
    }

    /// Reports the focused window, suppressing repeats of the same state.
    pub(crate) fn focus(&mut self, window: Option<WindowInfo>) {
        let mut current = self.current.lock().unwrap_or_else(|p| p.into_inner());
        if self.primed && *current == window {
            return;
        }
        self.primed = true;
        *current = window.clone();
        drop(current);
        (self.sink)(FocusEvent::Changed(window));
    }

    pub(crate) fn lost(&mut self, reason: impl Into<String>) {
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = None;
        (self.sink)(FocusEvent::Lost(reason.into()));
    }
}

/// What a backend hands back after starting its thread.
pub(crate) struct Running {
    pub(crate) thread: JoinHandle<()>,
    pub(crate) stop: StopFn,
    pub(crate) found: Option<Arc<Mutex<Found>>>,
}

/// What a running backend found beyond its inherent limits. It may change while it runs.
pub(crate) struct Found {
    pub(crate) state: BackendState,
    /// Extra detail for [`FocusWatcher::reason`].
    pub(crate) note: Option<String>,
}

impl Running {
    pub(crate) fn new(thread: JoinHandle<()>, stop: StopFn) -> Running {
        Running {
            thread,
            stop,
            found: None,
        }
    }
}

/// Watches which window has focus, on a background thread.
///
/// The first event describes the state at start-up.
pub struct FocusWatcher {
    backend: FocusBackend,
    reason: String,
    found: Option<Arc<Mutex<Found>>>,
    events: Receiver<FocusEvent>,
    current: Arc<Mutex<Option<WindowInfo>>>,
    stop: Option<StopFn>,
    thread: Option<JoinHandle<()>>,
    _keepalive: Option<Emitter>,
}

impl std::fmt::Debug for FocusWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FocusWatcher")
            .field("backend", &self.backend)
            .field("reason", &self.reason)
            .finish()
    }
}

impl FocusWatcher {
    /// Starts the best backend available: on Linux Umbriel, Hyprland, niri,
    /// sway, `wlr-foreign-toplevel`, then XWayland; on Windows the Win32
    /// backend; and finally [`FocusBackend::Assumed`]. Never fails for lack
    /// of a backend; see [`reason`](Self::reason) and [`state`](Self::state).
    ///
    /// This handle does not reconnect: after [`FocusEvent::Lost`] it is
    /// finished. Use [`FocusTracker`] for one that does.
    pub fn spawn() -> Result<FocusWatcher> {
        let mut skipped = Vec::new();
        #[cfg(target_os = "linux")]
        let order = [
            FocusBackend::Umbriel,
            FocusBackend::Hyprland,
            FocusBackend::Niri,
            FocusBackend::Sway,
            FocusBackend::WlrForeignToplevel,
            FocusBackend::XWayland,
        ];
        #[cfg(windows)]
        let order = [FocusBackend::Win32];
        for backend in order {
            match Self::spawn_with(backend) {
                Ok(mut watcher) => {
                    if !skipped.is_empty() {
                        watcher.reason =
                            format!("{} (skipped: {})", watcher.reason, skipped.join("; "));
                    }
                    return Ok(watcher);
                }
                Err(err) => skipped.push(format!("{backend:?}: {err}")),
            }
        }
        let mut watcher = Self::spawn_with(FocusBackend::Assumed)?;
        watcher.reason = format!(
            "no focus-tracking backend works here, assuming the game is focused ({})",
            skipped.join("; ")
        );
        Ok(watcher)
    }

    /// Starts one specific backend.
    pub fn spawn_with(backend: FocusBackend) -> Result<FocusWatcher> {
        let (emitter, events, current) = Emitter::channel();
        let mut keepalive = None;
        let (running, reason) = match backend {
            #[cfg(target_os = "linux")]
            FocusBackend::Umbriel => (
                Some(umbriel::start(emitter)?),
                "Umbriel IPC socket found".to_string(),
            ),
            #[cfg(target_os = "linux")]
            FocusBackend::Hyprland => (
                Some(hyprland::start(emitter)?),
                "HYPRLAND_INSTANCE_SIGNATURE is set".to_string(),
            ),
            #[cfg(target_os = "linux")]
            FocusBackend::Niri => (
                Some(niri::start(emitter)?),
                "NIRI_SOCKET is set".to_string(),
            ),
            #[cfg(target_os = "linux")]
            FocusBackend::Sway => (Some(sway::start(emitter)?), "SWAYSOCK is set".to_string()),
            #[cfg(target_os = "linux")]
            FocusBackend::WlrForeignToplevel => (
                Some(merged::start(emitter)?),
                "compositor advertises zwlr_foreign_toplevel_manager_v1".to_string(),
            ),
            #[cfg(target_os = "linux")]
            FocusBackend::XWayland => (
                Some(x11::start(emitter)?),
                "an X11 display with an EWMH window manager is reachable".to_string(),
            ),
            #[cfg(windows)]
            FocusBackend::Win32 => (
                Some(win32::start(emitter)?),
                "Windows reports foreground changes through SetWinEventHook".to_string(),
            ),
            #[cfg(target_os = "linux")]
            FocusBackend::Win32 => {
                return Err(Error::unsupported(
                    "Win32 focus tracking",
                    "this backend exists on Windows only",
                ));
            }
            #[cfg(windows)]
            FocusBackend::Umbriel
            | FocusBackend::Hyprland
            | FocusBackend::Niri
            | FocusBackend::Sway
            | FocusBackend::WlrForeignToplevel
            | FocusBackend::XWayland => {
                return Err(Error::unsupported(
                    format!("{} focus tracking", backend.name()),
                    "this backend exists on Linux only; on Windows focus is tracked by FocusBackend::Win32",
                ));
            }
            FocusBackend::Assumed => {
                // Keep the sender alive so `recv` blocks instead of erroring.
                keepalive = Some(emitter);
                (None, "focus is assumed".to_string())
            }
        };
        let (thread, stop, found) = match running {
            Some(running) => (Some(running.thread), Some(running.stop), running.found),
            None => (None, None, None),
        };
        Ok(FocusWatcher {
            backend,
            reason,
            found,
            events,
            current,
            stop,
            thread,
            _keepalive: keepalive,
        })
    }

    /// A watcher fed by hand through the returned emitter, for tests.
    #[cfg(test)]
    pub(crate) fn test_double(backend: FocusBackend) -> (FocusWatcher, Emitter) {
        let (emitter, events, current) = Emitter::channel();
        let watcher = FocusWatcher {
            backend,
            reason: "test double".to_string(),
            found: None,
            events,
            current,
            stop: None,
            thread: None,
            _keepalive: None,
        };
        (watcher, emitter)
    }

    /// Starts the Umbriel backend against an explicit client (a non-default socket).
    ///
    /// Umbriel is a Linux compositor: on Windows this fails with
    /// [`Error::Unsupported`].
    #[cfg(not(target_os = "linux"))]
    pub fn spawn_umbriel(client: crate::umbriel::UmbrielClient) -> Result<FocusWatcher> {
        let _ = client;
        Err(Error::unsupported(
            "Umbriel IPC",
            "Umbriel is a Linux compositor; on Windows focus is tracked by FocusBackend::Win32",
        ))
    }

    /// Starts the Umbriel backend against an explicit client (a non-default socket).
    #[cfg(target_os = "linux")]
    pub fn spawn_umbriel(client: crate::umbriel::UmbrielClient) -> Result<FocusWatcher> {
        let (emitter, events, current) = Emitter::channel();
        let running = umbriel::start_with(client, emitter)?;
        Ok(FocusWatcher {
            backend: FocusBackend::Umbriel,
            reason: "explicit Umbriel socket".to_string(),
            found: running.found,
            events,
            current,
            stop: Some(running.stop),
            thread: Some(running.thread),
            _keepalive: None,
        })
    }

    /// The backend in use.
    pub fn backend(&self) -> FocusBackend {
        self.backend
    }

    /// Why this backend was chosen (and why better ones were skipped).
    pub fn reason(&self) -> String {
        let note = self.found.as_ref().and_then(|found| found.lock().unwrap_or_else(|p| p.into_inner()).note.clone());
        match note {
            Some(note) => format!("{}; {note}", self.reason),
            None => self.reason.clone(),
        }
    }

    /// True when focus cannot be tracked. Callers then have nothing but the
    /// assumption that the game is focused, and must not inject keys on the
    /// strength of it unless the user opted in.
    pub fn is_assumed(&self) -> bool {
        self.backend == FocusBackend::Assumed
    }

    /// How well focus tracking works here: the backend's limits, or
    /// unavailable (with remedy) when focus is merely assumed. It can change
    /// while the watcher runs (XWayland coming up or going away).
    pub fn state(&self) -> BackendState {
        match &self.found {
            Some(found) => found.lock().unwrap_or_else(|p| p.into_inner()).state.clone(),
            None => self.backend.inherent_state(),
        }
    }

    /// The most recently reported focused window.
    pub fn current(&self) -> Option<WindowInfo> {
        self.current
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Blocks until the next focus event.
    pub fn recv(&self) -> Result<FocusEvent> {
        self.events
            .recv()
            .map_err(|_| Error::Disconnected("focus watcher stopped".into()))
    }

    /// Waits up to `timeout` for the next focus event; `Ok(None)` on timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<FocusEvent>> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Ok(Some(event)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Error::Disconnected("focus watcher stopped".into()))
            }
        }
    }

    /// Returns a pending focus event without blocking.
    pub fn try_recv(&self) -> Result<Option<FocusEvent>> {
        match self.events.try_recv() {
            Ok(event) => Ok(Some(event)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                Err(Error::Disconnected("focus watcher stopped".into()))
            }
        }
    }
}

impl Drop for FocusWatcher {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Spawns a named backend thread.
pub(crate) fn spawn_thread(
    name: &str,
    body: impl FnOnce() + Send + 'static,
) -> Result<JoinHandle<()>> {
    Ok(std::thread::Builder::new()
        .name(format!("sextant-focus-{name}"))
        .spawn(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_games() {
        assert_eq!(
            is_game_window("steam_app_238960", "Path of Exile"),
            Some(Game::Poe1)
        );
        assert_eq!(
            is_game_window("steam_app_2694490", "Path of Exile 2"),
            Some(Game::Poe2)
        );
        assert_eq!(is_game_window("steam_app_2694490", ""), Some(Game::Poe2));
        assert_eq!(
            is_game_window("pathofexile_x64steam.exe", "Path of Exile"),
            Some(Game::Poe1)
        );
        assert_eq!(is_game_window("PathOfExileSteam.exe", ""), Some(Game::Poe1));
        assert_eq!(
            is_game_window("pathofexile2_x64steam.exe", "whatever"),
            Some(Game::Poe2)
        );
        assert_eq!(is_game_window("PathOfExile 2", ""), Some(Game::Poe2));
        // Non-Steam launchers: unknown steam id or bare wine class, title decides.
        assert_eq!(
            is_game_window("steam_app_0", "Path of Exile 2"),
            Some(Game::Poe2)
        );
        assert_eq!(
            is_game_window("steam_app_default", "Path of Exile"),
            Some(Game::Poe1)
        );
        assert_eq!(is_game_window("", "Path of Exile"), Some(Game::Poe1));
        assert_eq!(is_game_window("wine", "Path of Exile 2"), Some(Game::Poe2));
    }

    #[test]
    fn standalone_poe2_and_gamescope() {
        // The standalone PoE2 client's executable is PathOfExile.exe: the title decides.
        assert_eq!(
            is_game_window("pathofexile.exe", "Path of Exile 2"),
            Some(Game::Poe2)
        );
        assert_eq!(
            is_game_window("pathofexile.exe", "Path of Exile"),
            Some(Game::Poe1)
        );
        assert_eq!(
            is_game_window("PathOfExile_x64.exe", " Path of Exile 2 "),
            Some(Game::Poe2)
        );
        assert_eq!(is_game_window("pathofexile.exe", ""), Some(Game::Poe1));
        // A class that names PoE2 is not overridden by a title.
        assert_eq!(
            is_game_window("pathofexile2.exe", "Path of Exile"),
            Some(Game::Poe2)
        );
        // Nested gamescope: its own class, the game's title.
        assert_eq!(
            is_game_window("gamescope", "Path of Exile"),
            Some(Game::Poe1)
        );
        assert_eq!(
            is_game_window("gamescope", "Path of Exile 2"),
            Some(Game::Poe2)
        );
        assert_eq!(is_game_window("gamescope", "Hades"), None);
    }

    #[test]
    fn every_backend_states_its_limits() {
        for backend in [
            FocusBackend::Umbriel,
            FocusBackend::Hyprland,
            FocusBackend::Sway,
            FocusBackend::Win32,
        ] {
            assert!(backend.inherent_state().is_working(), "{backend:?}");
        }
        for backend in [
            FocusBackend::Niri,
            FocusBackend::WlrForeignToplevel,
            FocusBackend::XWayland,
        ] {
            let state = backend.inherent_state();
            assert!(state.is_usable() && !state.is_working(), "{backend:?}");
            assert!(state.reason().is_some());
        }
        let assumed = FocusBackend::Assumed.inherent_state();
        assert!(!assumed.is_usable());
        assert!(assumed.remedy().unwrap().contains("opt in"));
    }

    #[test]
    fn recognises_the_windows_game_window() {
        // Windows: the executable's file name, as QueryFullProcessImageNameW gives it.
        for exe in [
            "PathOfExile.exe",
            "PathOfExile_x64.exe",
            "PathOfExileSteam.exe",
            "PathOfExile_x64Steam.exe",
            "PathOfExile_KG.exe",
            "PathOfExile_x64_KG.exe",
            "PathOfExileEGS.exe",
        ] {
            assert_eq!(is_game_window(exe, "Path of Exile"), Some(Game::Poe1), "{exe}");
            // Both games ship the same executable names; the title decides.
            assert_eq!(is_game_window(exe, "Path of Exile 2"), Some(Game::Poe2), "{exe}");
        }
        // The window class, used when the executable cannot be read.
        assert_eq!(is_game_window("POEWindowClass", "Path of Exile"), Some(Game::Poe1));
        assert_eq!(is_game_window("POEWindowClass", "Path of Exile 2"), Some(Game::Poe2));
        assert_eq!(is_game_window("POEWindowClass", ""), Some(Game::Poe1));
        // A browser on the trade site is not the game.
        assert_eq!(is_game_window("firefox.exe", "Trade - Path of Exile"), None);
        assert_eq!(is_game_window("chrome.exe", "Path of Exile 2 - Google Chrome"), None);
        // Under Wine an `.exe` class says nothing and the title decides; on
        // Windows it is the real program (Explorer showing the install folder).
        let explorer = is_game_window("explorer.exe", "Path of Exile");
        if cfg!(windows) {
            assert_eq!(explorer, None);
        } else {
            assert_eq!(explorer, Some(Game::Poe1));
        }
    }

    #[test]
    fn rejects_lookalikes() {
        assert_eq!(is_game_window("firefox", "Path of Exile"), None);
        assert_eq!(
            is_game_window("steam_app_238960x", "Trade - Path of Exile"),
            None
        );
        assert_eq!(is_game_window("steam_app_570", "Dota 2"), None);
        assert_eq!(is_game_window("foot", "Path of Exile 2"), None);
        assert_eq!(is_game_window("", ""), None);
    }

    #[test]
    fn geometry_relative_to_output() {
        let window = WindowInfo {
            geometry: Some(Rect {
                x: 2000,
                y: 100,
                width: 800,
                height: 600,
            }),
            output_geometry: Some(Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
            }),
            ..WindowInfo::default()
        };
        assert_eq!(
            window.geometry_on_output(),
            Some(Rect {
                x: 80,
                y: 100,
                width: 800,
                height: 600
            })
        );
    }

    #[test]
    fn assumed_backend_reports_nothing() {
        let watcher = FocusWatcher::spawn_with(FocusBackend::Assumed).unwrap();
        assert!(watcher.is_assumed());
        assert!(!watcher.state().is_usable());
        assert_eq!(watcher.try_recv().unwrap(), None);
        assert_eq!(watcher.current(), None);
    }
}
