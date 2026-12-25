//! Keyboard layout knowledge on Windows: which key (scan code) produces which
//! character, through the layout's own tables (`VkKeyScanExW`,
//! `MapVirtualKeyExW`).
//!
//! Windows applies a keyboard layout per thread; synthesized scan codes are
//! translated with the layout of the thread that receives them, the
//! foreground window's. [`Layout::foreground`] therefore asks for that
//! thread's layout (`GetKeyboardLayout(GetWindowThreadProcessId(..))`), and
//! the key sender asks again before every operation, so a layout switched
//! with Win+Space is followed.
//!
//! This is the Windows counterpart of the XKB-based `Layout` on Linux; the
//! two share the lookups the rest of the crate uses (`find_key`,
//! `find_char`, `find_key_or_us_position`, `KeyPosition::evdev`).

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, HKL, MAPVK_VK_TO_VSC_EX, MAPVK_VSC_TO_VK_EX, MapVirtualKeyExW, VkKeyScanExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::error::Result;
use crate::keys::{Key, NamedKey, other_case};
use crate::vk;

/// Where a character or key lives on a Windows keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPosition {
    /// The virtual-key code the layout assigns to the key.
    pub vk: u16,
    /// The scan code (`0xE0xx` for extended keys), identifying the physical key.
    pub scancode: u16,
    /// Shift must be held for this character.
    pub shift: bool,
    /// Ctrl must be held (with `alt`: AltGr) for this character.
    pub ctrl: bool,
    /// Alt must be held (with `ctrl`: AltGr) for this character.
    pub alt: bool,
}

impl KeyPosition {
    /// The evdev code of the same physical key (what the hotkey matcher
    /// works with), or 0 for a key without one.
    pub fn evdev(&self) -> u32 {
        u32::from(vk::scancode_to_evdev(self.scancode).unwrap_or(0))
    }

    /// True when the character needs more than Shift (AltGr, or Ctrl/Alt).
    pub fn needs_more_than_shift(&self) -> bool {
        self.ctrl || self.alt
    }

    fn fixed(scancode: u16, vk: u16) -> KeyPosition {
        KeyPosition { vk, scancode, shift: false, ctrl: false, alt: false }
    }
}

/// A Windows keyboard layout (an `HKL`), or the built-in US QWERTY tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The `HKL` as an integer (it is an opaque identifier, not a pointer
    /// to anything we dereference); 0 for the built-in US tables.
    hkl: usize,
}

impl Layout {
    /// What keys do as modifiers beyond the fixed table: nothing on Windows, whose hooks
    /// report AltGr as Ctrl+Alt and remapped keys by what they became.
    pub(crate) fn modifier_roles(&self) -> &[(u16, Option<crate::hotkeys_common::ModRole>)] {
        &[]
    }

    /// The built-in US QWERTY tables, without asking Windows.
    pub fn us() -> Result<Layout> {
        Ok(Layout { hkl: 0 })
    }

    /// The layout of the foreground window's thread (the layout keys sent
    /// now are interpreted with), else the calling thread's.
    pub fn foreground() -> Result<Layout> {
        // SAFETY: plain calls; a null window gives thread 0, the caller's own.
        let hkl = unsafe {
            let window = GetForegroundWindow();
            let thread = if window.is_null() {
                0
            } else {
                GetWindowThreadProcessId(window, std::ptr::null_mut())
            };
            let hkl = GetKeyboardLayout(thread);
            if hkl.is_null() { GetKeyboardLayout(0) } else { hkl }
        };
        Ok(Layout { hkl: hkl as usize })
    }

    /// True for the built-in US tables (no Windows layout behind it).
    pub fn is_us_fallback(&self) -> bool {
        self.hkl == 0
    }

    /// The layout's language identifier (the `HKL`'s low word, `0x0409` for
    /// English (United States)), or `None` for the built-in US tables.
    pub fn language_id(&self) -> Option<u16> {
        (self.hkl != 0).then_some((self.hkl & 0xFFFF) as u16)
    }

    fn handle(&self) -> HKL {
        self.hkl as HKL
    }

    /// Finds the key producing a character (`\n` and `\t` map to Enter and Tab).
    pub fn find_char(&self, c: char) -> Option<KeyPosition> {
        match c {
            '\n' | '\r' => return Some(named(NamedKey::Enter)),
            '\t' => return Some(named(NamedKey::Tab)),
            _ => {}
        }
        if self.is_us_fallback() {
            let (code, shift) = crate::keys::us_char_to_evdev(c)?;
            let scancode = vk::evdev_to_scancode(code)?;
            return Some(KeyPosition {
                vk: vk::us_char_vk(code)?,
                scancode,
                shift,
                ctrl: false,
                alt: false,
            });
        }
        let unit = u16::try_from(u32::from(c)).ok()?;
        // SAFETY: plain call with a layout handle Windows gave us.
        let scan = unsafe { VkKeyScanExW(unit, self.handle()) };
        if scan == -1 {
            return None;
        }
        let virtual_key = (scan as u16) & 0xFF;
        let state = ((scan as u16) >> 8) & 0xFF;
        // Bits above Alt (Hankaku and reserved) cannot be produced by sending keys.
        if state & !0x07 != 0 {
            return None;
        }
        // SAFETY: plain call.
        let scancode = unsafe { MapVirtualKeyExW(u32::from(virtual_key), MAPVK_VK_TO_VSC_EX, self.handle()) };
        let scancode = u16::try_from(scancode).ok().filter(|s| *s != 0)?;
        Some(KeyPosition {
            vk: virtual_key,
            scancode,
            shift: state & 1 != 0,
            ctrl: state & 2 != 0,
            alt: state & 4 != 0,
        })
    }

    /// The virtual key this layout gives the key with `scancode` (`0xE0xx`
    /// for extended keys), e.g. to ask `GetAsyncKeyState` about it.
    pub(crate) fn scancode_vk(&self, scancode: u16) -> Option<u16> {
        if self.is_us_fallback() {
            let code = vk::scancode_to_evdev(scancode)?;
            return vk::evdev_to_vk(code).or_else(|| vk::us_char_vk(code));
        }
        // SAFETY: plain call; MAPVK_VSC_TO_VK_EX understands the E0 prefix.
        let virtual_key =
            unsafe { MapVirtualKeyExW(u32::from(scancode), MAPVK_VSC_TO_VK_EX, self.handle()) };
        u16::try_from(virtual_key).ok().filter(|v| *v != 0)
    }

    /// Finds the key for a chord key. Letters are matched case-insensitively;
    /// named keys (including the numpad) have fixed positions; mouse buttons
    /// are not keyboard keys and are never found.
    pub fn find_key(&self, key: Key) -> Option<KeyPosition> {
        match key {
            Key::Mouse(_) => None,
            Key::Named(n) => Some(named(n)).filter(|p| p.scancode != 0),
            Key::Char(c) => self
                .find_char(c)
                .or_else(|| other_case(c, char::to_lowercase).and_then(|l| self.find_char(l)))
                .or_else(|| other_case(c, char::to_uppercase).and_then(|u| self.find_char(u))),
        }
    }

    /// Like [`find_key`](Self::find_key), but falls back to the key's US
    /// QWERTY position when the layout has no such character (`ctrl+c` on a
    /// Cyrillic-only layout): games identify shortcut keys by position.
    pub fn find_key_or_us_position(&self, key: Key) -> Option<KeyPosition> {
        if key.is_mouse() {
            return None;
        }
        self.find_key(key).or_else(|| {
            let (code, shift) = key.evdev_us()?;
            if shift {
                return None;
            }
            Some(KeyPosition::fixed(vk::evdev_to_scancode(code)?, vk::us_char_vk(code)?))
        })
    }
}

fn named(key: NamedKey) -> KeyPosition {
    KeyPosition::fixed(key.windows_scancode(), key.windows_vk())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_tables_without_windows() {
        let us = Layout::us().unwrap();
        assert!(us.is_us_fallback());
        let c = us.find_char('c').unwrap();
        assert_eq!((c.vk, c.scancode, c.shift), (0x43, 0x2E, false));
        assert_eq!(c.evdev(), 46);
        let q = us.find_char('?').unwrap();
        assert_eq!((q.vk, q.scancode, q.shift), (0xBF, 0x35, true));
        assert_eq!(us.find_char('é'), None);
        assert_eq!(us.find_key(Key::Char('C')).unwrap().scancode, 0x2E);
        for c in ['ß', 'ı', 'ﬁ', 'ſ', 'ǰ'] {
            assert_eq!(us.find_key(Key::Char(c)), None, "{c}");
        }
        let left = us.find_key("left".parse::<crate::Chord>().unwrap().key).unwrap();
        assert_eq!((left.scancode, left.evdev()), (0xE04B, 105));
    }

    /// Needs Windows: the active layout knows the basic Latin letters.
    #[test]
    fn foreground_layout_finds_letters() {
        let layout = Layout::foreground().unwrap();
        assert!(layout.language_id().is_some());
        // Every Latin layout has a key for `a`; a non-Latin one still finds
        // the US position for chords.
        let a = layout.find_key_or_us_position(Key::Char('a')).unwrap();
        assert!(!a.needs_more_than_shift());
        assert_ne!(a.evdev(), 0);
    }
}
