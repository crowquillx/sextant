//! Windows key identities, as pure tables: virtual-key codes and PC/AT
//! "set 1" scan codes, and their correspondence with the Linux evdev codes
//! the rest of the crate (notably the [`ChordMatcher`](crate::hotkeys::ChordMatcher))
//! speaks.
//!
//! Nothing here calls Win32, so it is compiled and unit tested on every
//! system. The layout-dependent part (which key produces which character)
//! lives in the Windows [`Layout`](crate::layout::Layout), which asks
//! `VkKeyScanExW` / `MapVirtualKeyExW`.
//!
//! Scan codes are written as Windows' `MAPVK_VK_TO_VSC_EX` returns them: the
//! low byte is the make code and the high byte the prefix (`0xE0` for
//! "extended" keys, `0xE1` for Pause). Sources for the numbers: the USB HID
//! to PS/2 scan code translation table (Microsoft, "Keyboard Scan Code
//! Specification", revision 1.3a, appendix C) for scan codes, `WinUser.h`
//! for virtual-key codes, and Linux `drivers/input/keyboard/atkbd.c`
//! (`atkbd_set2_keycode`, via the set 1 → set 2 translation) together with
//! `include/uapi/linux/input-event-codes.h` for the evdev side. On the PC
//! keyboard the evdev code of a non-extended key *is* its set 1 make code
//! (1 = Esc … 88 = F12), which the tests below check row by row.

#[cfg(test)]
use crate::keys::Key;
use crate::keys::{Modifiers, MouseButton, NamedKey};

/// The scan-code prefix of extended keys.
pub(crate) const EXTENDED: u16 = 0xE000;

/// (evdev code, scan code, virtual-key code) for every key the crate can
/// name, plus the modifiers. Character keys are absent: their virtual-key
/// code depends on the layout.
const TABLE: &[(u16, u16, u16)] = &[
    // Named keys.
    (1, 0x01, 0x1B),           // Escape          VK_ESCAPE
    (14, 0x0E, 0x08),          // Backspace       VK_BACK
    (15, 0x0F, 0x09),          // Tab             VK_TAB
    (28, 0x1C, 0x0D),          // Enter           VK_RETURN
    (57, 0x39, 0x20),          // Space           VK_SPACE
    (58, 0x3A, 0x14),          // Caps Lock       VK_CAPITAL
    (69, 0xE045, 0x90),        // Num Lock        VK_NUMLOCK
    (70, 0x46, 0x91),          // Scroll Lock     VK_SCROLL
    (96, 0xE01C, 0x0D),        // Numpad Enter    VK_RETURN (extended)
    (98, 0xE035, 0x6F),        // Numpad /        VK_DIVIDE
    (55, 0x37, 0x6A),          // Numpad *        VK_MULTIPLY
    (74, 0x4A, 0x6D),          // Numpad -        VK_SUBTRACT
    (78, 0x4E, 0x6B),          // Numpad +        VK_ADD
    (83, 0x53, 0x6E),          // Numpad .        VK_DECIMAL
    (82, 0x52, 0x60),          // Numpad 0        VK_NUMPAD0
    (79, 0x4F, 0x61),          // Numpad 1
    (80, 0x50, 0x62),          // Numpad 2
    (81, 0x51, 0x63),          // Numpad 3
    (75, 0x4B, 0x64),          // Numpad 4
    (76, 0x4C, 0x65),          // Numpad 5
    (77, 0x4D, 0x66),          // Numpad 6
    (71, 0x47, 0x67),          // Numpad 7
    (72, 0x48, 0x68),          // Numpad 8
    (73, 0x49, 0x69),          // Numpad 9
    (99, 0xE037, 0x2C),        // Print Screen    VK_SNAPSHOT
    (119, 0xE11D, 0x13),       // Pause           VK_PAUSE
    (102, 0xE047, 0x24),       // Home            VK_HOME
    (103, 0xE048, 0x26),       // Up              VK_UP
    (104, 0xE049, 0x21),       // Page Up         VK_PRIOR
    (105, 0xE04B, 0x25),       // Left            VK_LEFT
    (106, 0xE04D, 0x27),       // Right           VK_RIGHT
    (107, 0xE04F, 0x23),       // End             VK_END
    (108, 0xE050, 0x28),       // Down            VK_DOWN
    (109, 0xE051, 0x22),       // Page Down       VK_NEXT
    (110, 0xE052, 0x2D),       // Insert          VK_INSERT
    (111, 0xE053, 0x2E),       // Delete          VK_DELETE
    (127, 0xE05D, 0x5D),       // Menu            VK_APPS
    // Function keys.
    (59, 0x3B, 0x70),          // F1
    (60, 0x3C, 0x71),
    (61, 0x3D, 0x72),
    (62, 0x3E, 0x73),
    (63, 0x3F, 0x74),
    (64, 0x40, 0x75),
    (65, 0x41, 0x76),
    (66, 0x42, 0x77),
    (67, 0x43, 0x78),
    (68, 0x44, 0x79),          // F10
    (87, 0x57, 0x7A),          // F11
    (88, 0x58, 0x7B),          // F12
    (183, 0x64, 0x7C),         // F13
    (184, 0x65, 0x7D),
    (185, 0x66, 0x7E),
    (186, 0x67, 0x7F),
    (187, 0x68, 0x80),
    (188, 0x69, 0x81),
    (189, 0x6A, 0x82),
    (190, 0x6B, 0x83),
    (191, 0x6C, 0x84),
    (192, 0x6D, 0x85),
    (193, 0x6E, 0x86),         // F23
    (194, 0x76, 0x87),         // F24
    // Modifiers (left, right).
    (29, 0x1D, 0xA2),          // Left Ctrl       VK_LCONTROL
    (97, 0xE01D, 0xA3),        // Right Ctrl      VK_RCONTROL
    (56, 0x38, 0xA4),          // Left Alt        VK_LMENU
    (100, 0xE038, 0xA5),       // Right Alt/AltGr VK_RMENU
    (42, 0x2A, 0xA0),          // Left Shift      VK_LSHIFT
    (54, 0x36, 0xA1),          // Right Shift     VK_RSHIFT
    (125, 0xE05B, 0x5B),       // Left Windows    VK_LWIN
    (126, 0xE05C, 0x5C),       // Right Windows   VK_RWIN
];

/// The 102nd key (`<>` / `\|` left of Z on ISO keyboards), evdev `KEY_102ND`.
const KEY_102ND: u16 = 86;

/// Mouse buttons: (button, virtual-key code).
const MOUSE_VK: &[(MouseButton, u16)] = &[
    (MouseButton::Left, 0x01),    // VK_LBUTTON
    (MouseButton::Right, 0x02),   // VK_RBUTTON
    (MouseButton::Middle, 0x04),  // VK_MBUTTON
    (MouseButton::Back, 0x05),    // VK_XBUTTON1
    (MouseButton::Forward, 0x06), // VK_XBUTTON2
];

/// The scan code of the key at evdev position `code` on a PC keyboard.
///
/// Character keys (letters, digits, punctuation, the 102nd key) keep their
/// position on every layout, so this is exact for them too.
pub(crate) fn evdev_to_scancode(code: u16) -> Option<u16> {
    if let Some(entry) = TABLE.iter().find(|e| e.0 == code) {
        return Some(entry.1);
    }
    is_plain_position(code).then_some(code)
}

/// The evdev code of the key with scan code `scancode` (`0xE0xx` for
/// extended keys), when it is one this crate can name or a character key.
pub(crate) fn scancode_to_evdev(scancode: u16) -> Option<u16> {
    if let Some(entry) = TABLE.iter().find(|e| e.1 == scancode) {
        return Some(entry.0);
    }
    match scancode {
        // Alt+Print Screen arrives as its own make code.
        0x54 => Some(99),
        code if is_plain_position(code) => Some(code),
        _ => None,
    }
}

/// Character-key positions whose evdev code equals their set 1 make code:
/// the digit row, the three letter rows with their punctuation, and the
/// 102nd key.
fn is_plain_position(code: u16) -> bool {
    matches!(code, 2..=13 | 16..=27 | 30..=41 | 43..=53) || code == KEY_102ND
}

/// The virtual-key code of a named key or modifier key, by evdev code.
pub(crate) fn evdev_to_vk(code: u16) -> Option<u16> {
    TABLE.iter().find(|e| e.0 == code).map(|e| e.2)
}

/// The evdev code for a virtual-key code that identifies one key whatever
/// the layout. Character keys' codes are layout dependent and give `None`.
///
/// Ambiguous codes resolve to the main-block key: `VK_RETURN` is Enter (not
/// Numpad Enter); the numpad's navigation meanings (`VK_HOME` with Num Lock
/// off) are indistinguishable from the navigation block here, which is why
/// the hook prefers scan codes and only falls back to this.
pub(crate) fn vk_to_evdev(vk: u16) -> Option<u16> {
    match vk {
        0x10 => Some(42),  // VK_SHIFT: generic, report the left key
        0x11 => Some(29),  // VK_CONTROL
        0x12 => Some(56),  // VK_MENU
        0x03 => Some(119), // VK_CANCEL (Ctrl+Pause = Break)
        _ => TABLE.iter().find(|e| e.2 == vk).map(|e| e.0),
    }
}

/// The evdev code of a key as a `WH_KEYBOARD_LL` hook reports it: virtual
/// key, scan code and the `LLKHF_EXTENDED` flag. `None` for events that are
/// not a key of their own.
///
/// * Pause arrives as `0x45` without its `E1` prefix and Num Lock as an
///   extended `0x45`, so both are told apart by virtual key.
/// * The extended Shift make codes (`E0 2A`, `E0 36`) are the "fake Shift"
///   Windows wraps around navigation keys while Num Lock is on; they are
///   not presses of Shift and are ignored.
/// * AltGr arrives as Right Alt preceded by a synthesized Left Ctrl whose
///   scan code reads `0x21D`. That Ctrl is ignored, so AltGr counts as Alt
///   alone, as the evdev listener on Linux sees it (only Right Alt).
/// * Events without a scan code (synthesized by other programs) fall back
///   to the virtual key.
pub(crate) fn hook_key_evdev(vk: u16, scan: u16, extended: bool) -> Option<u16> {
    match vk {
        0x13 | 0x90 => return vk_to_evdev(vk), // VK_PAUSE, VK_NUMLOCK
        0xFF => return None,                   // "no virtual key"
        _ => {}
    }
    if extended && matches!(scan, 0x2A | 0x36) {
        return None;
    }
    if scan == 0x21D {
        return None;
    }
    let full = if extended { 0xE000 | scan } else { scan };
    (scan != 0)
        .then(|| scancode_to_evdev(full))
        .flatten()
        .or_else(|| vk_to_evdev(vk))
}

/// The evdev code (`BTN_*`) of a mouse button virtual-key code.
#[cfg(test)]
pub(crate) fn mouse_vk_to_button(vk: u16) -> Option<MouseButton> {
    MOUSE_VK.iter().find(|e| e.1 == vk).map(|e| e.0)
}

/// The virtual-key code of a mouse button.
pub(crate) fn mouse_button_vk(button: MouseButton) -> u16 {
    MOUSE_VK.iter().find(|e| e.0 == button).map_or(0, |e| e.1)
}

/// Left and right virtual-key codes of a single modifier.
pub(crate) fn modifier_vks(modifier: Modifiers) -> [u16; 2] {
    let [left, right] = modifier.evdev_codes();
    [
        evdev_to_vk(left).unwrap_or(0),
        evdev_to_vk(right).unwrap_or(0),
    ]
}

/// Scan code and Shift requirement of a key on US QWERTY, without asking
/// Windows (the layout fallback).
#[cfg(test)]
pub(crate) fn scancode_us(key: Key) -> Option<(u16, bool)> {
    match key {
        Key::Mouse(_) => None,
        Key::Named(named) => evdev_to_scancode(named.evdev_code()).map(|s| (s, false)),
        Key::Char(c) => {
            let (code, shift) = crate::keys::us_char_to_evdev(c)?;
            Some((evdev_to_scancode(code)?, shift))
        }
    }
}

/// The virtual-key code a US QWERTY layout gives the character key at
/// evdev position `code` (`VK_OEM_*` for punctuation).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn us_char_vk(code: u16) -> Option<u16> {
    const OEM: &[(u16, u16)] = &[
        (12, 0xBD), // -  VK_OEM_MINUS
        (13, 0xBB), // =  VK_OEM_PLUS
        (26, 0xDB), // [  VK_OEM_4
        (27, 0xDD), // ]  VK_OEM_6
        (39, 0xBA), // ;  VK_OEM_1
        (40, 0xDE), // '  VK_OEM_7
        (41, 0xC0), // `  VK_OEM_3
        (43, 0xDC), // \  VK_OEM_5
        (51, 0xBC), // ,  VK_OEM_COMMA
        (52, 0xBE), // .  VK_OEM_PERIOD
        (53, 0xBF), // /  VK_OEM_2
        (86, 0xE2), // 102nd key, VK_OEM_102
    ];
    if let Some((_, vk)) = OEM.iter().find(|(c, _)| *c == code) {
        return Some(*vk);
    }
    if let Some(vk) = evdev_to_vk(code) {
        return Some(vk);
    }
    // Digits and letters: the virtual key is the character itself.
    let c = crate::keys::us_position_char(code)?;
    c.is_ascii_alphanumeric().then(|| c.to_ascii_uppercase() as u16)
}

/// Virtual-key code of a named key (layout independent).
pub(crate) fn named_vk(named: NamedKey) -> u16 {
    evdev_to_vk(named.evdev_code()).unwrap_or(0)
}

/// Whether a scan code needs `KEYEVENTF_EXTENDEDKEY`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_extended(scancode: u16) -> bool {
    scancode & 0xFF00 == EXTENDED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Chord;

    #[test]
    fn character_rows_keep_their_make_codes() {
        // Q W E R T Y on set 1 are 0x10..0x15; evdev KEY_Q.. are 16..21.
        for (c, scan) in [('q', 0x10), ('a', 0x1E), ('z', 0x2C), ('1', 0x02), ('0', 0x0B)] {
            let (code, shift) = crate::keys::us_char_to_evdev(c).unwrap();
            assert!(!shift);
            assert_eq!(evdev_to_scancode(code), Some(scan), "{c}");
            assert_eq!(scancode_to_evdev(scan), Some(code), "{c}");
        }
        assert_eq!(scancode_us(Key::Char('?')), Some((0x35, true)));
        assert_eq!(scancode_us(Key::Char('\\')), Some((0x2B, false)));
        assert_eq!(scancode_us(Key::Char('é')), None);
        assert_eq!(evdev_to_scancode(KEY_102ND), Some(0x56));
    }

    #[test]
    fn every_named_key_has_a_scan_code_and_a_virtual_key() {
        let mut named: Vec<NamedKey> = (1..=24).map(NamedKey::F).collect();
        named.extend((0..=9).map(NamedKey::Numpad));
        for text in [
            "enter", "escape", "tab", "space", "backspace", "delete", "insert", "home", "end",
            "pageup", "pagedown", "left", "right", "up", "down", "printscreen", "pause",
            "scrolllock", "capslock", "menu", "numlock", "numpadadd", "numpadsubtract",
            "numpadmultiply", "numpaddivide", "numpaddecimal", "numpadenter",
        ] {
            let Key::Named(key) = Chord::parse(text).unwrap().key else {
                panic!("{text} is not a named key")
            };
            named.push(key);
        }
        for key in named {
            let code = key.evdev_code();
            let scan = evdev_to_scancode(code).unwrap_or_else(|| panic!("{key:?} has no scan code"));
            assert_eq!(scancode_to_evdev(scan), Some(code), "{key:?} round trip");
            assert_ne!(named_vk(key), 0, "{key:?} has no virtual key");
            assert_eq!(key.windows_scancode(), scan);
        }
    }

    #[test]
    fn known_virtual_keys_and_scan_codes() {
        let key = |text: &str| Chord::parse(text).unwrap().key;
        assert_eq!(scancode_us(key("f1")), Some((0x3B, false)));
        assert_eq!(scancode_us(key("f12")), Some((0x58, false)));
        assert_eq!(scancode_us(key("f13")), Some((0x64, false)));
        assert_eq!(scancode_us(key("f24")), Some((0x76, false)));
        assert_eq!(scancode_us(key("left")), Some((0xE04B, false)));
        assert_eq!(scancode_us(key("numpad4")), Some((0x4B, false)));
        assert_eq!(scancode_us(key("numpadenter")), Some((0xE01C, false)));
        assert_eq!(scancode_us(key("enter")), Some((0x1C, false)));
        assert!(is_extended(0xE04B) && !is_extended(0x4B) && !is_extended(0xE11D));
        let vk = |text: &str| match key(text) {
            Key::Named(named) => named.windows_vk(),
            Key::Mouse(button) => button.windows_vk(),
            Key::Char(_) => unreachable!(),
        };
        assert_eq!(vk("f5"), 0x74);
        assert_eq!(vk("f24"), 0x87);
        assert_eq!(vk("numpad0"), 0x60);
        assert_eq!(vk("numpad9"), 0x69);
        assert_eq!(vk("pageup"), 0x21);
        assert_eq!(vk("printscreen"), 0x2C);
        assert_eq!(vk("mouse4"), 0x05);
        assert_eq!(vk("mouse5"), 0x06);
        assert_eq!(modifier_vks(Modifiers::CTRL), [0xA2, 0xA3]);
        assert_eq!(modifier_vks(Modifiers::ALT), [0xA4, 0xA5]);
        assert_eq!(modifier_vks(Modifiers::SHIFT), [0xA0, 0xA1]);
        assert_eq!(modifier_vks(Modifiers::SUPER), [0x5B, 0x5C]);
    }

    #[test]
    fn hook_reports_translate_to_the_codes_chords_use() {
        // What a WH_KEYBOARD_LL hook sees for each key, as (scan | E0 when
        // LLKHF_EXTENDED) -> evdev, compared with the chord's own code.
        for (text, scan) in [
            ("ctrl+d", 0x20),
            ("alt+f4", 0x3E),
            ("home", 0xE047),
            ("numpad7", 0x47),
            ("numpad1", 0x4F),
            ("end", 0xE04F),
            ("delete", 0xE053),
            ("numpaddecimal", 0x53),
            ("numpaddivide", 0xE035),
            ("slash", 0x35),
        ] {
            let chord = Chord::parse(text).unwrap();
            let (code, _) = chord.key.evdev_us().unwrap();
            assert_eq!(scancode_to_evdev(scan), Some(code), "{text}");
        }
        for modifier in Modifiers::EACH {
            for code in modifier.evdev_codes() {
                let scan = evdev_to_scancode(code).unwrap();
                assert_eq!(Modifiers::from_evdev(scancode_to_evdev(scan).unwrap()), Some(modifier));
            }
        }
        assert_eq!(scancode_to_evdev(0x54), Some(99));
        assert_eq!(scancode_to_evdev(0xE0FF), None);
        // What the hook entry point makes of the special cases.
        assert_eq!(hook_key_evdev(0x44, 0x20, false), Some(32)); // D
        assert_eq!(hook_key_evdev(0x24, 0x47, true), Some(102)); // Home
        assert_eq!(hook_key_evdev(0x24, 0x47, false), Some(71)); // Numpad 7 without Num Lock
        assert_eq!(hook_key_evdev(0x13, 0x45, false), Some(119)); // Pause
        assert_eq!(hook_key_evdev(0x90, 0x45, true), Some(69)); // Num Lock
        assert_eq!(hook_key_evdev(0xA0, 0x2A, true), None); // fake Shift
        assert_eq!(hook_key_evdev(0xA0, 0x2A, false), Some(42)); // real left Shift
        assert_eq!(hook_key_evdev(0x74, 0, false), Some(63)); // F5 without scan code
        assert_eq!(hook_key_evdev(0xA2, 0x21D, false), None); // AltGr's Left Ctrl
        assert_eq!(hook_key_evdev(0xA2, 0x1D, false), Some(29)); // a real Left Ctrl
        assert_eq!(hook_key_evdev(0xFF, 0x70, false), None);
        // Virtual keys as a fallback when the scan code is missing.
        assert_eq!(vk_to_evdev(0x11), Some(29));
        assert_eq!(vk_to_evdev(0xA5), Some(100));
        assert_eq!(vk_to_evdev(0x74), Some(63));
        assert_eq!(vk_to_evdev(0x41), None); // 'A': layout dependent
        assert_eq!(mouse_vk_to_button(0x05), Some(MouseButton::Back));
        assert_eq!(mouse_button_vk(MouseButton::Middle), 0x04);
    }

    #[test]
    fn us_character_virtual_keys() {
        let vk = |c: char| us_char_vk(crate::keys::us_char_to_evdev(c).unwrap().0);
        assert_eq!(vk('a'), Some(0x41));
        assert_eq!(vk('z'), Some(0x5A));
        assert_eq!(vk('1'), Some(0x31));
        assert_eq!(vk('0'), Some(0x30));
        assert_eq!(vk('/'), Some(0xBF));
        assert_eq!(vk('`'), Some(0xC0));
        assert_eq!(vk(' '), Some(0x20));
        assert_eq!(us_char_vk(KEY_102ND), Some(0xE2));
    }

    #[test]
    fn tables_have_no_duplicates() {
        for (i, a) in TABLE.iter().enumerate() {
            for b in &TABLE[i + 1..] {
                assert_ne!(a.0, b.0, "evdev {} twice", a.0);
                assert_ne!(a.1, b.1, "scan {:#x} twice", a.1);
                // VK_RETURN is shared by Enter and Numpad Enter on purpose.
                if a.2 != 0x0D {
                    assert_ne!(a.2, b.2, "vk {:#x} twice", a.2);
                }
            }
        }
    }
}
