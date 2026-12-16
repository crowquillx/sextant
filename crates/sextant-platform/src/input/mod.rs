//! Synthetic keyboard input to whatever window has keyboard focus.
//!
//! Linux: the Wayland virtual keyboard, `/dev/uinput`, or libei through the
//! RemoteDesktop portal. Windows: `SendInput` with scan codes
//! (`SendInputSender`, Windows only).
//!
//! ```no_run
//! use sextant_platform::input::{self, KeySender};
//! use sextant_platform::{Chord, Modifiers};
//!
//! let mut selection = input::connect()?;
//! println!("input backend: {:?} ({})", selection.backend, selection.reason);
//! // The user is still holding Alt from the Alt+D hotkey: drop it first.
//! selection.sender.tap_clean(&"ctrl+c".parse::<Chord>()?, Modifiers::ALT)?;
//! selection.sender.type_text("/hideout\n")?;
//! # Ok::<(), sextant_platform::Error>(())
//! ```

#[cfg(target_os = "linux")]
mod libei;
#[cfg(target_os = "linux")]
mod portal;
mod probe;
mod resilient;
#[cfg(target_os = "linux")]
mod seat;
#[cfg(windows)]
mod send_input;
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(target_os = "linux")]
mod virtual_keyboard;

use std::time::Duration;

#[cfg(target_os = "linux")]
pub use libei::{LibeiOptions, LibeiSender};
#[cfg(windows)]
pub use probe::AsyncKeyStateProbe;
#[cfg(target_os = "linux")]
pub use probe::{EvdevProbe, X11Probe};
pub use probe::{DEFAULT_RELEASE_TIMEOUT, ModifierProbe, modifier_probe};
pub use resilient::ResilientSender;
#[cfg(target_os = "linux")]
pub use seat::seat_keymap;
#[cfg(windows)]
pub use send_input::SendInputSender;
#[cfg(target_os = "linux")]
pub use uinput::{UINPUT_HINT, UinputSender};
#[cfg(target_os = "linux")]
pub use virtual_keyboard::VirtualKeyboard;

use crate::error::{Error, Result};
use crate::keys::{Chord, Modifiers};
#[cfg(target_os = "linux")]
use crate::layout::Layout;
use crate::status::BackendState;

/// Delays inserted between synthetic events. Games poll input per frame and
/// can miss a press and release that arrive in the same instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// How long a tapped key stays down.
    pub hold: Duration,
    /// Pause after each release (and between modifier and key presses).
    pub gap: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            hold: Duration::from_millis(8),
            gap: Duration::from_millis(4),
        }
    }
}

impl Timing {
    /// No artificial delays (useful for tests and terminals).
    pub const INSTANT: Timing = Timing {
        hold: Duration::ZERO,
        gap: Duration::ZERO,
    };
}

/// The available input injection mechanisms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputBackend {
    /// `zwp_virtual_keyboard_v1` (wlroots family, Umbriel, Hyprland, niri, COSMIC).
    VirtualKeyboard,
    /// Kernel `/dev/uinput` device (any desktop, needs device permission).
    Uinput,
    /// libei through the RemoteDesktop portal (GNOME, KDE): no special
    /// permission, but the desktop asks the user to allow it.
    Libei,
    /// Windows `SendInput` with scan codes.
    SendInput,
}

impl InputBackend {
    /// A short name for status lines.
    pub fn name(self) -> &'static str {
        match self {
            InputBackend::VirtualKeyboard => "virtual keyboard",
            InputBackend::Uinput => "uinput",
            InputBackend::Libei => "libei (RemoteDesktop portal)",
            InputBackend::SendInput => "SendInput",
        }
    }
}

/// Where a sender's key layout knowledge came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapSource {
    /// The seat's own keymap, as sent by `wl_keyboard.keymap`; on Windows
    /// the keyboard layout active for the foreground window.
    Seat,
    /// A generated plain US keymap.
    GeneratedUs,
}

/// Sends synthetic key events to the focused window.
///
/// All methods block until the events are handed to the compositor/kernel.
pub trait KeySender: Send {
    /// Which mechanism this sender uses.
    fn backend(&self) -> InputBackend;

    /// Current delays.
    fn timing(&self) -> Timing;

    /// Replaces the delays used by [`tap`](Self::tap) and [`type_text`](Self::type_text).
    fn set_timing(&mut self, timing: Timing);

    /// Presses the chord's modifiers, then its key, and leaves them down.
    fn press(&mut self, chord: &Chord) -> Result<()>;

    /// Releases the chord's key, then its modifiers.
    fn release(&mut self, chord: &Chord) -> Result<()>;

    /// Types text as individual key taps. `\n` is Enter and `\t` is Tab.
    fn type_text(&mut self, text: &str) -> Result<()>;

    /// Makes the focused client believe `mods` were released, although the
    /// user may still be holding them on a physical keyboard.
    ///
    /// * Virtual keyboard: sends release events for the left and right keys
    ///   of each modifier and a modifier state without them. Wayland clients
    ///   only ever see one modifier state per seat, so this is effective
    ///   until the next physical key event, at which point the compositor
    ///   switches back to the physical keyboard's (still held) state.
    /// * uinput and libei: the kernel drops releases for keys that are not
    ///   down on that same device, and the compositor merges modifier state
    ///   across devices, so nothing can be released on the user's behalf.
    ///   These senders instead **wait** until the user has physically let go
    ///   (seen through a [`ModifierProbe`]), for at most the release timeout
    ///   ([`DEFAULT_RELEASE_TIMEOUT`], see
    ///   [`set_release_timeout`](Self::set_release_timeout)). When the
    ///   modifiers are still held then, the call fails with
    ///   [`Error::Timeout`] and nothing is sent; without a probe it fails
    ///   with [`Error::Unsupported`]. It never proceeds on a guess.
    ///
    /// Nothing re-presses the modifiers afterwards: if the user let go in the
    /// meantime a synthetic re-press would leave the key stuck.
    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()>;

    /// Whether [`release_modifiers`](Self::release_modifiers) can release
    /// modifiers the user still holds (true) or has to wait for the user to
    /// let go (false).
    fn can_release_foreign_modifiers(&self) -> bool;

    /// How well this sender works right now, for a settings page: for
    /// example degraded when it cannot see physically held modifiers or had
    /// to assume a US layout.
    fn state(&self) -> BackendState {
        BackendState::Working
    }

    /// Replaces the source of physical modifier state used by senders that
    /// wait for modifiers to be released (uinput, libei). They pick one
    /// themselves on connect ([`modifier_probe`]); this is for callers that
    /// already run a [`HotkeyListener`](crate::hotkeys::HotkeyListener) or
    /// know better. Ignored by senders that do not need it.
    fn set_modifier_probe(&mut self, probe: Option<Box<dyn ModifierProbe>>) {
        let _ = probe;
    }

    /// How long [`release_modifiers`](Self::release_modifiers) waits for the
    /// user to let go. Ignored by senders that release modifiers themselves.
    fn set_release_timeout(&mut self, timeout: Duration) {
        let _ = timeout;
    }

    /// Presses and releases a chord. When either fails half-way, what may still be down is let
    /// go of: a Ctrl left behind would turn the player's clicks into Ctrl+clicks.
    fn tap(&mut self, chord: &Chord) -> Result<()> {
        let timing = self.timing();
        let mut sent = self.press(chord);
        if sent.is_ok() {
            std::thread::sleep(timing.hold);
            sent = self.release(chord);
        }
        if sent.is_err() {
            let _ = self.release(chord);
            return sent;
        }
        std::thread::sleep(timing.gap);
        Ok(())
    }

    /// Taps a chord while the user may still be holding `held` (typically the
    /// modifiers of the hotkey that triggered us): those that are not part of
    /// `chord` are released first, so `alt` held + `ctrl+c` arrives as plain
    /// `ctrl+c` rather than `ctrl+alt+c`. See
    /// [`release_modifiers`](Self::release_modifiers) for the limits.
    fn tap_clean(&mut self, chord: &Chord, held: Modifiers) -> Result<()> {
        let stray = held.without(chord.mods);
        if !stray.is_empty() {
            self.release_modifiers(stray)?;
            std::thread::sleep(self.timing().gap);
        }
        self.tap(chord)
    }
}

/// The result of backend auto-selection.
pub struct InputSelection {
    /// The connected sender.
    pub sender: Box<dyn KeySender>,
    /// Which backend was chosen.
    pub backend: InputBackend,
    /// Human-readable explanation of the choice (including why others were skipped).
    pub reason: String,
}

impl std::fmt::Debug for InputSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InputSelection")
            .field("backend", &self.backend)
            .field("reason", &self.reason)
            .finish()
    }
}

/// Connects to the best available backend: the Wayland virtual keyboard
/// protocol first, then `/dev/uinput`.
///
/// libei is not tried here because connecting to it makes the desktop show
/// a permission dialog and blocks until the user answers; use
/// [`connect_with_libei`] where that is wanted (GNOME and KDE without
/// uinput permission).
#[cfg(target_os = "linux")]
pub fn connect() -> Result<InputSelection> {
    connect_inner(None)
}

/// Like [`connect`], and when neither the virtual keyboard protocol nor
/// uinput is usable, asks for keyboard access through the RemoteDesktop
/// portal. That shows a permission dialog (unless `options.restore_token`
/// is still valid) and blocks for up to `options.dialog_timeout`, so call it
/// off the UI thread.
///
/// Set [`LibeiOptions::token_file`] so that the permission is remembered and
/// the dialog appears only once.
#[cfg(target_os = "linux")]
pub fn connect_with_libei(options: &LibeiOptions) -> Result<InputSelection> {
    connect_inner(Some(options))
}

#[cfg(target_os = "linux")]
fn connect_inner(libei: Option<&LibeiOptions>) -> Result<InputSelection> {
    let vk_err = match VirtualKeyboard::connect() {
        Ok(vk) => {
            let reason = format!(
                "compositor advertises zwp_virtual_keyboard_manager_v1; keymap: {:?}",
                vk.keymap_source()
            );
            return Ok(InputSelection {
                sender: Box::new(vk),
                backend: InputBackend::VirtualKeyboard,
                reason,
            });
        }
        Err(err) => err,
    };
    match UinputSender::connect() {
        Ok(sender) => {
            let reason =
                format!("virtual keyboard protocol unavailable ({vk_err}); using /dev/uinput");
            Ok(InputSelection {
                sender: Box::new(sender),
                backend: InputBackend::Uinput,
                reason,
            })
        }
        Err(uinput_err) => {
            let Some(options) = libei else {
                return Err(Error::unsupported(
                    "synthetic keyboard input",
                    format!(
                        "virtual keyboard: {vk_err}; uinput: {uinput_err}; libei: not tried \
                         (it needs the user's consent through a portal dialog)"
                    ),
                ));
            };
            match LibeiSender::connect_with(options) {
                Ok(sender) => Ok(InputSelection {
                    sender: Box::new(sender),
                    backend: InputBackend::Libei,
                    reason: format!(
                        "virtual keyboard protocol unavailable ({vk_err}); uinput unavailable \
                         ({uinput_err}); using libei through the RemoteDesktop portal"
                    ),
                }),
                Err(libei_err) => Err(Error::unsupported(
                    "synthetic keyboard input",
                    format!("virtual keyboard: {vk_err}; uinput: {uinput_err}; libei: {libei_err}"),
                )),
            }
        }
    }
}

/// Connects to one specific backend.
#[cfg(target_os = "linux")]
pub fn connect_with(backend: InputBackend) -> Result<Box<dyn KeySender>> {
    Ok(match backend {
        InputBackend::VirtualKeyboard => Box::new(VirtualKeyboard::connect()?),
        InputBackend::Uinput => Box::new(UinputSender::connect()?),
        InputBackend::Libei => Box::new(LibeiSender::connect()?),
        InputBackend::SendInput => {
            return Err(Error::unsupported("SendInput", "it exists on Windows only"));
        }
    })
}

/// Connects to the Windows sender. `SendInput` needs no setup and no
/// permission, so this only fails when the input desktop is unreachable.
#[cfg(windows)]
pub fn connect() -> Result<InputSelection> {
    let sender = SendInputSender::connect()?;
    Ok(InputSelection {
        reason: format!(
            "Windows SendInput with scan codes; physical modifier state from {}",
            sender.modifier_probe_name().unwrap_or("nowhere")
        ),
        sender: Box::new(sender),
        backend: InputBackend::SendInput,
    })
}

/// Options of the Linux libei backend. On Windows nothing asks for consent
/// before sending keys, so these options are accepted and ignored; the type
/// exists so that the same application code compiles on both systems.
#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibeiOptions {
    /// Ignored on Windows.
    pub restore_token: Option<String>,
    /// Ignored on Windows.
    pub token_file: Option<std::path::PathBuf>,
    /// Ignored on Windows.
    pub dialog_timeout: Duration,
    /// Ignored on Windows.
    pub name: String,
}

#[cfg(windows)]
impl Default for LibeiOptions {
    fn default() -> Self {
        LibeiOptions {
            restore_token: None,
            token_file: None,
            dialog_timeout: Duration::from_secs(120),
            name: "Sextant".into(),
        }
    }
}

/// Same as [`connect`] on Windows: there is no libei, and `SendInput`
/// needs no consent dialog.
#[cfg(windows)]
pub fn connect_with_libei(options: &LibeiOptions) -> Result<InputSelection> {
    let _ = options;
    connect()
}

/// Connects to one specific backend; on Windows only
/// [`InputBackend::SendInput`] exists.
#[cfg(windows)]
pub fn connect_with(backend: InputBackend) -> Result<Box<dyn KeySender>> {
    match backend {
        InputBackend::SendInput => Ok(Box::new(SendInputSender::connect()?)),
        other => Err(Error::unsupported(
            other.name(),
            "this input backend exists on Linux only; Windows uses SendInput",
        )),
    }
}

/// A layout to translate chords with, and where it came from.
#[cfg(target_os = "linux")]
pub(crate) struct ChosenLayout {
    pub(crate) layout: Layout,
    pub(crate) source: KeymapSource,
    /// Whether the seat already had a keyboard before we added ours.
    pub(crate) seat_has_keyboard: bool,
}

/// The seat's layout when a Wayland compositor shares a usable one, else plain US.
#[cfg(target_os = "linux")]
pub(crate) fn best_layout() -> Result<ChosenLayout> {
    let seat = seat_keymap().ok().flatten();
    let seat_has_keyboard = seat.is_some();
    if let Some(text) = seat
        && let Ok(layout) = Layout::from_keymap_string(&text)
        && layout.is_complete()
    {
        return Ok(ChosenLayout {
            layout,
            source: KeymapSource::Seat,
            seat_has_keyboard,
        });
    }
    Ok(ChosenLayout {
        layout: Layout::us()?,
        source: KeymapSource::GeneratedUs,
        seat_has_keyboard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyboard that fails one event, as `SendInput` does while a UAC prompt is up.
    #[derive(Default)]
    struct Flaky {
        held: Modifiers,
        key_down: bool,
        events: u32,
        fails: u32,
    }

    impl Flaky {
        fn event(&mut self) -> Result<()> {
            self.events += 1;
            if self.events == self.fails { Err(Error::Wayland("the desktop is not available".into())) } else { Ok(()) }
        }
    }

    impl KeySender for Flaky {
        fn backend(&self) -> InputBackend {
            InputBackend::SendInput
        }
        fn timing(&self) -> Timing {
            Timing::INSTANT
        }
        fn set_timing(&mut self, _: Timing) {}
        fn press(&mut self, chord: &Chord) -> Result<()> {
            for modifier in chord.mods.iter() {
                self.event()?;
                self.held |= modifier;
            }
            self.event()?;
            self.key_down = true;
            Ok(())
        }
        fn release(&mut self, _: &Chord) -> Result<()> {
            self.event()?;
            self.key_down = false;
            for modifier in self.held.iter() {
                self.event()?;
                self.held = self.held.without(modifier);
            }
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
    }

    #[test]
    fn a_tap_that_fails_half_way_leaves_nothing_held() {
        let chord: Chord = "ctrl+alt+c".parse().unwrap();
        // Two modifiers and a key, down and up: six events, any of which can fail.
        for fails in 1..=6 {
            let mut keyboard = Flaky { fails, ..Flaky::default() };
            assert!(keyboard.tap(&chord).is_err(), "event {fails}");
            assert!(keyboard.held.is_empty() && !keyboard.key_down, "event {fails}: {:?} still held", keyboard.held);
        }
        let mut keyboard = Flaky::default();
        keyboard.tap(&chord).unwrap();
        assert!(keyboard.held.is_empty() && !keyboard.key_down && keyboard.events == 6);
    }
}
