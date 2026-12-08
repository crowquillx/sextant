//! Windows key injection with `SendInput`.
//!
//! Keys are sent by **scan code** (`KEYEVENTF_SCANCODE`, with
//! `KEYEVENTF_EXTENDEDKEY` for the `0xE0` keys): games, Path of Exile
//! included, read keyboard input by physical key, and Windows derives the
//! virtual key from the scan code with the receiving thread's layout, so the
//! application sees exactly what a physical key press would give it. Which
//! physical key produces a character is looked up in the foreground
//! window's layout before every operation.
//!
//! Text that no key (or Shift + key) can produce is typed with
//! `KEYEVENTF_UNICODE` packets (`VK_PACKET`, delivered as `WM_CHAR`), which
//! text fields accept.
//!
//! Modifiers: Windows keeps one key state for the whole input desktop, so a
//! modifier the user physically holds stays down for the game until they
//! let go. Like the uinput and libei senders on Linux, [`release_modifiers`]
//! therefore **waits** (bounded, default 750 ms) until the user has let go,
//! seen through `GetAsyncKeyState`, and fails with [`Error::Timeout`]
//! instead of sending a chord with a stray modifier.
//!
//! Privileges: User Interface Privilege Isolation silently drops input sent
//! to a process with a higher integrity level (the game started "as
//! administrator" while Sextant is not). `SendInput` reports success all the
//! same, so every operation first checks the foreground window and fails
//! with [`Error::PermissionDenied`] (remedy included) instead; [`state`]
//! reports it too.
//!
//! Every event carries [`INJECTED_MARK`](crate::win32::INJECTED_MARK) in
//! `dwExtraInfo`, so that Sextant's own hotkey hook ignores it (as the
//! evdev listener ignores Sextant's uinput device on Linux).
//!
//! [`release_modifiers`]: KeySender::release_modifiers
//! [`state`]: KeySender::state

use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, SendInput,
};

use crate::error::{Error, Result};
use crate::input::probe::{self, DEFAULT_RELEASE_TIMEOUT, ModifierProbe};
use crate::input::{InputBackend, KeySender, Timing};
use crate::keys::{Chord, Modifiers};
use crate::layout::{KeyPosition, Layout};
use crate::status::BackendState;
use crate::vk;
use crate::win32::{ELEVATION_REMEDY, INJECTED_MARK, foreground_uipi_blocks, os_error};

/// A keyboard event: by scan code (and the virtual key for keys whose scan
/// code cannot be sent, such as Pause), or a UTF-16 unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stroke {
    Key { scancode: u16, vk: u16 },
    Unicode(u16),
}

fn input(stroke: Stroke, up: bool) -> INPUT {
    let release = if up { KEYEVENTF_KEYUP } else { 0 };
    let ki = match stroke {
        // Pause has a two-part (0xE1) scan code that KEYEVENTF_SCANCODE cannot express.
        Stroke::Key { scancode, vk } if scancode == 0 || scancode >> 8 == 0xE1 => KEYBDINPUT {
            wVk: vk,
            wScan: 0,
            dwFlags: release,
            time: 0,
            dwExtraInfo: INJECTED_MARK,
        },
        Stroke::Key { scancode, .. } => KEYBDINPUT {
            wVk: 0,
            wScan: scancode & 0xFF,
            dwFlags: KEYEVENTF_SCANCODE
                | release
                | if vk::is_extended(scancode) { KEYEVENTF_EXTENDEDKEY } else { 0 },
            time: 0,
            dwExtraInfo: INJECTED_MARK,
        },
        Stroke::Unicode(unit) => KEYBDINPUT {
            wVk: 0,
            wScan: unit,
            dwFlags: KEYEVENTF_UNICODE | release,
            time: 0,
            dwExtraInfo: INJECTED_MARK,
        },
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// Hands events to Windows in one call (so nothing interleaves with them).
fn send(events: &[INPUT]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    // SAFETY: a slice of initialised INPUT structures and their true size.
    let sent = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent as usize == events.len() {
        return Ok(());
    }
    // SAFETY: plain call.
    if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        return Err(Error::denied(
            "synthetic keyboard input",
            "Windows refuses synthetic input while the secure desktop (a UAC prompt, the lock or \
             Ctrl+Alt+Del screen) is shown; try again once it is gone",
        ));
    }
    Err(os_error("SendInput"))
}

/// What typing one character takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Typed {
    Key(KeyPosition),
    Unicode(char),
}

/// Plans text: keys that need at most Shift are pressed, everything else
/// goes out as Unicode packets. Control characters other than newline and
/// tab cannot be typed.
fn plan(layout: &Layout, text: &str) -> Result<Vec<Typed>> {
    text.chars()
        .filter(|c| *c != '\r')
        .map(|c| match layout.find_char(c) {
            Some(pos) if !pos.needs_more_than_shift() => Ok(Typed::Key(pos)),
            _ if c.is_control() => Err(Error::Unmappable(format!("{c:?}"))),
            _ => Ok(Typed::Unicode(c)),
        })
        .collect()
}

/// `SendInput` key injection: scan codes for keys, Unicode packets for
/// other text, a bounded wait for the user's modifiers, and an explicit
/// error (not silent loss) when Windows would block the input.
pub struct SendInputSender {
    timing: Timing,
    /// Modifiers this sender pressed and has not released.
    held: Modifiers,
    probe: Option<Box<dyn ModifierProbe>>,
    probe_error: Option<String>,
    release_timeout: Duration,
}

impl std::fmt::Debug for SendInputSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendInputSender")
            .field("held", &self.held)
            .field("probe", &self.modifier_probe_name())
            .finish()
    }
}

impl SendInputSender {
    /// A sender. `SendInput` needs no device and no permission, so this
    /// only sets up the physical modifier probe.
    pub fn connect() -> Result<SendInputSender> {
        let (probe, probe_error) = match probe::modifier_probe() {
            Ok(probe) => (Some(probe), None),
            Err(err) => (None, Some(err.to_string())),
        };
        Ok(SendInputSender {
            timing: Timing::default(),
            held: Modifiers::NONE,
            probe,
            probe_error,
            release_timeout: DEFAULT_RELEASE_TIMEOUT,
        })
    }

    /// Which source of physical modifier state is in use, if any.
    pub fn modifier_probe_name(&self) -> Option<&'static str> {
        self.probe.as_ref().map(|probe| probe.name())
    }

    /// Fails when Windows would silently drop our input for the foreground window.
    fn check_privileges(&self) -> Result<()> {
        if foreground_uipi_blocks() == Some(true) {
            return Err(Error::denied("sending keys to the focused window", ELEVATION_REMEDY));
        }
        Ok(())
    }

    fn stroke(pos: &KeyPosition) -> Stroke {
        Stroke::Key { scancode: pos.scancode, vk: pos.vk }
    }

    fn modifier_stroke(modifier: Modifiers) -> Stroke {
        let code = modifier.evdev_codes()[0];
        Stroke::Key {
            scancode: vk::evdev_to_scancode(code).unwrap_or(0),
            vk: vk::evdev_to_vk(code).unwrap_or(0),
        }
    }

    fn set_modifier(&mut self, modifier: Modifiers, down: bool) -> Result<()> {
        if self.held.contains(modifier) == down {
            return Ok(());
        }
        send(&[input(Self::modifier_stroke(modifier), !down)])?;
        self.held = if down { self.held | modifier } else { self.held.without(modifier) };
        std::thread::sleep(self.timing.gap);
        Ok(())
    }

    /// Resolves a chord's key, insisting that it needs at most Shift.
    fn resolve(&self, chord: &Chord) -> Result<KeyPosition> {
        let layout = Layout::foreground()?;
        let pos = layout
            .find_key_or_us_position(chord.key)
            .ok_or_else(|| Error::Unmappable(format!("`{chord}`")))?;
        if pos.needs_more_than_shift() {
            return Err(Error::Unmappable(format!("`{chord}` (needs AltGr)")));
        }
        Ok(pos)
    }
}

impl KeySender for SendInputSender {
    fn backend(&self) -> InputBackend {
        InputBackend::SendInput
    }

    fn timing(&self) -> Timing {
        self.timing
    }

    fn set_timing(&mut self, timing: Timing) {
        self.timing = timing;
    }

    fn press(&mut self, chord: &Chord) -> Result<()> {
        self.check_privileges()?;
        let pos = self.resolve(chord)?;
        let mods = if pos.shift { chord.mods | Modifiers::SHIFT } else { chord.mods };
        for modifier in mods.iter() {
            self.set_modifier(modifier, true)?;
        }
        send(&[input(Self::stroke(&pos), false)])
    }

    fn release(&mut self, chord: &Chord) -> Result<()> {
        let pos = self.resolve(chord)?;
        send(&[input(Self::stroke(&pos), true)])?;
        // Shift may have been added implicitly by `press`: drop all we hold.
        for modifier in self.held.iter() {
            self.set_modifier(modifier, false)?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.check_privileges()?;
        // Plan first so that nothing is typed when part of the text is impossible.
        let plan = plan(&Layout::foreground()?, text)?;
        for step in plan {
            match step {
                Typed::Key(pos) => {
                    self.set_modifier(Modifiers::SHIFT, pos.shift)?;
                    send(&[input(Self::stroke(&pos), false)])?;
                    std::thread::sleep(self.timing.hold);
                    send(&[input(Self::stroke(&pos), true)])?;
                }
                Typed::Unicode(c) => {
                    // A held Shift would not change the character, but keep
                    // the state clean for whatever reads key state.
                    self.set_modifier(Modifiers::SHIFT, false)?;
                    let mut units = [0u16; 2];
                    let events: Vec<INPUT> = c
                        .encode_utf16(&mut units)
                        .iter()
                        .flat_map(|unit| {
                            [input(Stroke::Unicode(*unit), false), input(Stroke::Unicode(*unit), true)]
                        })
                        .collect();
                    send(&events)?;
                }
            }
            std::thread::sleep(self.timing.gap);
        }
        self.set_modifier(Modifiers::SHIFT, false)
    }

    fn release_modifiers(&mut self, mods: Modifiers) -> Result<()> {
        // Our own presses can be released...
        for modifier in mods.iter() {
            self.set_modifier(modifier, false)?;
        }
        // ...the user's are waited for (see the module documentation).
        probe::wait_released(self.probe.as_mut(), mods, self.release_timeout)
    }

    fn can_release_foreign_modifiers(&self) -> bool {
        false
    }

    fn state(&self) -> BackendState {
        if foreground_uipi_blocks() == Some(true) {
            return BackendState::unavailable(
                "the focused window runs with higher privileges than Sextant, and Windows drops \
                 Sextant's keys for it",
                ELEVATION_REMEDY,
            );
        }
        if let Some(why) = &self.probe_error {
            return BackendState::degraded_with(
                format!(
                    "cannot see which modifier keys are physically held ({why}), so actions on \
                     hotkeys with modifiers are refused"
                ),
                "restart Sextant",
            );
        }
        BackendState::Working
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

impl Drop for SendInputSender {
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
    fn events_carry_scan_codes_and_the_mark() {
        // SAFETY: reading the union member we wrote.
        let ki = |i: INPUT| unsafe { i.Anonymous.ki };
        let down = ki(input(Stroke::Key { scancode: 0x2E, vk: 0x43 }, false));
        assert_eq!((down.wScan, down.wVk, down.dwFlags), (0x2E, 0, KEYEVENTF_SCANCODE));
        assert_eq!(down.dwExtraInfo, INJECTED_MARK);
        let left_up = ki(input(Stroke::Key { scancode: 0xE04B, vk: 0x25 }, true));
        assert_eq!(left_up.wScan, 0x4B);
        assert_eq!(
            left_up.dwFlags,
            KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY
        );
        let pause = ki(input(Stroke::Key { scancode: 0xE11D, vk: 0x13 }, false));
        assert_eq!((pause.wScan, pause.wVk, pause.dwFlags), (0, 0x13, 0));
        let unicode = ki(input(Stroke::Unicode(0x20AC), true));
        assert_eq!((unicode.wScan, unicode.dwFlags), (0x20AC, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }

    #[test]
    fn text_plans_keys_where_possible_and_unicode_elsewhere() {
        let us = Layout::us().unwrap();
        let steps = plan(&us, "Hi é\r\n").unwrap();
        assert_eq!(steps.len(), 5);
        assert!(matches!(steps[0], Typed::Key(KeyPosition { shift: true, scancode: 0x23, .. })));
        assert!(matches!(steps[1], Typed::Key(KeyPosition { shift: false, .. })));
        assert!(matches!(steps[3], Typed::Unicode('é')));
        assert!(matches!(steps[4], Typed::Key(KeyPosition { scancode: 0x1C, .. })));
        assert!(matches!(plan(&us, "\u{7}"), Err(Error::Unmappable(_))));
    }

    #[test]
    fn modifier_strokes_use_the_left_keys() {
        assert_eq!(
            SendInputSender::modifier_stroke(Modifiers::CTRL),
            Stroke::Key { scancode: 0x1D, vk: 0xA2 }
        );
        assert_eq!(
            SendInputSender::modifier_stroke(Modifiers::SUPER),
            Stroke::Key { scancode: 0xE05B, vk: 0x5B }
        );
    }

    /// Needs an interactive session: the async key state is readable and a
    /// release wait with nothing held returns at once.
    #[test]
    fn nothing_held_means_no_wait() {
        let mut sender = SendInputSender::connect().unwrap();
        assert_eq!(sender.modifier_probe_name(), Some("GetAsyncKeyState"));
        let started = std::time::Instant::now();
        // The test runner is not holding Alt.
        sender.release_modifiers(Modifiers::ALT).unwrap();
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
