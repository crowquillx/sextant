//! Crate-wide error type.

use std::io;

/// Result alias used across the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Everything that can go wrong in the platform layer.
///
/// Missing protocols, sockets or devices are reported as [`Error::Unsupported`]
/// or [`Error::PermissionDenied`] with a remediation hint; nothing panics.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The compositor/system lacks the protocol, socket or device needed.
    #[error("{what} is not available: {hint}")]
    Unsupported {
        /// What is missing (protocol or facility name).
        what: String,
        /// How the user can fix it, or why it cannot work here.
        hint: String,
    },
    /// The facility exists but this user may not use it.
    #[error("permission denied for {what}: {hint}")]
    PermissionDenied {
        /// What was denied.
        what: String,
        /// The udev rule / group to add.
        hint: String,
    },
    /// Underlying I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// Wayland connection or protocol failure (Linux only in practice; the
    /// variant exists everywhere so that matches compile on every system).
    #[error("Wayland error: {0}")]
    Wayland(String),
    /// An IPC peer (Umbriel, Hyprland, niri, sway) or a Win32 call answered
    /// with an error or nonsense.
    #[error("IPC error: {0}")]
    Ipc(String),
    /// A chord, key name or config value could not be parsed.
    #[error("parse error: {0}")]
    Parse(String),
    /// A key or character has no mapping in the active keyboard layout.
    #[error("no key produces “{0}” in the active keyboard layout")]
    Unmappable(String),
    /// An operation did not finish in time.
    #[error("timed out: {0}")]
    Timeout(String),
    /// The background worker serving this handle has stopped.
    #[error("worker stopped: {0}")]
    Disconnected(String),
}

impl Error {
    pub(crate) fn unsupported(what: impl Into<String>, hint: impl Into<String>) -> Self {
        Error::Unsupported {
            what: what.into(),
            hint: hint.into(),
        }
    }

    pub(crate) fn denied(what: impl Into<String>, hint: impl Into<String>) -> Self {
        Error::PermissionDenied {
            what: what.into(),
            hint: hint.into(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn wl(err: impl std::fmt::Display) -> Self {
        Error::Wayland(err.to_string())
    }
}

#[cfg(target_os = "linux")]
impl From<rustix::io::Errno> for Error {
    fn from(err: rustix::io::Errno) -> Self {
        Error::Io(err.into())
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error::Ipc(format!("invalid JSON: {err}"))
    }
}
