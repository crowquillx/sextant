//! Focus tracking that survives its backend.
//!
//! A [`FocusWatcher`] is finished once its compositor connection drops. A
//! [`FocusTracker`] owns one, restarts it with backoff, and tells the caller
//! at every moment whether the focus it reports is tracked or merely assumed.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::status::{BackendState, Backoff};
use crate::windows::{FocusBackend, FocusEvent, FocusWatcher, WindowInfo};

/// How often a tracker without any backend looks for one again (XWayland may
/// only be started by the compositor when the first X11 client appears).
const REPROBE: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 20 });
const TICK: Duration = Duration::from_millis(200);

/// What a [`FocusTracker`] currently knows about its own footing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusStatus {
    /// The backend in use ([`FocusBackend::Assumed`] while there is none).
    pub backend: FocusBackend,
    /// How well it works, with reason and remedy.
    pub state: BackendState,
    /// True while focus is not tracked: nothing but the assumption that the
    /// game is focused is available, and keys must not be injected on the
    /// strength of it unless the user opted in.
    pub assumed: bool,
    /// Why this backend was chosen and others skipped.
    pub detail: String,
}

/// What a [`FocusTracker`] reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackerEvent {
    /// The focused window changed (`None`: nothing, or nothing visible to the backend).
    Changed(Option<WindowInfo>),
    /// The tracker's footing changed: connected, lost, reconnected.
    Status(FocusStatus),
}

struct Shared {
    status: FocusStatus,
    current: Option<WindowInfo>,
}

/// A self-healing [`FocusWatcher`].
///
/// ```no_run
/// use sextant_platform::windows::{FocusTracker, TrackerEvent};
///
/// let tracker = FocusTracker::spawn()?;
/// while let Ok(event) = tracker.recv() {
///     match event {
///         TrackerEvent::Changed(window) => println!("focus: {window:?}"),
///         TrackerEvent::Status(status) => println!("{}: {}", status.backend.name(), status.state),
///     }
/// }
/// # Ok::<(), sextant_platform::Error>(())
/// ```
pub struct FocusTracker {
    events: Receiver<TrackerEvent>,
    shared: Arc<Mutex<Shared>>,
    stop: Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for FocusTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FocusTracker")
            .field("status", &self.status())
            .finish()
    }
}

fn status_of(watcher: &FocusWatcher) -> FocusStatus {
    FocusStatus {
        backend: watcher.backend(),
        state: watcher.state(),
        assumed: watcher.is_assumed(),
        detail: watcher.reason(),
    }
}

/// The status while a lost backend is being reconnected.
fn reconnecting(backend: FocusBackend, reason: &str, attempt: u32) -> FocusStatus {
    FocusStatus {
        backend: FocusBackend::Assumed,
        state: BackendState::unavailable(
            format!("{} stopped: {reason}", backend.name()),
            format!("reconnecting automatically (attempt {attempt}); nothing to do unless this persists"),
        ),
        assumed: true,
        detail: format!("lost {}", backend.name()),
    }
}

struct Worker {
    tx: Sender<TrackerEvent>,
    shared: Arc<Mutex<Shared>>,
    stop: Receiver<()>,
}

impl Worker {
    fn publish_status(&self, status: FocusStatus) {
        let mut shared = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        if shared.status == status {
            return;
        }
        shared.status = status.clone();
        drop(shared);
        let _ = self.tx.send(TrackerEvent::Status(status));
    }

    fn publish_window(&self, window: Option<WindowInfo>) {
        self.shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .current = window.clone();
        let _ = self.tx.send(TrackerEvent::Changed(window));
    }

    /// Sleeps up to `duration`; returns true when asked to stop.
    fn pause(&self, duration: Duration) -> bool {
        !matches!(
            self.stop.recv_timeout(duration),
            Err(RecvTimeoutError::Timeout)
        )
    }

    fn stopped(&self) -> bool {
        !matches!(self.stop.try_recv(), Err(TryRecvError::Empty))
    }

    fn run(self, mut spawn: impl FnMut() -> Result<FocusWatcher>, first: Option<FocusWatcher>) {
        let mut backoff = Backoff::default();
        let mut next = first;
        loop {
            let watcher = match next.take().map(Ok).unwrap_or_else(&mut spawn) {
                Ok(watcher) => watcher,
                Err(err) => {
                    self.publish_status(FocusStatus {
                        backend: FocusBackend::Assumed,
                        state: BackendState::from_error(&err, "retrying automatically"),
                        assumed: true,
                        detail: err.to_string(),
                    });
                    if self.pause(backoff.fail()) {
                        return;
                    }
                    continue;
                }
            };
            self.publish_status(status_of(&watcher));
            if watcher.is_assumed() {
                // Nothing to listen to; look again later for a real backend.
                if self.pause(REPROBE) {
                    return;
                }
                continue;
            }
            let backend = watcher.backend();
            let started = Instant::now();
            let reason = loop {
                match watcher.recv_timeout(TICK) {
                    Ok(Some(FocusEvent::Changed(window))) => self.publish_window(window),
                    Ok(Some(FocusEvent::Lost(reason))) => break reason,
                    Ok(None) => {}
                    Err(err) => break err.to_string(),
                }
                self.publish_status(status_of(&watcher));
                if self.stopped() {
                    return;
                }
            };
            drop(watcher);
            // A backend that ran for a while earns a fresh, short backoff.
            if started.elapsed() > Duration::from_secs(10) {
                backoff.succeed();
            }
            let delay = backoff.fail();
            self.publish_status(reconnecting(backend, &reason, backoff.failures()));
            self.publish_window(None);
            if self.pause(delay) {
                return;
            }
        }
    }
}

impl FocusTracker {
    /// Starts tracking with the best backend available and keeps it alive.
    ///
    /// Only fails when the worker thread cannot be created. Lack of a
    /// backend is a [`FocusStatus`], not an error.
    pub fn spawn() -> Result<FocusTracker> {
        Self::spawn_using(FocusWatcher::spawn)
    }

    /// Like [`spawn`](Self::spawn) with a custom way to start the watcher
    /// (one specific backend, or a test double).
    pub fn spawn_using(
        mut start: impl FnMut() -> Result<FocusWatcher> + Send + 'static,
    ) -> Result<FocusTracker> {
        // The first attempt runs here so that `status` and `current` are
        // meaningful as soon as this returns.
        let first = start();
        let (status, current, first) = match first {
            Ok(watcher) => (status_of(&watcher), watcher.current(), Some(watcher)),
            Err(err) => (
                FocusStatus {
                    backend: FocusBackend::Assumed,
                    state: BackendState::from_error(&err, "retrying automatically"),
                    assumed: true,
                    detail: err.to_string(),
                },
                None,
                None,
            ),
        };
        let shared = Arc::new(Mutex::new(Shared { status, current }));
        let (tx, events) = channel();
        let (stop, stop_rx) = channel();
        let worker = Worker {
            tx,
            shared: Arc::clone(&shared),
            stop: stop_rx,
        };
        let thread = std::thread::Builder::new()
            .name("sextant-focus-tracker".into())
            .spawn(move || worker.run(start, first))?;
        Ok(FocusTracker {
            events,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// The tracker's current footing.
    pub fn status(&self) -> FocusStatus {
        self.shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .status
            .clone()
    }

    /// True while focus is not tracked (no backend, or reconnecting).
    pub fn is_assumed(&self) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .status
            .assumed
    }

    /// The most recently reported focused window.
    pub fn current(&self) -> Option<WindowInfo> {
        self.shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .current
            .clone()
    }

    /// Blocks until the next event.
    pub fn recv(&self) -> Result<TrackerEvent> {
        self.events
            .recv()
            .map_err(|_| Error::Disconnected("focus tracker stopped".into()))
    }

    /// Waits up to `timeout` for the next event; `Ok(None)` on timeout.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<TrackerEvent>> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Ok(Some(event)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(Error::Disconnected("focus tracker stopped".into()))
            }
        }
    }
}

impl Drop for FocusTracker {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};

    use super::*;
    use crate::windows::{Emitter, Found};

    fn window(title: &str) -> WindowInfo {
        WindowInfo {
            id: Some("1".into()),
            app_id: "steam_app_238960".into(),
            title: title.into(),
            pid: None,
            geometry: None,
            output: None,
            output_geometry: None,
            fullscreen: false,
            windowed_fullscreen: false,
            dpi: None,
            xwayland: Some(true),
        }
    }

    /// Waits for an event satisfying `wanted`.
    fn expect(tracker: &FocusTracker, what: &str, wanted: impl Fn(&TrackerEvent) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("no event: {what}"));
            match tracker.recv_timeout(left).unwrap() {
                Some(event) if wanted(&event) => return,
                Some(_) => {}
                None => panic!("no event: {what}"),
            }
        }
    }

    #[test]
    fn a_lost_backend_is_reconnected_and_focus_is_assumed_in_between() {
        // Every start hands the test the new watcher's emitter.
        let (handles, emitters) = channel::<Emitter>();
        let handles: Mutex<Sender<Emitter>> = Mutex::new(handles);
        let mut attempt = 0;
        let tracker = FocusTracker::spawn_using(move || {
            attempt += 1;
            // The second start fails once: the compositor is still restarting.
            if attempt == 2 {
                return Err(Error::unsupported("Hyprland IPC", "socket not there yet"));
            }
            let (watcher, emitter) = FocusWatcher::test_double(FocusBackend::Hyprland);
            handles.lock().unwrap().send(emitter).unwrap();
            Ok(watcher)
        })
        .unwrap();

        let status = tracker.status();
        assert_eq!(status.backend, FocusBackend::Hyprland);
        assert!(status.state.is_working() && !status.assumed);

        let mut first = emitters.recv().unwrap();
        first.focus(Some(window("Path of Exile")));
        expect(&tracker, "focus on the game", |event| {
            matches!(event, TrackerEvent::Changed(Some(w)) if w.title == "Path of Exile")
        });
        assert_eq!(tracker.current().unwrap().title, "Path of Exile");

        // The backend dies: focus is no longer known, and the tracker says so.
        first.lost("Hyprland closed the event socket");
        expect(&tracker, "lost status", |event| {
            matches!(event, TrackerEvent::Status(status)
                if status.assumed && status.state.reason().is_some_and(|r| r.contains("closed the event socket")))
        });
        expect(&tracker, "focus cleared", |event| {
            matches!(event, TrackerEvent::Changed(None))
        });
        assert_eq!(tracker.current(), None);

        // The failed restart is reported with the error's own remedy...
        expect(&tracker, "failed restart", |event| {
            matches!(event, TrackerEvent::Status(status)
                if status.assumed && status.state.remedy() == Some("socket not there yet"))
        });
        // ...and the one after that brings tracking back.
        expect(&tracker, "tracking again", |event| {
            matches!(event, TrackerEvent::Status(status)
                if !status.assumed && status.backend == FocusBackend::Hyprland)
        });
        assert!(!tracker.is_assumed());
        let mut second = emitters.recv().unwrap();
        second.focus(Some(window("Path of Exile 2")));
        expect(&tracker, "focus after reconnect", |event| {
            matches!(event, TrackerEvent::Changed(Some(w)) if w.title == "Path of Exile 2")
        });
    }

    #[test]
    fn what_a_running_backend_finds_later_is_reported() {
        let found = Arc::new(Mutex::new(Found { state: BackendState::degraded("no positions"), note: Some("no X11 geometry".into()) }));
        let (mut watcher, mut emitter) = FocusWatcher::test_double(FocusBackend::WlrForeignToplevel);
        watcher.found = Some(Arc::clone(&found));
        let mut first = Some(watcher);
        let tracker = FocusTracker::spawn_using(move || first.take().ok_or_else(|| Error::unsupported("focus", "started once"))).unwrap();
        emitter.focus(Some(window("Path of Exile")));
        expect(&tracker, "the tracker running", |event| matches!(event, TrackerEvent::Changed(Some(_))));
        assert!(tracker.status().detail.ends_with("; no X11 geometry"));
        // XWayland came up.
        *found.lock().unwrap() = Found { state: BackendState::degraded("some positions"), note: Some("X11 geometry".into()) };
        expect(&tracker, "the new state", |event| {
            matches!(event, TrackerEvent::Status(status)
                if status.state.reason() == Some("some positions") && status.detail.ends_with("; X11 geometry"))
        });
    }

    #[test]
    fn without_a_backend_focus_is_assumed_until_one_appears() {
        let (handles, emitters) = channel::<Emitter>();
        let handles: Mutex<Sender<Emitter>> = Mutex::new(handles);
        let mut attempt = 0;
        let tracker = FocusTracker::spawn_using(move || {
            attempt += 1;
            let backend = if attempt < 3 {
                FocusBackend::Assumed
            } else {
                // XWayland came up with the first X11 client.
                FocusBackend::XWayland
            };
            let (watcher, emitter) = FocusWatcher::test_double(backend);
            handles.lock().unwrap().send(emitter).unwrap();
            Ok(watcher)
        })
        .unwrap();
        // Before any backend exists the status is "assumed", with a remedy.
        let first = tracker.status();
        assert!(first.assumed);
        assert_eq!(first.backend, FocusBackend::Assumed);
        assert!(first.state.remedy().is_some());
        expect(&tracker, "a real backend", |event| {
            matches!(event, TrackerEvent::Status(status)
                if !status.assumed && status.backend == FocusBackend::XWayland)
        });
        assert_eq!(tracker.status().state.label(), "degraded");
        drop(emitters);
    }
}
