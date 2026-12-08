//! Shared X11 plumbing (pure-Rust `x11rb`), used through XWayland for focus
//! tracking, the clipboard fallback and reading the modifier state.
//!
//! Path of Exile runs as an X11 client under Proton, so the compositor's
//! XWayland server knows the game's window, its geometry and its clipboard
//! selection regardless of which Wayland protocols the compositor offers.

use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::errors::{ConnectError, ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::xproto::{Atom, ConnectionExt as _, Window};
use x11rb::rust_connection::RustConnection;

use crate::error::{Error, Result};
use crate::keys::Modifiers;
use crate::wl;

/// What to tell a user whose session has no reachable X11 display.
pub const XWAYLAND_HINT: &str = "no X11 display is reachable: DISPLAY must be set and XWayland enabled in the compositor \
     (it is by default on GNOME, KDE Plasma and COSMIC; under Flatpak the app needs `--socket=x11`)";

/// A failure of the X11 connection itself (as opposed to one request).
pub(crate) fn connection_lost(err: impl std::fmt::Display) -> Error {
    Error::Disconnected(format!("X11 connection: {err}"))
}

impl From<ConnectionError> for Error {
    fn from(err: ConnectionError) -> Self {
        connection_lost(err)
    }
}

impl From<ReplyError> for Error {
    fn from(err: ReplyError) -> Self {
        match err {
            ReplyError::ConnectionError(err) => connection_lost(err),
            ReplyError::X11Error(err) => Error::Ipc(format!("X11 request failed: {err:?}")),
        }
    }
}

impl From<ReplyOrIdError> for Error {
    fn from(err: ReplyOrIdError) -> Self {
        match err {
            ReplyOrIdError::ConnectionError(err) => connection_lost(err),
            ReplyOrIdError::X11Error(err) => Error::Ipc(format!("X11 request failed: {err:?}")),
            ReplyOrIdError::IdsExhausted => Error::Ipc("X11 resource ids exhausted".into()),
        }
    }
}

impl From<ConnectError> for Error {
    fn from(err: ConnectError) -> Self {
        Error::unsupported("X11 display", format!("{err}; {XWAYLAND_HINT}"))
    }
}

/// An open X11 connection and its root window.
pub(crate) struct X {
    pub(crate) conn: RustConnection,
    pub(crate) root: Window,
}

/// Connects to the display named by `DISPLAY`.
pub(crate) fn connect() -> Result<X> {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return Err(Error::unsupported(
            "X11 display",
            format!("DISPLAY is not set; {XWAYLAND_HINT}"),
        ));
    }
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn
        .setup()
        .roots
        .get(screen)
        .ok_or_else(|| Error::Ipc("the X11 server reported no screen".into()))?
        .root;
    Ok(X { conn, root })
}

/// Whether an X11 display can be connected to right now.
pub fn display_available() -> Result<()> {
    connect().map(|_| ())
}

impl X {
    /// Interns an atom.
    pub(crate) fn atom(&self, name: &str) -> Result<Atom> {
        Ok(self.conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
    }

    /// Flushes, then waits until the X socket or one of `extra` is readable.
    /// Returns (x readable, flags for `extra`).
    ///
    /// Callers must drain `poll_for_event` until it returns `None` *before*
    /// calling this: replies read while events were queued leave the socket
    /// quiet although events are waiting.
    pub(crate) fn wait(
        &self,
        extra: &[BorrowedFd<'_>],
        timeout: Option<Duration>,
    ) -> Result<(bool, Vec<bool>)> {
        self.conn.flush()?;
        let mut fds = Vec::with_capacity(extra.len() + 1);
        fds.push(self.conn.stream().as_fd());
        fds.extend_from_slice(extra);
        let ready = wl::poll_readable(&fds, timeout)?;
        Ok((ready[0], ready[1..].to_vec()))
    }
}

/// X11 core modifier bits (`KeyButMask`).
const SHIFT_MASK: u16 = 1;
const CONTROL_MASK: u16 = 4;
const MOD1_MASK: u16 = 8;
const MOD4_MASK: u16 = 64;

/// Translates an X11 key/button mask into crate modifiers.
pub(crate) fn modifiers_from_mask(mask: u16) -> Modifiers {
    let mut mods = Modifiers::NONE;
    for (bit, modifier) in [
        (CONTROL_MASK, Modifiers::CTRL),
        (MOD1_MASK, Modifiers::ALT),
        (SHIFT_MASK, Modifiers::SHIFT),
        (MOD4_MASK, Modifiers::SUPER),
    ] {
        if mask & bit != 0 {
            mods |= modifier;
        }
    }
    mods
}

/// Reads which modifiers the X server currently considers held.
///
/// Under XWayland the server learns the modifier state from the compositor
/// only while an X11 window has keyboard focus. That is precisely the moment
/// Sextant needs it (the game is focused when keys are about to be sent), but
/// it means the answer is stale while a native Wayland window is focused.
pub(crate) struct ModifierQuery {
    x: X,
}

impl ModifierQuery {
    pub(crate) fn connect() -> Result<ModifierQuery> {
        Ok(ModifierQuery { x: connect()? })
    }

    pub(crate) fn held(&self) -> Result<Modifiers> {
        let reply = self.x.conn.query_pointer(self.x.root)?.reply()?;
        Ok(modifiers_from_mask(u16::from(reply.mask)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_translate() {
        assert_eq!(modifiers_from_mask(0), Modifiers::NONE);
        assert_eq!(modifiers_from_mask(0x4), Modifiers::CTRL);
        assert_eq!(modifiers_from_mask(0xc), Modifiers::CTRL | Modifiers::ALT);
        assert_eq!(
            modifiers_from_mask(0x41),
            Modifiers::SHIFT | Modifiers::SUPER
        );
        // Lock, NumLock and pointer buttons are not modifiers we track.
        assert_eq!(modifiers_from_mask(0x2 | 0x10 | 0x100), Modifiers::NONE);
    }

    #[test]
    fn missing_display_is_a_typed_error() {
        if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            eprintln!("skipping: DISPLAY is set here");
            return;
        }
        match display_available() {
            Err(Error::Unsupported { hint, .. }) => assert!(hint.contains("XWayland")),
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }
}
