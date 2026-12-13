//! A key sender that reconnects.

use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::input::{InputBackend, InputSelection, KeySender, ModifierProbe, Timing};
use crate::keys::{Chord, Modifiers};
use crate::status::{BackendState, BackendStatus, Backoff};

type Connector = Box<dyn FnMut() -> Result<InputSelection> + Send>;

/// Whether an error means the sender's connection is gone (as opposed to a
/// request that can never work, such as an unmappable character).
pub(crate) fn is_connection_error(err: &Error) -> bool {
    matches!(
        err,
        Error::Io(_) | Error::Wayland(_) | Error::Ipc(_) | Error::Disconnected(_)
    )
}

/// A [`KeySender`] that survives its backend going away.
///
/// The compositor restarting, the portal session being closed or the uinput
/// device vanishing all make a plain sender fail forever. This wrapper
/// connects on first use, reconnects when an operation fails with a
/// connection error (retrying that operation once), paces further attempts
/// with exponential backoff, and can always say what state it is in
/// ([`status`](Self::status)).
///
/// ```no_run
/// use sextant_platform::input::{KeySender, ResilientSender};
///
/// let mut keys = ResilientSender::new();
/// println!("{}", keys.status());         // "none: unavailable: not connected yet ..."
/// keys.tap(&"ctrl+c".parse()?)?;          // connects, then taps
/// println!("{}", keys.status());         // "virtual keyboard: working"
/// # Ok::<(), sextant_platform::Error>(())
/// ```
pub struct ResilientSender {
    connector: Connector,
    current: Option<InputSelection>,
    last_backend: Option<InputBackend>,
    backoff: Backoff,
    retry_at: Option<Instant>,
    /// Why there is no connection, when there is none.
    failure: Option<BackendState>,
    timing: Option<Timing>,
    release_timeout: Option<Duration>,
    /// A probe set while there was no connection, for the next one.
    pending_probe: Option<Option<Box<dyn ModifierProbe>>>,
    reconnects: u32,
}

impl std::fmt::Debug for ResilientSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResilientSender")
            .field("status", &self.status())
            .field("reconnects", &self.reconnects)
            .finish()
    }
}

impl Default for ResilientSender {
    fn default() -> Self {
        Self::new()
    }
}

impl ResilientSender {
    /// A sender that uses [`input::connect`](crate::input::connect). Nothing
    /// is connected until first use or [`connect_now`](Self::connect_now).
    pub fn new() -> ResilientSender {
        Self::with_connector(crate::input::connect)
    }

    /// A sender that obtains its backend from `connector` (for a fixed
    /// backend, libei options, or tests).
    pub fn with_connector(
        connector: impl FnMut() -> Result<InputSelection> + Send + 'static,
    ) -> ResilientSender {
        ResilientSender {
            connector: Box::new(connector),
            current: None,
            last_backend: None,
            backoff: Backoff::default(),
            retry_at: None,
            failure: None,
            timing: None,
            release_timeout: None,
            pending_probe: None,
            reconnects: 0,
        }
    }

    /// Connects now if not connected, ignoring the backoff pause. Call it at
    /// start-up (to learn the state early) and from a "retry" button.
    pub fn connect_now(&mut self) -> Result<()> {
        if self.current.is_some() {
            return Ok(());
        }
        self.retry_at = None;
        self.ensure().map(|_| ())
    }

    /// The backend in use, when connected.
    pub fn current_backend(&self) -> Option<InputBackend> {
        self.current.as_ref().map(|s| s.backend)
    }

    /// Why the current backend was chosen, when connected.
    pub fn reason(&self) -> Option<&str> {
        self.current.as_ref().map(|s| s.reason.as_str())
    }

    /// How many times a lost connection was re-established.
    pub fn reconnects(&self) -> u32 {
        self.reconnects
    }

    /// When the next automatic reconnect attempt is allowed, while disconnected.
    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at.filter(|_| self.current.is_none())
    }

    /// Which backend serves key injection and how well, for a settings page.
    pub fn status(&self) -> BackendStatus {
        match &self.current {
            Some(selection) => {
                BackendStatus::new(selection.backend.name(), selection.sender.state())
            }
            None => BackendStatus::new(
                "none",
                self.failure.clone().unwrap_or_else(|| {
                    BackendState::unavailable(
                        "not connected yet",
                        "it connects when a key is first sent",
                    )
                }),
            ),
        }
    }

    fn ensure(&mut self) -> Result<&mut InputSelection> {
        if self.current.is_none() {
            if let Some(at) = self.retry_at
                && let Some(left) = at.checked_duration_since(Instant::now())
            {
                let why = self
                    .failure
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                return Err(Error::Disconnected(format!(
                    "key injection is {why}; next attempt in {:.1} s",
                    left.as_secs_f32()
                )));
            }
            match (self.connector)() {
                Ok(mut selection) => {
                    if let Some(timing) = self.timing {
                        selection.sender.set_timing(timing);
                    }
                    if let Some(timeout) = self.release_timeout {
                        selection.sender.set_release_timeout(timeout);
                    }
                    if let Some(probe) = self.pending_probe.take() {
                        selection.sender.set_modifier_probe(probe);
                    }
                    if self.last_backend.is_some() {
                        self.reconnects += 1;
                    }
                    self.last_backend = Some(selection.backend);
                    self.backoff.succeed();
                    self.retry_at = None;
                    self.failure = None;
                    self.current = Some(selection);
                }
                Err(err) => {
                    self.retry_at = Some(Instant::now() + self.backoff.fail());
                    self.failure = Some(BackendState::from_error(
                        &err,
                        "Sextant keeps retrying; check `sextant doctor` for what is missing",
                    ));
                    return Err(err);
                }
            }
        }
        Ok(self.current.as_mut().expect("connected above"))
    }

    fn lost(&mut self, err: &Error) {
        self.current = None;
        self.retry_at = None;
        self.failure = Some(BackendState::unavailable(
            format!("the connection was lost: {err}"),
            "Sextant reconnects on the next key it sends",
        ));
    }

    fn with<T>(&mut self, op: impl Fn(&mut dyn KeySender) -> Result<T>) -> Result<T> {
        let first = op(self.ensure()?.sender.as_mut());
        match first {
            Err(err) if is_connection_error(&err) => {
                self.lost(&err);
                op(self.ensure()?.sender.as_mut())
            }
            other => other,
        }
    }
}

impl KeySender for ResilientSender {
    /// The backend in use, or the last one used, or the system's first
    /// choice (the virtual keyboard on Linux, `SendInput` on Windows) when
    /// nothing was ever connected; prefer
    /// [`current_backend`](ResilientSender::current_backend).
    fn backend(&self) -> InputBackend {
        self.current_backend().or(self.last_backend).unwrap_or(if cfg!(windows) {
            InputBackend::SendInput
        } else {
            InputBackend::VirtualKeyboard
        })
    }

    fn timing(&self) -> Timing {
        match (&self.current, self.timing) {
            (Some(selection), _) => selection.sender.timing(),
            (None, Some(timing)) => timing,
            (None, None) => Timing::default(),
        }
    }

    fn set_timing(&mut self, timing: Timing) {
        self.timing = Some(timing);
        if let Some(selection) = &mut self.current {
            selection.sender.set_timing(timing);
        }
    }

    fn press(&mut self, chord: &Chord) -> Result<()> {
        self.with(|sender| sender.press(chord))
    }

    fn release(&mut self, chord: &Chord) -> Result<()> {
        self.with(|sender| sender.release(chord))
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.with(|sender| sender.type_text(text))
    }

    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()> {
        self.with(|sender| sender.release_modifiers(mods))
    }

    fn can_release_foreign_modifiers(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|s| s.sender.can_release_foreign_modifiers())
    }

    fn state(&self) -> BackendState {
        self.status().state
    }

    /// Goes to the current connection, or to the next one when there is none. A probe cannot
    /// be copied, so a connection made after losing one uses its backend's own probe.
    fn set_modifier_probe(&mut self, probe: Option<Box<dyn ModifierProbe>>) {
        match &mut self.current {
            Some(selection) => selection.sender.set_modifier_probe(probe),
            None => self.pending_probe = Some(probe),
        }
    }

    fn set_release_timeout(&mut self, timeout: Duration) {
        self.release_timeout = Some(timeout);
        if let Some(selection) = &mut self.current {
            selection.sender.set_release_timeout(timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    /// A sender whose connection can be cut from outside.
    struct Fake {
        alive: Arc<AtomicBool>,
        taps: Arc<AtomicUsize>,
        probes: Arc<AtomicUsize>,
        timing: Timing,
    }

    impl KeySender for Fake {
        fn backend(&self) -> InputBackend {
            InputBackend::Uinput
        }
        fn timing(&self) -> Timing {
            self.timing
        }
        fn set_timing(&mut self, timing: Timing) {
            self.timing = timing;
        }
        fn press(&mut self, chord: &Chord) -> Result<()> {
            if chord.key == crate::keys::Key::Char('é') {
                return Err(Error::Unmappable("é".into()));
            }
            if !self.alive.load(Ordering::SeqCst) {
                return Err(Error::Wayland("broken pipe".into()));
            }
            self.taps.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn release(&mut self, _: &Chord) -> Result<()> {
            Ok(())
        }
        fn type_text(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn release_modifiers(&mut self, _: Modifiers) -> Result<()> {
            Ok(())
        }
        fn can_release_foreign_modifiers(&self) -> bool {
            true
        }
        fn set_modifier_probe(&mut self, _: Option<Box<dyn ModifierProbe>>) {
            self.probes.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct World {
        /// Whether the "compositor" accepts connections.
        up: Arc<AtomicBool>,
        /// The liveness flag of the most recent connection.
        alive: Arc<std::sync::Mutex<Arc<AtomicBool>>>,
        connects: Arc<AtomicUsize>,
        taps: Arc<AtomicUsize>,
        probes: Arc<AtomicUsize>,
    }

    fn world() -> (World, ResilientSender) {
        let world = World {
            up: Arc::new(AtomicBool::new(true)),
            alive: Arc::default(),
            connects: Arc::default(),
            taps: Arc::default(),
            probes: Arc::default(),
        };
        let (up, alive, connects, taps, probes) = (
            Arc::clone(&world.up),
            Arc::clone(&world.alive),
            Arc::clone(&world.connects),
            Arc::clone(&world.taps),
            Arc::clone(&world.probes),
        );
        let sender = ResilientSender::with_connector(move || {
            connects.fetch_add(1, Ordering::SeqCst);
            if !up.load(Ordering::SeqCst) {
                return Err(Error::unsupported("fake backend", "start the compositor"));
            }
            let flag = Arc::new(AtomicBool::new(true));
            *alive.lock().unwrap() = Arc::clone(&flag);
            Ok(InputSelection {
                sender: Box::new(Fake {
                    alive: flag,
                    taps: Arc::clone(&taps),
                    probes: Arc::clone(&probes),
                    timing: Timing::default(),
                }),
                backend: InputBackend::Uinput,
                reason: "fake".into(),
            })
        });
        (world, sender)
    }

    fn chord(text: &str) -> Chord {
        text.parse().unwrap()
    }

    #[test]
    fn connects_lazily_and_reconnects_after_a_lost_connection() {
        let (world, mut sender) = world();
        sender.set_timing(Timing::INSTANT);
        assert_eq!(sender.status().backend, "none");
        assert!(!sender.status().state.is_usable());
        assert_eq!(world.connects.load(Ordering::SeqCst), 0);
        // A probe set before the first connection reaches it.
        sender.set_modifier_probe(None);

        sender.tap(&chord("ctrl+c")).unwrap();
        assert_eq!(world.connects.load(Ordering::SeqCst), 1);
        assert_eq!(sender.status().to_string(), "uinput: working");
        // The timing set before connecting was applied to the new sender.
        assert_eq!(sender.timing(), Timing::INSTANT);
        assert_eq!(world.probes.load(Ordering::SeqCst), 1);

        // The connection dies; the next tap reconnects and still goes out.
        world.alive.lock().unwrap().store(false, Ordering::SeqCst);
        sender.tap(&chord("ctrl+c")).unwrap();
        assert_eq!(world.connects.load(Ordering::SeqCst), 2);
        assert_eq!(world.taps.load(Ordering::SeqCst), 2);
        assert_eq!(sender.reconnects(), 1);
        assert_eq!(sender.timing(), Timing::INSTANT);
    }

    #[test]
    fn failed_reconnects_back_off_and_are_reported() {
        let (world, mut sender) = world();
        sender.set_timing(Timing::INSTANT);
        sender.tap(&chord("a")).unwrap();
        world.up.store(false, Ordering::SeqCst);
        world.alive.lock().unwrap().store(false, Ordering::SeqCst);

        let err = sender.tap(&chord("a")).unwrap_err();
        assert!(matches!(err, Error::Unsupported { .. }), "{err:?}");
        let status = sender.status();
        assert_eq!(status.backend, "none");
        assert_eq!(status.state.remedy(), Some("start the compositor"));
        assert!(sender.retry_at().is_some());
        // Within the backoff pause nothing hammers the backend.
        let before = world.connects.load(Ordering::SeqCst);
        let err = sender.tap(&chord("a")).unwrap_err();
        assert!(matches!(err, Error::Disconnected(_)), "{err:?}");
        assert_eq!(world.connects.load(Ordering::SeqCst), before);

        // A manual retry ignores the pause; once the backend is back it works.
        assert!(sender.connect_now().is_err());
        world.up.store(true, Ordering::SeqCst);
        sender.connect_now().unwrap();
        sender.tap(&chord("a")).unwrap();
        assert!(sender.status().state.is_working());
        assert_eq!(sender.retry_at(), None);
    }

    #[test]
    fn request_errors_do_not_drop_the_connection() {
        let (world, mut sender) = world();
        sender.set_timing(Timing::INSTANT);
        let err = sender.tap(&chord("ctrl+é")).unwrap_err();
        assert!(matches!(err, Error::Unmappable(_)));
        sender.tap(&chord("a")).unwrap();
        assert_eq!(world.connects.load(Ordering::SeqCst), 1);
    }
}
