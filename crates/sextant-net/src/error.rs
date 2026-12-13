//! Error type shared by every network call in this crate.

use std::time::Duration;

/// Everything that can go wrong while talking to a remote service.
#[derive(Debug, Clone, thiserror::Error)]
pub enum NetError {
    /// The server answered 429, or the local limiter refused/gave up waiting.
    /// `retry_after` is how long the caller must wait before trying again.
    #[error("rate limited{}: wait {}s", policy.as_deref().map(|p| format!(" ({p})")).unwrap_or_default(), (retry_after.as_secs_f32().ceil() as u64).max(1))]
    RateLimited {
        /// Time to wait before the next attempt.
        retry_after: Duration,
        /// Name of the policy that tripped, when known.
        policy: Option<String>,
        /// `true` when the request was refused locally and never sent.
        local: bool,
    },
    /// Non-success HTTP status that is not a rate limit.
    #[error("HTTP {status}: {message}")]
    Http {
        /// HTTP status code.
        status: u16,
        /// Server-provided error message or a body excerpt.
        message: String,
    },
    /// The service answered 2xx but reported an application-level error.
    #[error("API error {code}: {message}")]
    Api {
        /// Service-specific error code.
        code: i64,
        /// Human-readable message.
        message: String,
    },
    /// The body could not be decoded into the expected shape.
    #[error("could not read response: {0}")]
    Decode(String),
    /// No connection could be made (DNS, TCP, TLS, timeout).
    #[error("offline or unreachable: {0}")]
    Offline(String),
    /// The call needs a `POESESSID` but none is configured.
    #[error("this action requires signing in under Settings → General")]
    SessionRequired,
    /// The server refused the `POESESSID` (401/403, or a redirect to the login page).
    #[error("session expired or invalid: sign in again under Settings → General")]
    SessionExpired,
    /// The caller passed arguments the API would reject.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// Local disk problem (cache).
    #[error("I/O error: {0}")]
    Io(String),
}

impl NetError {
    /// Seconds to wait when this is a rate-limit error.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            NetError::RateLimited { retry_after, .. } => Some(*retry_after),
            _ => None,
        }
    }

    /// Whether the failure means "no network", so stale cached data is acceptable.
    pub fn is_offline(&self) -> bool {
        matches!(self, NetError::Offline(_))
    }

    /// Whether the request never reached the server (the name did not resolve, the connection
    /// was refused or not made), so the server did not count it against a rate limit.
    pub fn never_sent(&self) -> bool {
        matches!(self, NetError::Offline(m) if m.starts_with(NOT_CONNECTED))
    }
}

/// How an [`NetError::Offline`] message begins when no connection was made at all.
pub(crate) const NOT_CONNECTED: &str = "could not connect: ";

impl From<serde_json::Error> for NetError {
    fn from(e: serde_json::Error) -> Self {
        NetError::Decode(e.to_string())
    }
}

impl From<std::io::Error> for NetError {
    fn from(e: std::io::Error) -> Self {
        NetError::Io(e.to_string())
    }
}
