//! Platform layer for Sextant, on Linux (Wayland, with XWayland and evdev
//! fallbacks) and on Windows (Win32).
//!
//! Everything an overlay companion needs from the desktop besides drawing:
//!
//! * [`input`] — synthetic key presses to the focused window
//!   ([`KeySender`]; virtual-keyboard, uinput and libei backends on Linux,
//!   `SendInput` on Windows).
//! * [`clipboard`] — clipboard access without keyboard focus, with
//!   event-driven change waiting ([`Clipboard`]).
//! * [`windows`] — focused-window tracking ([`FocusWatcher`],
//!   [`FocusTracker`]) and [`is_game_window`]. ("windows" means desktop
//!   windows here, not the operating system.)
//! * [`umbriel`] — typed IPC client and config-snippet generator for the
//!   Umbriel compositor (the client only connects on Linux).
//! * [`hotkeys`] — global hotkeys ([`HotkeyListener`]): evdev on Linux,
//!   low-level keyboard and mouse hooks on Windows.
//! * [`mod@env`] — what the session offers, for `sextant doctor`.
//!
//! The public API is blocking and thread based; no async runtime is needed.
//! Missing protocols, sockets and devices surface as [`Error`] values with
//! remediation hints, never as panics, and every backend reports an
//! observable [`BackendState`].
//!
//! The same names exist on both systems so that the application compiles
//! unchanged; `docs/WINDOWS.md` lists the few items that exist on one
//! system only.

#![warn(missing_docs)]

#[cfg(not(any(target_os = "linux", windows)))]
compile_error!("sextant-platform supports Linux and Windows only");

#[cfg(target_os = "linux")]
pub mod clicks;
#[cfg(windows)]
#[path = "clicks_win32.rs"]
pub mod clicks;
pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod env;
#[cfg(windows)]
#[path = "env_win32.rs"]
pub mod env;
mod env_common;
// The Windows report's verdicts are plain logic, tested on every system.
#[cfg(any(windows, test))]
mod env_win32_eval;
mod error;
#[cfg(target_os = "linux")]
pub mod hotkeys;
#[cfg(windows)]
#[path = "hotkeys_win32.rs"]
pub mod hotkeys;
mod hotkeys_common;
pub mod input;
pub mod keybinds;
mod keys;
#[cfg(target_os = "linux")]
pub mod layout;
#[cfg(windows)]
#[path = "layout_win32.rs"]
pub mod layout;
pub mod status;
pub mod umbriel;
// The Windows key tables are used by the Windows backends; on Linux only
// their tests and a few lookups are.
#[cfg_attr(not(windows), allow(dead_code))]
mod vk;
mod wake;
pub mod windows;
#[cfg(target_os = "linux")]
mod wl;
#[cfg(target_os = "linux")]
pub mod x11;
#[cfg(windows)]
mod win32;

pub use clipboard::{Clipboard, ClipboardContent, ClipboardData, ClipboardMark, ClipboardProtocol, ReadMark};
pub use env::{Capabilities, Compositor};
pub use error::{Error, Result};
pub use hotkeys::{
    Binding, HotkeyEvent, HotkeyListener, HotkeyOptions, InputAccess, SwallowSwitch, WheelDirection,
    input_access,
};
pub use input::{InputBackend, InputSelection, KeySender, LibeiOptions, ResilientSender, Timing};
#[cfg(target_os = "linux")]
pub use input::LibeiSender;
#[cfg(windows)]
pub use input::SendInputSender;
pub use keybinds::{PortalHealth, ShortcutWatchdog};
pub use keys::{Chord, Key, Modifiers, MouseButton, NamedKey};
pub use layout::Layout;
pub use status::{BackendState, BackendStatus, Backoff};
pub use umbriel::UmbrielClient;
pub use windows::{
    FocusBackend, FocusEvent, FocusStatus, FocusTracker, FocusWatcher, Game, GameMatcher, Rect,
    TrackerEvent, WindowInfo, WindowRule, is_game_window,
};
