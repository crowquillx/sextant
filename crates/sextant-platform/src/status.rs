//! Observable backend state and reconnect pacing.
//!
//! Every backend in this crate (focus tracking, key injection, clipboard,
//! hotkeys) can say at any time which of three states it is in, in words fit
//! for a settings page:
//!
//! * [`BackendState::Working`]: fully functional.
//! * [`BackendState::Degraded`]: functional with a stated limitation.
//! * [`BackendState::Unavailable`]: not functional, with what to do about it.
//!
//! ```
//! use sextant_platform::status::BackendState;
//!
//! let state = BackendState::degraded("only fullscreen windows have a known size");
//! assert!(state.is_usable());
//! assert_eq!(state.label(), "degraded");
//! ```

use std::fmt;
use std::time::Duration;

use crate::error::Error;

/// How well a backend works right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendState {
    /// Fully functional.
    Working,
    /// Functional, with a limitation the user should know about.
    Degraded {
        /// What is limited and why.
        reason: String,
        /// What the user can do to lift the limitation, when anything.
        remedy: Option<String>,
    },
    /// Not functional.
    Unavailable {
        /// Why it does not work.
        reason: String,
        /// What the user can do about it.
        remedy: String,
    },
}

impl BackendState {
    /// A degraded state without a remedy.
    pub fn degraded(reason: impl Into<String>) -> BackendState {
        BackendState::Degraded {
            reason: reason.into(),
            remedy: None,
        }
    }

    /// A degraded state with a remedy.
    pub fn degraded_with(reason: impl Into<String>, remedy: impl Into<String>) -> BackendState {
        BackendState::Degraded {
            reason: reason.into(),
            remedy: Some(remedy.into()),
        }
    }

    /// An unavailable state.
    pub fn unavailable(reason: impl Into<String>, remedy: impl Into<String>) -> BackendState {
        BackendState::Unavailable {
            reason: reason.into(),
            remedy: remedy.into(),
        }
    }

    /// Derives the state a failed connection attempt leaves a backend in.
    ///
    /// The error's own hint becomes the remedy; errors without one (I/O,
    /// protocol failures) get `fallback_remedy`.
    pub fn from_error(err: &Error, fallback_remedy: &str) -> BackendState {
        match err {
            Error::Unsupported { what, hint } => BackendState::Unavailable {
                reason: format!("{what} is not available"),
                remedy: hint.clone(),
            },
            Error::PermissionDenied { what, hint } => BackendState::Unavailable {
                reason: format!("permission denied for {what}"),
                remedy: hint.clone(),
            },
            other => BackendState::Unavailable {
                reason: other.to_string(),
                remedy: fallback_remedy.to_string(),
            },
        }
    }

    /// True for [`Working`](Self::Working) and [`Degraded`](Self::Degraded).
    pub fn is_usable(&self) -> bool {
        !matches!(self, BackendState::Unavailable { .. })
    }

    /// True only for [`Working`](Self::Working).
    pub fn is_working(&self) -> bool {
        matches!(self, BackendState::Working)
    }

    /// `working`, `degraded` or `unavailable`.
    pub fn label(&self) -> &'static str {
        match self {
            BackendState::Working => "working",
            BackendState::Degraded { .. } => "degraded",
            BackendState::Unavailable { .. } => "unavailable",
        }
    }

    /// The limitation or failure, when there is one.
    pub fn reason(&self) -> Option<&str> {
        match self {
            BackendState::Working => None,
            BackendState::Degraded { reason, .. } | BackendState::Unavailable { reason, .. } => {
                Some(reason)
            }
        }
    }

    /// What the user can do, when anything.
    pub fn remedy(&self) -> Option<&str> {
        match self {
            BackendState::Working => None,
            BackendState::Degraded { remedy, .. } => remedy.as_deref(),
            BackendState::Unavailable { remedy, .. } => Some(remedy),
        }
    }
}

impl fmt::Display for BackendState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())?;
        if let Some(reason) = self.reason() {
            write!(f, ": {reason}")?;
        }
        if let Some(remedy) = self.remedy() {
            write!(f, " ({remedy})")?;
        }
        Ok(())
    }
}

/// One line of a settings status list: which mechanism serves a feature and
/// how well.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendStatus {
    /// The mechanism in use (`XWayland`, `uinput`, ...), or `none`.
    pub backend: String,
    /// How well it works.
    pub state: BackendState,
}

impl BackendStatus {
    /// Builds a status line.
    pub fn new(backend: impl Into<String>, state: BackendState) -> BackendStatus {
        BackendStatus {
            backend: backend.into(),
            state,
        }
    }
}

impl fmt::Display for BackendStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.backend, self.state)
    }
}

/// Exponential reconnect pacing: 250 ms, doubling up to 30 s.
///
/// Pure state; the caller does the sleeping, so it is testable and usable
/// from both worker threads and lazy "retry on next use" handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    initial: Duration,
    max: Duration,
    failures: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff::new(Duration::from_millis(250), Duration::from_secs(30))
    }
}

impl Backoff {
    /// A backoff starting at `initial` and capped at `max`.
    pub fn new(initial: Duration, max: Duration) -> Backoff {
        Backoff {
            initial,
            max: max.max(initial),
            failures: 0,
        }
    }

    /// Records a failure and returns how long to wait before the next attempt.
    pub fn fail(&mut self) -> Duration {
        let shift = self.failures.min(20);
        self.failures = self.failures.saturating_add(1);
        self.initial
            .checked_mul(1u32 << shift)
            .map_or(self.max, |delay| delay.min(self.max))
    }

    /// Records a success: the next failure waits the initial delay again.
    pub fn succeed(&mut self) {
        self.failures = 0;
    }

    /// Consecutive failures so far.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_the_cap_and_resets() {
        let mut backoff = Backoff::new(Duration::from_millis(250), Duration::from_secs(2));
        let delays: Vec<u64> = (0..6).map(|_| backoff.fail().as_millis() as u64).collect();
        assert_eq!(delays, [250, 500, 1000, 2000, 2000, 2000]);
        assert_eq!(backoff.failures(), 6);
        backoff.succeed();
        assert_eq!(backoff.fail(), Duration::from_millis(250));
        // Many failures never overflow.
        let mut backoff = Backoff::default();
        for _ in 0..100 {
            assert!(backoff.fail() <= Duration::from_secs(30));
        }
    }

    #[test]
    fn states_describe_themselves() {
        assert!(BackendState::Working.is_working());
        assert_eq!(BackendState::Working.to_string(), "working");
        let degraded = BackendState::degraded_with("no geometry", "run the game fullscreen");
        assert!(degraded.is_usable() && !degraded.is_working());
        assert_eq!(
            degraded.to_string(),
            "degraded: no geometry (run the game fullscreen)"
        );
        let state = BackendState::from_error(
            &Error::denied("/dev/uinput", "add a udev rule"),
            "restart Sextant",
        );
        assert!(!state.is_usable());
        assert_eq!(state.remedy(), Some("add a udev rule"));
        let state = BackendState::from_error(&Error::Ipc("bad reply".into()), "restart Sextant");
        assert_eq!(state.remedy(), Some("restart Sextant"));
        assert_eq!(
            BackendStatus::new("uinput", BackendState::Working).to_string(),
            "uinput: working"
        );
    }
}
