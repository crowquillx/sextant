//! Synthetic keyboard input to whatever window has keyboard focus.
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

mod libei;
mod seat;
mod uinput;
mod virtual_keyboard;

use std::time::Duration;

pub use libei::LibeiSender;
pub use seat::seat_keymap;
pub use uinput::{UINPUT_HINT, UinputSender};
pub use virtual_keyboard::VirtualKeyboard;

use crate::error::{Error, Result};
use crate::keys::{Chord, Modifiers};
use crate::layout::Layout;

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
    /// libei through the RemoteDesktop portal (GNOME/KDE). Not implemented.
    Libei,
}

/// Where a sender's key layout knowledge came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapSource {
    /// The seat's own keymap, as sent by `wl_keyboard.keymap`.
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
    /// * uinput: a no-op. The kernel drops releases for keys that are not
    ///   down on that same device, and the compositor merges modifier state
    ///   across devices. Wait for the user to let go instead (see
    ///   [`HotkeyListener::wait_released`](crate::hotkeys::HotkeyListener::wait_released))
    ///   or trigger on hotkey release.
    ///
    /// Nothing re-presses the modifiers afterwards: if the user let go in the
    /// meantime a synthetic re-press would leave the key stuck.
    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()>;

    /// Whether [`release_modifiers`](Self::release_modifiers) has any effect.
    fn can_release_foreign_modifiers(&self) -> bool;

    /// Presses and releases a chord.
    fn tap(&mut self, chord: &Chord) -> Result<()> {
        let timing = self.timing();
        self.press(chord)?;
        std::thread::sleep(timing.hold);
        self.release(chord)?;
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
pub fn connect() -> Result<InputSelection> {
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
        Err(uinput_err) => Err(Error::unsupported(
            "synthetic keyboard input",
            format!("virtual keyboard: {vk_err}; uinput: {uinput_err}; libei: not implemented"),
        )),
    }
}

/// Connects to one specific backend.
pub fn connect_with(backend: InputBackend) -> Result<Box<dyn KeySender>> {
    Ok(match backend {
        InputBackend::VirtualKeyboard => Box::new(VirtualKeyboard::connect()?),
        InputBackend::Uinput => Box::new(UinputSender::connect()?),
        InputBackend::Libei => Box::new(LibeiSender::connect()?),
    })
}

/// A layout to translate chords with, and where it came from.
pub(crate) struct ChosenLayout {
    pub(crate) layout: Layout,
    pub(crate) source: KeymapSource,
    /// Whether the seat already had a keyboard before we added ours.
    pub(crate) seat_has_keyboard: bool,
}

/// The seat's layout when a Wayland compositor shares a usable one, else plain US.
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
