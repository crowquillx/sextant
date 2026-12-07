//! Placeholder for a libei (RemoteDesktop portal) backend.

use crate::error::{Error, Result};
use crate::input::{InputBackend, KeySender, Timing};
use crate::keys::{Chord, Modifiers};

/// Input through libei and `org.freedesktop.portal.RemoteDesktop`.
///
/// This is the only unprivileged injection path on GNOME and KDE, but it is
/// not implemented yet: [`LibeiSender::connect`] always returns
/// [`Error::Unsupported`]. On those desktops use the uinput backend.
#[derive(Debug)]
pub struct LibeiSender {
    _private: (),
}

impl LibeiSender {
    /// Always fails with [`Error::Unsupported`].
    pub fn connect() -> Result<LibeiSender> {
        Err(Error::unsupported(
            "libei input backend",
            "not implemented yet; grant access to /dev/uinput instead (see `sextant doctor`)",
        ))
    }
}

impl KeySender for LibeiSender {
    fn backend(&self) -> InputBackend {
        InputBackend::Libei
    }
    fn timing(&self) -> Timing {
        Timing::default()
    }
    fn set_timing(&mut self, _timing: Timing) {}
    fn press(&mut self, _chord: &Chord) -> Result<()> {
        Self::connect().map(|_| ())
    }
    fn release(&mut self, _chord: &Chord) -> Result<()> {
        Self::connect().map(|_| ())
    }
    fn type_text(&mut self, _text: &str) -> Result<()> {
        Self::connect().map(|_| ())
    }
    fn release_modifiers(&mut self, _mods: Modifiers) -> Result<()> {
        Self::connect().map(|_| ())
    }
    fn can_release_foreign_modifiers(&self) -> bool {
        false
    }
}
