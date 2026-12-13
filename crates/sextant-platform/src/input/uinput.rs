//! `/dev/uinput` backend: a kernel-level virtual keyboard.

use std::io;
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, InputEvent, KeyCode};

use crate::error::{Error, Result};
use crate::input::probe::{self, DEFAULT_RELEASE_TIMEOUT, ModifierProbe};
use crate::input::{InputBackend, KeySender, KeymapSource, Timing, best_layout};
use crate::status::BackendState;
use crate::keys::{Chord, Modifiers};
use crate::layout::{KeyPosition, Layout};

const EV_KEY: u16 = 1;
/// Compositors need a moment to notice a new input device before it may type.
const SETTLE: Duration = Duration::from_millis(500);

/// What to tell a user whose account may not open `/dev/uinput`.
pub const UINPUT_HINT: &str = "allow your user to open /dev/uinput: create /etc/udev/rules.d/70-sextant-uinput.rules \
     containing `KERNEL==\"uinput\", SUBSYSTEM==\"misc\", GROUP=\"input\", MODE=\"0660\", \
     OPTIONS+=\"static_node=uinput\"`, run `sudo usermod -aG input $USER`, then \
     `sudo udevadm control --reload && sudo udevadm trigger /dev/uinput` and log in again";

/// A virtual keyboard created through `/dev/uinput`.
///
/// Works on every desktop (including GNOME and KDE, where the Wayland virtual
/// keyboard protocol is missing) because the compositor sees an ordinary
/// keyboard. Consequences:
///
/// * Key codes are interpreted with the *user's active layout*. The sender
///   looks keys up in the seat keymap when a Wayland compositor shares it and
///   falls back to assuming US QWERTY.
/// * Only characters reachable with at most Shift can be typed.
/// * Modifiers physically held by the user cannot be released, so
///   [`KeySender::release_modifiers`] (and with it
///   [`KeySender::tap_clean`]) waits until the user has let go, watching
///   the physical state through a [`ModifierProbe`], and fails rather than
///   send a chord with a stray modifier. [`KeySender::state`] is degraded
///   when no probe could be had.
pub struct UinputSender {
    device: VirtualDevice,
    layout: Layout,
    source: KeymapSource,
    created: Instant,
    held: Modifiers,
    timing: Timing,
    probe: Option<Box<dyn ModifierProbe>>,
    /// Why there is no probe, when there is none.
    probe_error: Option<String>,
    release_timeout: Duration,
}

impl std::fmt::Debug for UinputSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UinputSender")
            .field("source", &self.source)
            .field("held", &self.held)
            .finish()
    }
}

fn map_open_error(err: io::Error) -> Error {
    match err.kind() {
        io::ErrorKind::PermissionDenied => Error::denied("/dev/uinput", UINPUT_HINT),
        io::ErrorKind::NotFound => Error::unsupported(
            "/dev/uinput",
            "the uinput kernel module is not loaded; run `sudo modprobe uinput` \
             (and add `uinput` to /etc/modules-load.d/ to keep it)",
        ),
        _ => Error::Io(err),
    }
}

impl UinputSender {
    /// Creates the virtual device, using the seat's layout when available.
    pub fn connect() -> Result<UinputSender> {
        // Open the device first so that a permission problem is reported
        // even when no layout can be determined.
        let builder = VirtualDevice::builder().map_err(map_open_error)?;
        let chosen = best_layout()?;
        let (layout, source) = (chosen.layout, chosen.source);
        let mut keys = AttributeSet::<KeyCode>::new();
        for code in 1..=248u16 {
            keys.insert(KeyCode::new(code));
        }
        let device = builder
            .name("Sextant virtual keyboard")
            .with_keys(&keys)
            .and_then(|b| b.build())
            .map_err(map_open_error)?;
        let (probe, probe_error) = match probe::modifier_probe() {
            Ok(probe) => (Some(probe), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Ok(UinputSender {
            device,
            layout,
            source,
            created: Instant::now(),
            held: Modifiers::NONE,
            timing: Timing::default(),
            probe,
            probe_error,
            release_timeout: DEFAULT_RELEASE_TIMEOUT,
        })
    }

    /// Which source of physical modifier state is in use (`evdev`,
    /// `XWayland`), if any.
    pub fn modifier_probe_name(&self) -> Option<&'static str> {
        self.probe.as_ref().map(|probe| probe.name())
    }

    /// Where the layout used for key lookup came from.
    pub fn keymap_source(&self) -> KeymapSource {
        self.source
    }

    fn emit(&mut self, evdev_code: u32, value: i32) -> Result<()> {
        if let Some(wait) = SETTLE.checked_sub(self.created.elapsed()) {
            std::thread::sleep(wait);
        }
        let code = u16::try_from(evdev_code)
            .map_err(|_| Error::Unmappable(format!("key code {evdev_code}")))?;
        // `emit` appends the SYN_REPORT itself.
        self.device
            .emit(&[InputEvent::new(EV_KEY, code, value)])
            .map_err(Error::Io)
    }

    /// Resolves a key position, insisting that its level needs at most Shift.
    fn checked(&self, pos: Option<KeyPosition>, what: &str) -> Result<(KeyPosition, bool)> {
        let pos = pos.ok_or_else(|| Error::Unmappable(what.to_string()))?;
        let shift = self.layout.masks().shift;
        if pos.group != 0 || pos.level_mods & !shift != 0 {
            return Err(Error::Unmappable(format!(
                "{what} (needs a layout switch or AltGr)"
            )));
        }
        Ok((pos, pos.level_mods != 0))
    }

    fn set_modifier(&mut self, modifier: Modifiers, down: bool) -> Result<()> {
        if self.held.contains(modifier) == down {
            return Ok(());
        }
        // The key the layout gives the modifier: with Ctrl and Caps Lock swapped, Ctrl is
        // where Caps Lock is printed, and the US position would toggle Caps Lock.
        let code = self.layout.modifier_evdev(modifier);
        self.emit(code, i32::from(down))?;
        self.held = if down {
            self.held | modifier
        } else {
            self.held.without(modifier)
        };
        std::thread::sleep(self.timing.gap);
        Ok(())
    }
}

impl KeySender for UinputSender {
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
        let (pos, shift) = self.checked(
            self.layout.find_key_or_us_position(chord.key),
            &format!("`{chord}`"),
        )?;
        let mods = if shift {
            chord.mods | Modifiers::SHIFT
        } else {
            chord.mods
        };
        for modifier in mods.iter() {
            self.set_modifier(modifier, true)?;
        }
        self.emit(pos.evdev(), 1)
    }

    fn release(&mut self, chord: &Chord) -> Result<()> {
        let (pos, _) = self.checked(
            self.layout.find_key_or_us_position(chord.key),
            &format!("`{chord}`"),
        )?;
        self.emit(pos.evdev(), 0)?;
        // Shift may have been added implicitly by `press`, so drop everything we hold.
        for modifier in self.held.iter() {
            self.set_modifier(modifier, false)?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        // Validate first so that nothing is typed when part of the text is impossible.
        let mut plan = Vec::new();
        // A Windows line end is one Enter, as SendInput types it.
        for c in text.chars().filter(|c| *c != '\r') {
            plan.push(self.checked(self.layout.find_char(c), &format!("{c:?}"))?);
        }
        for (pos, shift) in plan {
            self.set_modifier(Modifiers::SHIFT, shift)?;
            self.emit(pos.evdev(), 1)?;
            std::thread::sleep(self.timing.hold);
            self.emit(pos.evdev(), 0)?;
            std::thread::sleep(self.timing.gap);
        }
        self.set_modifier(Modifiers::SHIFT, false)
    }

    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()> {
        // Our own presses can be released...
        for modifier in mods.iter() {
            self.set_modifier(modifier, false)?;
        }
        // ...the user's cannot (see the trait documentation): wait for them.
        probe::wait_released(self.probe.as_mut(), mods, self.release_timeout)
    }

    fn can_release_foreign_modifiers(&self) -> bool {
        false
    }

    fn state(&self) -> BackendState {
        uinput_state(self.probe_error.as_deref(), self.source)
    }

    fn set_modifier_probe(&mut self, probe: Option<Box<dyn ModifierProbe>>) {
        self.probe_error = probe
            .is_none()
            .then(|| "the modifier probe was removed".to_string());
        self.probe = probe;
    }

    fn set_release_timeout(&mut self, timeout: Duration) {
        self.release_timeout = timeout;
    }
}

/// The state of a connected kernel or libei keyboard, which depends on what
/// it knows about the physical keyboard.
pub(crate) fn uinput_state(probe_error: Option<&str>, source: KeymapSource) -> BackendState {
    if let Some(why) = probe_error {
        return BackendState::degraded_with(
            format!(
                "cannot see which modifier keys are physically held ({why}), so actions on hotkeys \
                 with modifiers (Alt+D) are refused instead of reaching the game with the modifier still down"
            ),
            crate::hotkeys::input_access()
                .remedy()
                .map(str::to_string)
                .unwrap_or_else(|| crate::hotkeys::INPUT_GROUP_HINT.to_string()),
        );
    }
    if source == KeymapSource::GeneratedUs {
        return BackendState::degraded(
            "the seat's keyboard layout is unknown; keys are sent by US QWERTY position",
        );
    }
    BackendState::Working
}

impl Drop for UinputSender {
    fn drop(&mut self) {
        for modifier in self.held.iter() {
            let _ = self.set_modifier(modifier, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_permission_is_a_typed_error_with_remediation() {
        // Only meaningful (and only side-effect free) where the device cannot be opened.
        if crate::env::uinput_access().is_ok() {
            eprintln!("skipping: /dev/uinput is writable here");
            return;
        }
        match UinputSender::connect() {
            Err(Error::PermissionDenied { what, hint }) => {
                assert_eq!(what, "/dev/uinput");
                assert!(hint.contains("udev") && hint.contains("usermod -aG input"));
            }
            Err(Error::Unsupported { hint, .. }) => assert!(hint.contains("modprobe uinput")),
            other => panic!("expected a permission or availability error, got {other:?}"),
        }
    }

    #[test]
    fn state_reflects_what_the_sender_knows() {
        assert!(uinput_state(None, KeymapSource::Seat).is_working());
        let blind = uinput_state(Some("evdev: permission denied"), KeymapSource::Seat);
        assert_eq!(blind.label(), "degraded");
        assert!(blind.reason().unwrap().contains("physically held"));
        assert!(blind.remedy().is_some());
        let us = uinput_state(None, KeymapSource::GeneratedUs);
        assert!(us.reason().unwrap().contains("US QWERTY"));
    }
}
