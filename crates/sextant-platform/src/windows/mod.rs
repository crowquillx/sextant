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

mod hyprland;
mod niri;
mod sway;
mod umbriel;
mod wlr;

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::error::{Error, Result};

/// A game Sextant knows how to assist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Game {
    /// Path of Exile (Steam app 238960).
    Poe1,
    /// Path of Exile 2 (Steam app 2694490).
    Poe2,
}

/// A rectangle in the compositor's global logical coordinate space.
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
    /// Wayland app id, or the X11 class for XWayland windows.
    pub app_id: String,
    /// Window title.
    pub title: String,
    /// Owning process, when the compositor reports it.
    pub pid: Option<u32>,
    /// Window geometry in global logical coordinates. Exact on Umbriel,
    /// Hyprland and sway; on `wlr-foreign-toplevel` it is only known for
    /// fullscreen windows (the output's box); unknown on niri.
    pub geometry: Option<Rect>,
    /// Name of the output the window is on (`DP-1`).
    pub output: Option<String>,
    /// That output's box in global logical coordinates.
    pub output_geometry: Option<Rect>,
    /// Whether the window is fullscreen (including Umbriel's windowed fullscreen: see `windowed_fullscreen`).
    pub fullscreen: bool,
    /// Umbriel only: the application believes it is fullscreen but keeps its tile.
    pub windowed_fullscreen: bool,
    /// Whether this is an XWayland window, when known.
    pub xwayland: Option<bool>,
}

impl WindowInfo {
    /// The supported game this window belongs to, if any.
    pub fn game(&self) -> Option<Game> {
        is_game_window(&self.app_id, &self.title)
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
/// (and natively): by Steam app id (`steam_app_238960`, `steam_app_2694490`),
/// by executable-like class (`pathofexile_x64steam.exe`, `PathOfExile2...`),
/// or by exact window title.
pub fn is_game_window(app_id: &str, title: &str) -> Option<Game> {
    let app = app_id.trim().to_lowercase();
    match app.as_str() {
        "steam_app_238960" => return Some(Game::Poe1),
        "steam_app_2694490" => return Some(Game::Poe2),
        _ => {}
    }
    let compact: String = app.chars().filter(|c| c.is_alphanumeric()).collect();
    if compact.starts_with("pathofexile2") {
        return Some(Game::Poe2);
    }
    if compact.starts_with("pathofexile") {
        return Some(Game::Poe1);
    }
    // Titles are only trusted when the class does not point elsewhere: a
    // browser tab called "Path of Exile" must not count.
    let class_is_generic =
        app.is_empty() || app.starts_with("steam_app_") || app.ends_with(".exe") || app == "wine";
    if class_is_generic {
        match title.trim() {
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
    /// niri's event stream (no geometry).
    Niri,
    /// sway / i3 IPC.
    Sway,
    /// `wlr-foreign-toplevel-management-unstable-v1`.
    WlrForeignToplevel,
    /// Nothing usable: no events are produced and the caller should assume
    /// the game is always focused.
    Assumed,
}

type StopFn = Box<dyn FnOnce() + Send>;

/// Emits de-duplicated focus events and remembers the latest one.
pub(crate) struct Emitter {
    tx: Sender<FocusEvent>,
    current: Arc<Mutex<Option<WindowInfo>>>,
    primed: bool,
}

impl Emitter {
    /// Reports the focused window, suppressing repeats of the same state.
    pub(crate) fn focus(&mut self, window: Option<WindowInfo>) {
        let mut current = self.current.lock().unwrap_or_else(|p| p.into_inner());
        if self.primed && *current == window {
            return;
        }
        self.primed = true;
        *current = window.clone();
        drop(current);
        let _ = self.tx.send(FocusEvent::Changed(window));
    }

    pub(crate) fn lost(&mut self, reason: impl Into<String>) {
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let _ = self.tx.send(FocusEvent::Lost(reason.into()));
    }
}

/// What a backend hands back after starting its thread.
pub(crate) struct Running {
    pub(crate) thread: JoinHandle<()>,
    pub(crate) stop: StopFn,
}

/// Watches which window has focus, on a background thread.
///
/// The first event describes the state at start-up.
pub struct FocusWatcher {
    backend: FocusBackend,
    reason: String,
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
    /// Starts the best backend available: Umbriel, Hyprland, niri, sway,
    /// then `wlr-foreign-toplevel`, and finally [`FocusBackend::Assumed`].
    /// Never fails for lack of a backend; see [`reason`](Self::reason).
    pub fn spawn() -> Result<FocusWatcher> {
        let mut skipped = Vec::new();
        for backend in [
            FocusBackend::Umbriel,
            FocusBackend::Hyprland,
            FocusBackend::Niri,
            FocusBackend::Sway,
            FocusBackend::WlrForeignToplevel,
        ] {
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
        let (tx, events) = channel();
        let current = Arc::new(Mutex::new(None));
        let emitter = Emitter {
            tx,
            current: Arc::clone(&current),
            primed: false,
        };
        let mut keepalive = None;
        let (running, reason) = match backend {
            FocusBackend::Umbriel => (
                Some(umbriel::start(emitter)?),
                "Umbriel IPC socket found".to_string(),
            ),
            FocusBackend::Hyprland => (
                Some(hyprland::start(emitter)?),
                "HYPRLAND_INSTANCE_SIGNATURE is set".to_string(),
            ),
            FocusBackend::Niri => (
                Some(niri::start(emitter)?),
                "NIRI_SOCKET is set".to_string(),
            ),
            FocusBackend::Sway => (Some(sway::start(emitter)?), "SWAYSOCK is set".to_string()),
            FocusBackend::WlrForeignToplevel => (
                Some(wlr::start(emitter)?),
                "compositor advertises zwlr_foreign_toplevel_manager_v1".to_string(),
            ),
            FocusBackend::Assumed => {
                // Keep the sender alive so `recv` blocks instead of erroring.
                keepalive = Some(emitter);
                (None, "focus is assumed".to_string())
            }
        };
        let (thread, stop) = match running {
            Some(running) => (Some(running.thread), Some(running.stop)),
            None => (None, None),
        };
        Ok(FocusWatcher {
            backend,
            reason,
            events,
            current,
            stop,
            thread,
            _keepalive: keepalive,
        })
    }

    /// Starts the Umbriel backend against an explicit client (a non-default socket).
    pub fn spawn_umbriel(client: crate::umbriel::UmbrielClient) -> Result<FocusWatcher> {
        let (tx, events) = channel();
        let current = Arc::new(Mutex::new(None));
        let emitter = Emitter {
            tx,
            current: Arc::clone(&current),
            primed: false,
        };
        let running = umbriel::start_with(client, emitter)?;
        Ok(FocusWatcher {
            backend: FocusBackend::Umbriel,
            reason: "explicit Umbriel socket".to_string(),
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
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// True when focus cannot be tracked and the game should be treated as
    /// always focused.
    pub fn is_assumed(&self) -> bool {
        self.backend == FocusBackend::Assumed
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
        assert_eq!(watcher.try_recv().unwrap(), None);
        assert_eq!(watcher.current(), None);
    }
}
