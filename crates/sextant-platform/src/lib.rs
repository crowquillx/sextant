//! Linux/Wayland platform layer for Sextant.
//!
//! Everything an overlay companion needs from the desktop besides drawing:
//!
//! * [`input`] — synthetic key presses to the focused window
//!   ([`KeySender`], virtual-keyboard and uinput backends).
//! * [`clipboard`] — clipboard access without keyboard focus, with
//!   event-driven change waiting ([`Clipboard`]).
//! * [`windows`] — focused-window tracking ([`FocusWatcher`]) and
//!   [`is_game_window`].
//! * [`umbriel`] — typed IPC client and config-snippet generator for the
//!   Umbriel compositor.
//! * [`hotkeys`] — evdev-based fallback global hotkeys ([`HotkeyListener`]).
//! * [`mod@env`] — compositor / protocol / portal detection for `sextant doctor`.
//!
//! The public API is blocking and thread based; no async runtime is needed.
//! Missing protocols, sockets and devices surface as [`Error`] values with
//! remediation hints, never as panics.

#![warn(missing_docs)]

pub mod clipboard;
pub mod env;
mod error;
pub mod hotkeys;
pub mod input;
mod keys;
pub mod layout;
pub mod umbriel;
pub mod windows;
mod wl;

pub use clipboard::{Clipboard, ClipboardContent, ClipboardMark};
pub use env::{Capabilities, Compositor};
pub use error::{Error, Result};
pub use hotkeys::{Binding, HotkeyEvent, HotkeyListener, WheelDirection};
pub use input::{InputBackend, InputSelection, KeySender, Timing};
pub use keys::{Chord, Key, Modifiers, NamedKey};
pub use layout::Layout;
pub use umbriel::UmbrielClient;
pub use windows::{FocusBackend, FocusEvent, FocusWatcher, Game, Rect, WindowInfo, is_game_window};
