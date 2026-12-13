//! Keys, modifiers and chords shared by the input, hotkey and Umbriel-config modules.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{Error, Result};

/// A set of keyboard modifiers (left/right variants are not distinguished).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Modifiers(u8);

impl Modifiers {
    /// No modifiers.
    pub const NONE: Modifiers = Modifiers(0);
    /// Control.
    pub const CTRL: Modifiers = Modifiers(1);
    /// Alt.
    pub const ALT: Modifiers = Modifiers(2);
    /// Shift.
    pub const SHIFT: Modifiers = Modifiers(4);
    /// Super / logo / "Windows" key.
    pub const SUPER: Modifiers = Modifiers(8);
    /// Every modifier this crate knows.
    pub const ALL: Modifiers = Modifiers(15);

    /// The individual modifiers in canonical order (ctrl, alt, shift, super).
    pub const EACH: [Modifiers; 4] = [Self::CTRL, Self::ALT, Self::SHIFT, Self::SUPER];

    /// True when no modifier is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// True when every modifier of `other` is set in `self`.
    pub const fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0
    }

    /// Union.
    #[must_use]
    pub const fn with(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 | other.0)
    }

    /// Difference: the modifiers of `self` that are not in `other`.
    #[must_use]
    pub const fn without(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 & !other.0)
    }

    /// Iterates over the single modifiers that are set, in canonical order.
    pub fn iter(self) -> impl Iterator<Item = Modifiers> {
        Self::EACH.into_iter().filter(move |m| self.contains(*m))
    }

    /// Raw bit representation (ctrl=1, alt=2, shift=4, super=8).
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Builds from the raw bit representation, ignoring unknown bits.
    pub const fn from_bits(bits: u8) -> Modifiers {
        Modifiers(bits & 15)
    }

    fn name(self) -> &'static str {
        match self {
            Self::CTRL => "ctrl",
            Self::ALT => "alt",
            Self::SHIFT => "shift",
            Self::SUPER => "super",
            _ => "",
        }
    }

    /// The modifier a key name such as `ctrl`, `control`, `win` denotes.
    fn from_name(name: &str) -> Option<Modifiers> {
        Some(match name {
            "ctrl" | "control" | "ctl" => Self::CTRL,
            "alt" | "option" | "opt" => Self::ALT,
            "shift" => Self::SHIFT,
            "super" | "win" | "logo" | "meta" | "cmd" | "mod" | "mod4" => Self::SUPER,
            _ => return None,
        })
    }

    /// evdev key codes (left, right) of the keys that produce this single modifier.
    pub(crate) fn evdev_codes(self) -> [u16; 2] {
        match self {
            Self::CTRL => [29, 97],
            Self::ALT => [56, 100],
            Self::SHIFT => [42, 54],
            Self::SUPER => [125, 126],
            _ => [0, 0],
        }
    }

    /// XKB keysym names (left, right) of the keys that produce this single modifier.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn keysym_names(self) -> [&'static str; 2] {
        match self {
            Self::CTRL => ["Control_L", "Control_R"],
            Self::ALT => ["Alt_L", "Alt_R"],
            Self::SHIFT => ["Shift_L", "Shift_R"],
            Self::SUPER => ["Super_L", "Super_R"],
            _ => ["", ""],
        }
    }

    /// The modifier produced by an evdev key code on US QWERTY, if it is a modifier key.
    #[cfg(test)]
    pub(crate) fn from_evdev(code: u16) -> Option<Modifiers> {
        Self::EACH
            .into_iter()
            .find(|m| m.evdev_codes().contains(&code))
    }
}

impl std::ops::BitOr for Modifiers {
    type Output = Modifiers;
    fn bitor(self, rhs: Modifiers) -> Modifiers {
        self.with(rhs)
    }
}

impl std::ops::BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, rhs: Modifiers) {
        *self = self.with(rhs);
    }
}

impl fmt::Debug for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        let names: Vec<_> = self.iter().map(Modifiers::name).collect();
        f.write_str(&names.join("+"))
    }
}

/// Non-printable keys addressable by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum NamedKey {
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    PrintScreen,
    Pause,
    ScrollLock,
    CapsLock,
    Menu,
    NumLock,
    /// Numpad `+`.
    NumpadAdd,
    /// Numpad `-`.
    NumpadSubtract,
    /// Numpad `*`.
    NumpadMultiply,
    /// Numpad `/`.
    NumpadDivide,
    /// Numpad `.` / Del.
    NumpadDecimal,
    /// Numpad Enter.
    NumpadEnter,
    /// Numpad digit `0`..=`9`.
    Numpad(u8),
    /// Function key `F1`..=`F24`.
    F(u8),
}

/// A mouse button usable as a hotkey trigger (never as a synthetic key).
///
/// Chord strings use the numbering players know from Windows and from the
/// game's own options: `mouse1` left, `mouse2` right, `mouse3` middle,
/// `mouse4` back (thumb), `mouse5` forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// Left button (`mouse1`).
    Left,
    /// Right button (`mouse2`).
    Right,
    /// Middle button / wheel click (`mouse3`).
    Middle,
    /// Back thumb button (`mouse4`).
    Back,
    /// Forward thumb button (`mouse5`).
    Forward,
}

/// (variant, canonical name, evdev `BTN_*` code, aliases)
const MOUSE: &[(MouseButton, &str, u16, &[&str])] = &[
    (
        MouseButton::Left,
        "mouse1",
        0x110,
        &["mouseleft", "leftclick", "lmb"],
    ),
    (
        MouseButton::Right,
        "mouse2",
        0x111,
        &["mouseright", "rightclick", "rmb"],
    ),
    (
        MouseButton::Middle,
        "mouse3",
        0x112,
        &["mousemiddle", "middleclick", "mmb"],
    ),
    (
        MouseButton::Back,
        "mouse4",
        0x113,
        &["mouseback", "xbutton1", "side"],
    ),
    (
        MouseButton::Forward,
        "mouse5",
        0x114,
        &["mouseforward", "xbutton2", "extra"],
    ),
];

impl MouseButton {
    /// Canonical chord-string name (`mouse1`..`mouse5`).
    pub fn name(self) -> &'static str {
        MOUSE.iter().find(|e| e.0 == self).map_or("", |e| e.1)
    }

    /// Linux evdev button code (`BTN_LEFT` = 0x110, ... `BTN_EXTRA` = 0x114).
    pub fn evdev_code(self) -> u16 {
        MOUSE.iter().find(|e| e.0 == self).map_or(0, |e| e.2)
    }

    /// The button an evdev code denotes. Mice disagree on the thumb
    /// buttons: `BTN_SIDE`/`BTN_EXTRA` and `BTN_BACK`/`BTN_FORWARD` are
    /// both in use and mean the same to the user.
    pub fn from_evdev(code: u16) -> Option<MouseButton> {
        match code {
            0x116 => Some(MouseButton::Back),
            0x115 => Some(MouseButton::Forward),
            _ => MOUSE.iter().find(|e| e.2 == code).map(|e| e.0),
        }
    }

    /// The X11 pointer button number (1 left, 2 middle, 3 right, 8 back, 9 forward).
    pub fn x11_number(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Middle => 2,
            MouseButton::Right => 3,
            MouseButton::Back => 8,
            MouseButton::Forward => 9,
        }
    }

    /// The Windows virtual-key code (`VK_LBUTTON` = 1, … `VK_XBUTTON2` = 6).
    pub fn windows_vk(self) -> u16 {
        crate::vk::mouse_button_vk(self)
    }

    fn from_name(name: &str) -> Option<MouseButton> {
        MOUSE
            .iter()
            .find(|e| e.1 == name || e.3.contains(&name))
            .map(|e| e.0)
    }
}

/// (variant, canonical name, xkb keysym name, evdev code, extra aliases)
const NAMED: &[(NamedKey, &str, &str, u16, &[&str])] = &[
    (NamedKey::Enter, "enter", "Return", 28, &["return", "ret"]),
    (NamedKey::Escape, "escape", "Escape", 1, &["esc"]),
    (NamedKey::Tab, "tab", "Tab", 15, &[]),
    (NamedKey::Space, "space", "space", 57, &["spacebar"]),
    (NamedKey::Backspace, "backspace", "BackSpace", 14, &["bksp"]),
    (NamedKey::Delete, "delete", "Delete", 111, &["del"]),
    (NamedKey::Insert, "insert", "Insert", 110, &["ins"]),
    (NamedKey::Home, "home", "Home", 102, &[]),
    (NamedKey::End, "end", "End", 107, &[]),
    (
        NamedKey::PageUp,
        "pageup",
        "Prior",
        104,
        &["pgup", "prior", "page_up"],
    ),
    (
        NamedKey::PageDown,
        "pagedown",
        "Next",
        109,
        &["pgdn", "pgdown", "next", "page_down"],
    ),
    (NamedKey::Left, "left", "Left", 105, &[]),
    (NamedKey::Right, "right", "Right", 106, &[]),
    (NamedKey::Up, "up", "Up", 103, &[]),
    (NamedKey::Down, "down", "Down", 108, &[]),
    (
        NamedKey::PrintScreen,
        "printscreen",
        "Print",
        99,
        &["print", "prtsc", "sysrq"],
    ),
    (NamedKey::Pause, "pause", "Pause", 119, &["break"]),
    (
        NamedKey::ScrollLock,
        "scrolllock",
        "Scroll_Lock",
        70,
        &["scroll_lock"],
    ),
    (
        NamedKey::CapsLock,
        "capslock",
        "Caps_Lock",
        58,
        &["caps_lock", "caps"],
    ),
    (NamedKey::Menu, "menu", "Menu", 127, &["compose", "apps"]),
    (
        NamedKey::NumLock,
        "numlock",
        "Num_Lock",
        69,
        &["num_lock"],
    ),
    (
        NamedKey::NumpadAdd,
        "numpadadd",
        "KP_Add",
        78,
        &["numpadplus", "kpadd", "kpplus", "kp_add"],
    ),
    (
        NamedKey::NumpadSubtract,
        "numpadsubtract",
        "KP_Subtract",
        74,
        &["numpadminus", "kpsubtract", "kpminus", "kp_subtract"],
    ),
    (
        NamedKey::NumpadMultiply,
        "numpadmultiply",
        "KP_Multiply",
        55,
        &["numpadasterisk", "kpmultiply", "kpasterisk", "kp_multiply"],
    ),
    (
        NamedKey::NumpadDivide,
        "numpaddivide",
        "KP_Divide",
        98,
        &["numpadslash", "kpdivide", "kpslash", "kp_divide"],
    ),
    (
        NamedKey::NumpadDecimal,
        "numpaddecimal",
        "KP_Decimal",
        83,
        &[
            "numpaddot",
            "numpadperiod",
            "kpdecimal",
            "kpdot",
            "kp_decimal",
        ],
    ),
    (
        NamedKey::NumpadEnter,
        "numpadenter",
        "KP_Enter",
        96,
        &["kpenter", "kp_enter"],
    ),
];

/// evdev codes of numpad `0`..=`9` (`KEY_KP0` .. `KEY_KP9`).
const NUMPAD_EVDEV: [u16; 10] = [82, 79, 80, 81, 75, 76, 77, 71, 72, 73];

/// Words accepted in place of punctuation that is awkward inside a chord string.
const CHAR_WORDS: &[(&str, char)] = &[
    ("plus", '+'),
    ("minus", '-'),
    ("comma", ','),
    ("period", '.'),
    ("dot", '.'),
    ("slash", '/'),
    ("backslash", '\\'),
    ("semicolon", ';'),
    ("apostrophe", '\''),
    ("quote", '\''),
    ("grave", '`'),
    ("backtick", '`'),
    ("tilde", '`'),
    ("equal", '='),
    ("equals", '='),
    ("leftbracket", '['),
    ("rightbracket", ']'),
];

const F_EVDEV: [u16; 24] = [
    59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88, 183, 184, 185, 186, 187, 188, 189, 190, 191,
    192, 193, 194,
];

impl NamedKey {
    /// Canonical lowercase name used in chord strings.
    pub fn name(self) -> String {
        match self {
            NamedKey::F(n) => format!("f{n}"),
            NamedKey::Numpad(n) => format!("numpad{n}"),
            other => NAMED
                .iter()
                .find(|e| e.0 == other)
                .map(|e| e.1.to_string())
                .unwrap_or_default(),
        }
    }

    /// XKB keysym name (`Return`, `Prior`, `F5`, ...).
    pub fn keysym_name(self) -> String {
        match self {
            NamedKey::F(n) => format!("F{n}"),
            NamedKey::Numpad(n) => format!("KP_{n}"),
            other => NAMED
                .iter()
                .find(|e| e.0 == other)
                .map(|e| e.2.to_string())
                .unwrap_or_default(),
        }
    }

    /// Linux evdev key code (`KEY_*`), independent of keyboard layout.
    pub fn evdev_code(self) -> u16 {
        match self {
            NamedKey::F(n) => F_EVDEV
                .get(usize::from(n).wrapping_sub(1))
                .copied()
                .unwrap_or(0),
            NamedKey::Numpad(n) => NUMPAD_EVDEV.get(usize::from(n)).copied().unwrap_or(0),
            other => NAMED
                .iter()
                .find(|e| e.0 == other)
                .map(|e| e.3)
                .unwrap_or(0),
        }
    }

    /// The Windows virtual-key code (`VK_RETURN`, `VK_F5`, `VK_NUMPAD1`, ...),
    /// independent of keyboard layout. Numpad Enter shares `VK_RETURN` with
    /// Enter; only its scan code tells them apart.
    pub fn windows_vk(self) -> u16 {
        crate::vk::named_vk(self)
    }

    /// The PC (set 1) scan code, as Windows' `MAPVK_VK_TO_VSC_EX` writes it:
    /// `0xE0xx` for extended keys (arrows, navigation block, Numpad Enter and
    /// `/`), `0xE11D` for Pause. Layout independent. 0 for an out-of-range
    /// function key.
    pub fn windows_scancode(self) -> u16 {
        crate::vk::evdev_to_scancode(self.evdev_code()).unwrap_or(0)
    }

    fn from_name(name: &str) -> Option<NamedKey> {
        if let Some(entry) = NAMED.iter().find(|e| e.1 == name || e.4.contains(&name)) {
            return Some(entry.0);
        }
        for prefix in ["numpad", "kp_", "kp", "num"] {
            if let Some(digit) = name.strip_prefix(prefix)
                && digit.len() == 1
                && let Ok(n) = digit.parse::<u8>()
            {
                return Some(NamedKey::Numpad(n));
            }
        }
        let n: u8 = name.strip_prefix('f')?.parse().ok()?;
        (1..=24).contains(&n).then_some(NamedKey::F(n))
    }

    /// True for the numeric keypad's keys.
    ///
    /// Their keysym depends on Num Lock, so they are always addressed by
    /// physical position (which is also how games and Wine identify them).
    pub fn is_numpad(self) -> bool {
        matches!(
            self,
            NamedKey::Numpad(_)
                | NamedKey::NumpadAdd
                | NamedKey::NumpadSubtract
                | NamedKey::NumpadMultiply
                | NamedKey::NumpadDivide
                | NamedKey::NumpadDecimal
                | NamedKey::NumpadEnter
        )
    }
}

/// A single non-modifier key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A printable character, stored lowercase (`c`, `1`, `/`).
    Char(char),
    /// A named non-printable key.
    Named(NamedKey),
    /// A mouse button. Valid in hotkey bindings (evdev listener, compositor
    /// keybind snippets); it cannot be sent by a [`KeySender`](crate::KeySender)
    /// and the GlobalShortcuts portal cannot express it.
    Mouse(MouseButton),
}

impl Key {
    /// XKB keysym name for this key (`c`, `comma`, `Return`).
    pub fn keysym_name(self) -> String {
        match self {
            Key::Named(named) => named.keysym_name(),
            #[cfg(target_os = "linux")]
            Key::Char(c) => {
                xkbcommon::xkb::keysym_get_name(xkbcommon::xkb::utf32_to_keysym(u32::from(c)))
            }
            #[cfg(not(target_os = "linux"))]
            Key::Char(c) => char_keysym_name(c),
            // Mouse buttons have no keysym; this is the X11 pointer-button
            // spelling compositors accept in keybind files.
            Key::Mouse(button) => format!("button{}", button.x11_number()),
        }
    }

    /// The evdev code of keys that are identified by physical position on
    /// every layout: numpad keys and mouse buttons.
    pub fn fixed_evdev(self) -> Option<u16> {
        match self {
            Key::Named(named) if named.is_numpad() => Some(named.evdev_code()),
            Key::Mouse(button) => Some(button.evdev_code()),
            _ => None,
        }
    }

    /// True for mouse buttons.
    pub fn is_mouse(self) -> bool {
        matches!(self, Key::Mouse(_))
    }

    /// evdev key code on a US QWERTY layout, plus whether Shift is needed to
    /// produce the character there. `None` for characters a US keyboard lacks.
    pub fn evdev_us(self) -> Option<(u16, bool)> {
        match self {
            Key::Named(named) => Some((named.evdev_code(), false)).filter(|(code, _)| *code != 0),
            Key::Char(c) => us_char_to_evdev(c),
            Key::Mouse(button) => Some((button.evdev_code(), false)),
        }
    }
}

/// XKB keysym names of the Latin-1 characters, which are their own keysym
/// values: `LATIN1_KEYSYMS[c - 0x20]` for U+0020..U+007E and
/// `LATIN1_KEYSYMS[c - 0xA0 + 95]` for U+00A0..U+00FF. Generated from
/// libxkbcommon (`xkb_keysym_get_name(xkb_utf32_to_keysym(c))`) and checked
/// against it by a test on Linux.
const LATIN1_KEYSYMS: [&str; 95 + 96] = [
    "space", "exclam", "quotedbl", "numbersign", "dollar", "percent", "ampersand", "apostrophe",
    "parenleft", "parenright", "asterisk", "plus", "comma", "minus", "period", "slash", "0", "1",
    "2", "3", "4", "5", "6", "7", "8", "9", "colon", "semicolon", "less", "equal", "greater",
    "question", "at", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
    "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "bracketleft", "backslash",
    "bracketright", "asciicircum", "underscore", "grave", "a", "b", "c", "d", "e", "f", "g", "h",
    "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
    "braceleft", "bar", "braceright", "asciitilde", "nobreakspace", "exclamdown", "cent",
    "sterling", "currency", "yen", "brokenbar", "section", "diaeresis", "copyright",
    "ordfeminine", "guillemotleft", "notsign", "hyphen", "registered", "macron", "degree",
    "plusminus", "twosuperior", "threesuperior", "acute", "mu", "paragraph", "periodcentered",
    "cedilla", "onesuperior", "masculine", "guillemotright", "onequarter", "onehalf",
    "threequarters", "questiondown", "Agrave", "Aacute", "Acircumflex", "Atilde", "Adiaeresis",
    "Aring", "AE", "Ccedilla", "Egrave", "Eacute", "Ecircumflex", "Ediaeresis", "Igrave",
    "Iacute", "Icircumflex", "Idiaeresis", "ETH", "Ntilde", "Ograve", "Oacute", "Ocircumflex",
    "Otilde", "Odiaeresis", "multiply", "Oslash", "Ugrave", "Uacute", "Ucircumflex",
    "Udiaeresis", "Yacute", "THORN", "ssharp", "agrave", "aacute", "acircumflex", "atilde",
    "adiaeresis", "aring", "ae", "ccedilla", "egrave", "eacute", "ecircumflex", "ediaeresis",
    "igrave", "iacute", "icircumflex", "idiaeresis", "eth", "ntilde", "ograve", "oacute",
    "ocircumflex", "otilde", "odiaeresis", "division", "oslash", "ugrave", "uacute",
    "ucircumflex", "udiaeresis", "yacute", "thorn", "ydiaeresis",
];

/// The XKB keysym name of a character without libxkbcommon (which is a Linux
/// library): exact for Latin-1, and XKB's `U<hex>` Unicode keysym name for
/// everything else. libxkbcommon prefers legacy names for some non-Latin-1
/// characters (`EuroSign`, `Cyrillic_a`); both spellings are accepted by
/// `xkb_keysym_from_name`, so the result is still a valid name. Only the
/// compositor-config generators use keysym names, and those configs are
/// meant for Linux compositors.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn char_keysym_name(c: char) -> String {
    let code = u32::from(c);
    let index = match code {
        0x20..=0x7E => Some(code - 0x20),
        0xA0..=0xFF => Some(code - 0xA0 + 95),
        _ => None,
    };
    match index {
        Some(index) => LATIN1_KEYSYMS[index as usize].to_string(),
        None => format!("U{code:04X}"),
    }
}

/// US QWERTY rows: (unshifted characters, shifted characters, first evdev code).
const US_ROWS: &[(&str, &str, u16)] = &[
    ("1234567890-=", "!@#$%^&*()_+", 2),
    ("qwertyuiop[]", "QWERTYUIOP{}", 16),
    ("asdfghjkl;'`", "ASDFGHJKL:\"~", 30),
    ("\\zxcvbnm,./", "|ZXCVBNM<>?", 43),
];

/// The unshifted US QWERTY character at an evdev position, if it is a
/// character key.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn us_position_char(code: u16) -> Option<char> {
    US_ROWS.iter().find_map(|(plain, _, base)| {
        plain.chars().nth(usize::from(code.checked_sub(*base)?))
    })
}

/// Maps a character to its evdev code and shift requirement on US QWERTY.
pub(crate) fn us_char_to_evdev(c: char) -> Option<(u16, bool)> {
    match c {
        ' ' => return Some((57, false)),
        '\n' | '\r' => return Some((28, false)),
        '\t' => return Some((15, false)),
        _ => {}
    }
    for (plain, shifted, base) in US_ROWS {
        if let Some(i) = plain.chars().position(|p| p == c) {
            return Some((base + i as u16, false));
        }
        if let Some(i) = shifted.chars().position(|p| p == c) {
            return Some((base + i as u16, true));
        }
    }
    None
}

/// A key press with modifiers, e.g. `ctrl+alt+c`, `enter`, `ctrl+v`, `left`.
///
/// Parsing is case-insensitive; the canonical form is lowercase with
/// modifiers ordered ctrl, alt, shift, super:
///
/// ```
/// use sextant_platform::{Chord, Modifiers};
/// let chord: Chord = "Alt+Ctrl+C".parse().unwrap();
/// assert_eq!(chord.to_string(), "ctrl+alt+c");
/// assert!(chord.mods.contains(Modifiers::CTRL | Modifiers::ALT));
/// assert_eq!(chord.to_umbriel(), "Ctrl+Alt+C");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// Modifiers held while the key is pressed.
    pub mods: Modifiers,
    /// The key itself.
    pub key: Key,
}

impl Chord {
    /// A chord of `key` with `mods`.
    pub const fn new(mods: Modifiers, key: Key) -> Chord {
        Chord { mods, key }
    }

    /// A bare key without modifiers.
    pub const fn key(key: Key) -> Chord {
        Chord {
            mods: Modifiers::NONE,
            key,
        }
    }

    /// Parses a chord string; see the type documentation.
    pub fn parse(text: &str) -> Result<Chord> {
        let lowered = text.trim().to_lowercase();
        if lowered.is_empty() {
            return Err(Error::Parse("empty chord".into()));
        }
        // A trailing '+' is the plus key itself ("ctrl++" or just "+").
        let (head, last) = if lowered == "+" {
            ("", "+".to_string())
        } else if let Some(head) = lowered.strip_suffix("++") {
            (head, "+".to_string())
        } else {
            match lowered.rsplit_once('+') {
                Some((head, last)) => (head, last.trim().to_string()),
                None => ("", lowered.clone()),
            }
        };
        let mut mods = Modifiers::NONE;
        for token in head.split('+').map(str::trim).filter(|t| !t.is_empty()) {
            mods |= Modifiers::from_name(token).ok_or_else(|| {
                Error::Parse(format!("unknown modifier `{token}` in chord `{text}`"))
            })?;
        }
        let key = parse_key(&last).ok_or_else(|| {
            if Modifiers::from_name(&last).is_some() {
                Error::Parse(format!("chord `{text}` has no non-modifier key"))
            } else {
                Error::Parse(format!("unknown key `{last}` in chord `{text}`"))
            }
        })?;
        Ok(Chord { mods, key })
    }

    /// The chord in Umbriel's config syntax (`Ctrl+Alt+C`, `Super+Return`).
    ///
    /// Umbriel resolves the key through `xkb_keysym_from_name` (case-insensitive),
    /// so the key is the XKB keysym name; single letters are upper-cased to
    /// match the style of Umbriel's own documentation.
    pub fn to_umbriel(&self) -> String {
        let mut out = String::new();
        for (m, label) in [
            (Modifiers::CTRL, "Ctrl+"),
            (Modifiers::ALT, "Alt+"),
            (Modifiers::SHIFT, "Shift+"),
            (Modifiers::SUPER, "Super+"),
        ] {
            if self.mods.contains(m) {
                out.push_str(label);
            }
        }
        let name = match self.key {
            // Umbriel's keybind syntax names buttons like this; it rejects
            // them in `[global_shortcuts]` and requires a modifier in `[keybinds]`.
            Key::Mouse(button) => match button {
                MouseButton::Left => "MouseLeft",
                MouseButton::Right => "MouseRight",
                MouseButton::Middle => "MouseMiddle",
                MouseButton::Back => "MouseBack",
                MouseButton::Forward => "MouseForward",
            }
            .to_string(),
            key => key.keysym_name(),
        };
        if name.chars().count() == 1 {
            out.push_str(&name.to_uppercase());
        } else {
            out.push_str(&name);
        }
        out
    }

    /// Checks that the chord is sane as a *global hotkey*: a bare left or
    /// right click, or a bare printable key, would fire on every click or
    /// keystroke in every application.
    ///
    /// ```
    /// use sextant_platform::Chord;
    /// assert!("mouse4".parse::<Chord>().unwrap().validate_hotkey().is_ok());
    /// assert!("ctrl+mouse1".parse::<Chord>().unwrap().validate_hotkey().is_ok());
    /// assert!("mouse1".parse::<Chord>().unwrap().validate_hotkey().is_err());
    /// assert!("f5".parse::<Chord>().unwrap().validate_hotkey().is_ok());
    /// assert!("shift+a".parse::<Chord>().unwrap().validate_hotkey().is_err());
    /// ```
    pub fn validate_hotkey(&self) -> Result<()> {
        let strong = !self.mods.without(Modifiers::SHIFT).is_empty();
        let problem = match self.key {
            Key::Mouse(MouseButton::Left | MouseButton::Right) if self.mods.is_empty() => {
                Some("a bare left or right click would fire on every click")
            }
            Key::Char(_) if !strong => Some("a printable key needs Ctrl, Alt or Super"),
            Key::Named(
                NamedKey::Enter | NamedKey::Space | NamedKey::Backspace | NamedKey::Tab,
            ) if !strong => Some("this key is typed constantly; add Ctrl, Alt or Super"),
            _ => None,
        };
        match problem {
            Some(problem) => Err(Error::Parse(format!("`{self}` cannot be a hotkey: {problem}"))),
            None => Ok(()),
        }
    }

    /// The chord as an accelerator string for the GlobalShortcuts portal
    /// backend (Rune's `global_shortcut_named`), so that the string validated
    /// here is exactly the one registered there.
    ///
    /// The portal backend names keys by US physical position and knows
    /// letters, digits, F1–F24, the navigation block and US punctuation.
    /// Mouse buttons, numpad keys, Pause, Scroll Lock, Caps Lock, Num Lock and
    /// Menu cannot be expressed: for those this returns
    /// [`Error::Unsupported`], and the binding has to be served by the evdev
    /// listener or a compositor keybind instead.
    ///
    /// ```
    /// use sextant_platform::Chord;
    /// let chord: Chord = "Win+PgUp".parse().unwrap();
    /// assert_eq!(chord.to_portal_accelerator().unwrap(), "super+pageup");
    /// assert_eq!("ctrl+plus".parse::<Chord>().unwrap().to_portal_accelerator().unwrap(), "ctrl+equal");
    /// assert!("mouse4".parse::<Chord>().unwrap().to_portal_accelerator().is_err());
    /// ```
    pub fn to_portal_accelerator(&self) -> Result<String> {
        let unsupported = || {
            Error::unsupported(
                format!("`{self}` as a portal shortcut"),
                "the GlobalShortcuts portal backend cannot express this key; bind it through the                  evdev listener or a compositor keybind running `sextant trigger <action>`",
            )
        };
        let key = match self.key {
            Key::Mouse(_) => return Err(unsupported()),
            Key::Named(NamedKey::F(n)) => format!("f{n}"),
            Key::Named(named) => PORTAL_NAMED
                .iter()
                .find(|(key, _)| *key == named)
                .map(|(_, name)| (*name).to_string())
                .ok_or_else(unsupported)?,
            Key::Char(c) => {
                let (code, _shift) = us_char_to_evdev(c).ok_or_else(unsupported)?;
                us_position_name(code).ok_or_else(unsupported)?
            }
        };
        let mut out = String::new();
        for m in self.mods.iter() {
            out.push_str(m.name());
            out.push('+');
        }
        out.push_str(&key);
        Ok(out)
    }

    fn modifier_list(&self, names: [&str; 4]) -> Vec<String> {
        Modifiers::EACH
            .into_iter()
            .zip(names)
            .filter(|(m, _)| self.mods.contains(*m))
            .map(|(_, name)| name.to_string())
            .collect()
    }

    /// The chord as Hyprland's `MODS, key` pair (`ALT, D`, `CTRL SHIFT, F5`,
    /// `, mouse:275`).
    ///
    /// Keys are XKB keysym names, which Hyprland matches case-insensitively;
    /// numpad keys use `code:<xkb keycode>` so that Num Lock does not matter;
    /// mouse buttons use `mouse:<evdev code>`.
    pub fn to_hyprland(&self) -> String {
        let mods = self.modifier_list(["CTRL", "ALT", "SHIFT", "SUPER"]).join(" ");
        let key = match self.key {
            Key::Mouse(button) => format!("mouse:{}", button.evdev_code()),
            Key::Named(named) if named.is_numpad() => {
                format!("code:{}", u32::from(named.evdev_code()) + 8)
            }
            key => {
                let name = key.keysym_name();
                if name.chars().count() == 1 {
                    name.to_uppercase()
                } else {
                    name
                }
            }
        };
        format!("{mods}, {key}")
    }

    /// The chord in sway / i3 syntax, as `(directive, chord)`:
    /// `("bindsym", "Mod1+d")`, `("bindcode", "Mod1+87")` for numpad keys,
    /// `("bindsym --whole-window", "button8")` for mouse buttons.
    pub fn to_sway(&self) -> (&'static str, String) {
        let mut parts = self.modifier_list(["Ctrl", "Mod1", "Shift", "Mod4"]);
        let directive = match self.key {
            Key::Mouse(button) => {
                parts.push(format!("button{}", button.x11_number()));
                "bindsym --whole-window"
            }
            Key::Named(named) if named.is_numpad() => {
                parts.push((u32::from(named.evdev_code()) + 8).to_string());
                "bindcode"
            }
            key => {
                parts.push(key.keysym_name());
                "bindsym"
            }
        };
        (directive, parts.join("+"))
    }

    /// The chord in niri's `binds {}` syntax (`Alt+D`, `Ctrl+Shift+F5`,
    /// `MouseBack`). niri matches the key's unmodified keysym, so numpad
    /// digits are written as the Num-Lock-off symbols (`KP_End` for 1).
    pub fn to_niri(&self) -> String {
        let mut parts = self.modifier_list(["Ctrl", "Alt", "Shift", "Super"]);
        parts.push(match self.key {
            Key::Mouse(button) => match button {
                MouseButton::Left => "MouseLeft",
                MouseButton::Right => "MouseRight",
                MouseButton::Middle => "MouseMiddle",
                MouseButton::Back => "MouseBack",
                MouseButton::Forward => "MouseForward",
            }
            .to_string(),
            Key::Named(NamedKey::Numpad(n)) => NUMPAD_UNSHIFTED
                .get(usize::from(n))
                .copied()
                .unwrap_or("KP_Begin")
                .to_string(),
            Key::Named(NamedKey::NumpadDecimal) => "KP_Delete".to_string(),
            key => {
                let name = key.keysym_name();
                if name.chars().count() == 1 {
                    name.to_uppercase()
                } else {
                    name
                }
            }
        });
        parts.join("+")
    }
}

/// First-level keysyms of numpad `0`..=`9` (Num Lock off).
const NUMPAD_UNSHIFTED: [&str; 10] = [
    "KP_Insert",
    "KP_End",
    "KP_Down",
    "KP_Next",
    "KP_Left",
    "KP_Begin",
    "KP_Right",
    "KP_Home",
    "KP_Up",
    "KP_Prior",
];

/// Named keys the portal backend's accelerator grammar knows, by its names.
const PORTAL_NAMED: &[(NamedKey, &str)] = &[
    (NamedKey::Enter, "enter"),
    (NamedKey::Escape, "escape"),
    (NamedKey::Tab, "tab"),
    (NamedKey::Space, "space"),
    (NamedKey::Backspace, "backspace"),
    (NamedKey::Delete, "delete"),
    (NamedKey::Insert, "insert"),
    (NamedKey::Home, "home"),
    (NamedKey::End, "end"),
    (NamedKey::PageUp, "pageup"),
    (NamedKey::PageDown, "pagedown"),
    (NamedKey::Left, "left"),
    (NamedKey::Right, "right"),
    (NamedKey::Up, "up"),
    (NamedKey::Down, "down"),
    (NamedKey::PrintScreen, "printscreen"),
];

/// The portal backend's name for the US key at an evdev code.
fn us_position_name(code: u16) -> Option<String> {
    let punctuation = match code {
        12 => "minus",
        13 => "equal",
        26 => "bracketleft",
        27 => "bracketright",
        39 => "semicolon",
        40 => "quote",
        41 => "backquote",
        43 => "backslash",
        51 => "comma",
        52 => "period",
        53 => "slash",
        57 => "space",
        28 => "enter",
        15 => "tab",
        _ => "",
    };
    if !punctuation.is_empty() {
        return Some(punctuation.to_string());
    }
    US_ROWS.iter().find_map(|(plain, _, base)| {
        let c = plain.chars().nth(usize::from(code.checked_sub(*base)?))?;
        c.is_ascii_alphanumeric().then(|| c.to_string())
    })
}

fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return (!c.is_control() && c != ' ').then_some(Key::Char(c));
    }
    if let Some(named) = NamedKey::from_name(name) {
        return Some(Key::Named(named));
    }
    if let Some(button) = MouseButton::from_name(name) {
        return Some(Key::Mouse(button));
    }
    CHAR_WORDS
        .iter()
        .find(|(word, _)| *word == name)
        .map(|(_, c)| Key::Char(*c))
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for m in self.mods.iter() {
            write!(f, "{}+", m.name())?;
        }
        match self.key {
            Key::Char(c) => write!(f, "{c}"),
            Key::Named(named) => f.write_str(&named.name()),
            Key::Mouse(button) => f.write_str(button.name()),
        }
    }
}

impl FromStr for Chord {
    type Err = Error;
    fn from_str(s: &str) -> Result<Chord> {
        Chord::parse(s)
    }
}

impl Serialize for Chord {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Chord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Chord, D::Error> {
        let text = String::deserialize(deserializer)?;
        Chord::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalises() {
        let chord = Chord::parse("Alt+CTRL+c").unwrap();
        assert_eq!(chord.mods, Modifiers::CTRL | Modifiers::ALT);
        assert_eq!(chord.key, Key::Char('c'));
        assert_eq!(chord.to_string(), "ctrl+alt+c");
        assert_eq!(
            Chord::parse("enter").unwrap().key,
            Key::Named(NamedKey::Enter)
        );
        assert_eq!(Chord::parse("ctrl+v").unwrap().to_string(), "ctrl+v");
        assert_eq!(
            Chord::parse("left").unwrap().key,
            Key::Named(NamedKey::Left)
        );
        assert_eq!(
            Chord::parse("shift+F5").unwrap().key,
            Key::Named(NamedKey::F(5))
        );
        assert_eq!(Chord::parse("ctrl++").unwrap().key, Key::Char('+'));
        assert_eq!(Chord::parse("+").unwrap().key, Key::Char('+'));
        assert_eq!(Chord::parse("ctrl+plus").unwrap().key, Key::Char('+'));
        assert_eq!(
            Chord::parse(" win + PgUp ").unwrap().to_string(),
            "super+pageup"
        );
    }

    #[test]
    fn rejects_bad_chords() {
        assert!(Chord::parse("").is_err());
        assert!(Chord::parse("ctrl+").is_err());
        assert!(Chord::parse("ctrl+alt").is_err());
        assert!(Chord::parse("hyper+c").is_err());
        assert!(Chord::parse("ctrl+f25").is_err());
        assert!(Chord::parse("ctrl+nosuchkey").is_err());
    }

    #[test]
    fn umbriel_syntax() {
        assert_eq!(
            Chord::parse("ctrl+alt+c").unwrap().to_umbriel(),
            "Ctrl+Alt+C"
        );
        assert_eq!(
            Chord::parse("super+shift+m").unwrap().to_umbriel(),
            "Shift+Super+M"
        );
        assert_eq!(
            Chord::parse("alt+enter").unwrap().to_umbriel(),
            "Alt+Return"
        );
        assert_eq!(Chord::parse("ctrl+,").unwrap().to_umbriel(), "Ctrl+comma");
        assert_eq!(Chord::parse("f5").unwrap().to_umbriel(), "F5");
        assert_eq!(Chord::parse("ctrl+pgdn").unwrap().to_umbriel(), "Ctrl+Next");
    }

    #[test]
    fn us_layout_codes() {
        assert_eq!(Key::Char('c').evdev_us(), Some((46, false)));
        assert_eq!(Key::Char('a').evdev_us(), Some((30, false)));
        assert_eq!(Key::Char('z').evdev_us(), Some((44, false)));
        assert_eq!(Key::Char('/').evdev_us(), Some((53, false)));
        assert_eq!(Key::Char('?').evdev_us(), Some((53, true)));
        assert_eq!(Key::Char('`').evdev_us(), Some((41, false)));
        assert_eq!(Key::Char('\\').evdev_us(), Some((43, false)));
        assert_eq!(Key::Char('é').evdev_us(), None);
        assert_eq!(Key::Named(NamedKey::F(12)).evdev_us(), Some((88, false)));
        assert_eq!(Key::Named(NamedKey::Left).evdev_us(), Some((105, false)));
    }

    #[test]
    fn numpad_and_mouse_names() {
        for (text, canonical, code) in [
            ("numpad0", "numpad0", 82),
            ("KP_7", "numpad7", 71),
            ("kp3", "numpad3", 81),
            ("num5", "numpad5", 76),
            ("numpadplus", "numpadadd", 78),
            ("kpenter", "numpadenter", 96),
            ("NumpadDot", "numpaddecimal", 83),
            ("numlock", "numlock", 69),
            ("mouse3", "mouse3", 0x112),
            ("MMB", "mouse3", 0x112),
            ("mouseback", "mouse4", 0x113),
            ("XButton2", "mouse5", 0x114),
        ] {
            let chord = Chord::parse(&format!("ctrl+{text}")).unwrap();
            assert_eq!(chord.to_string(), format!("ctrl+{canonical}"), "{text}");
            assert_eq!(chord.key.evdev_us(), Some((code, false)), "{text}");
            assert_eq!(Chord::parse(&chord.to_string()).unwrap(), chord);
        }
        assert_eq!(
            Chord::parse("numpad1").unwrap().key.keysym_name(),
            "KP_1"
        );
        assert_eq!(Chord::parse("numpad1").unwrap().key.fixed_evdev(), Some(79));
        assert_eq!(Chord::parse("f1").unwrap().key.fixed_evdev(), None);
        assert!(Chord::parse("numpad10").is_err());
        assert!(Chord::parse("mouse9").is_err());
        assert_eq!(MouseButton::from_evdev(0x116), Some(MouseButton::Back));
        assert_eq!(MouseButton::from_evdev(0x115), Some(MouseButton::Forward));
        assert_eq!(MouseButton::from_evdev(30), None);
    }

    #[test]
    fn portal_accelerators_cover_what_the_portal_backend_parses() {
        for (text, accelerator) in [
            ("alt+d", "alt+d"),
            ("Ctrl+Alt+C", "ctrl+alt+c"),
            ("win+pgup", "super+pageup"),
            ("f5", "f5"),
            ("shift+F24", "shift+f24"),
            ("ctrl+enter", "ctrl+enter"),
            ("ctrl+,", "ctrl+comma"),
            ("ctrl+plus", "ctrl+equal"),
            ("ctrl+?", "ctrl+slash"),
            ("alt+`", "alt+backquote"),
            ("alt+1", "alt+1"),
            ("alt+[", "alt+bracketleft"),
            ("ctrl+prtsc", "ctrl+printscreen"),
            ("alt+space", "alt+space"),
        ] {
            assert_eq!(
                Chord::parse(text).unwrap().to_portal_accelerator().unwrap(),
                accelerator,
                "{text}"
            );
        }
        for text in ["mouse4", "ctrl+numpad1", "pause", "ctrl+é", "scrolllock", "menu"] {
            assert!(
                matches!(
                    Chord::parse(text).unwrap().to_portal_accelerator(),
                    Err(Error::Unsupported { .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn compositor_syntaxes() {
        let chord = |text: &str| Chord::parse(text).unwrap();
        assert_eq!(chord("alt+d").to_hyprland(), "ALT, D");
        assert_eq!(chord("ctrl+shift+f5").to_hyprland(), "CTRL SHIFT, F5");
        assert_eq!(chord("f5").to_hyprland(), ", F5");
        assert_eq!(chord("super+enter").to_hyprland(), "SUPER, Return");
        assert_eq!(chord("mouse4").to_hyprland(), ", mouse:275");
        assert_eq!(chord("ctrl+numpad1").to_hyprland(), "CTRL, code:87");
        assert_eq!(chord("ctrl+,").to_hyprland(), "CTRL, comma");

        assert_eq!(chord("alt+d").to_sway(), ("bindsym", "Mod1+d".to_string()));
        assert_eq!(
            chord("ctrl+super+pgdn").to_sway(),
            ("bindsym", "Ctrl+Mod4+Next".to_string())
        );
        assert_eq!(
            chord("alt+numpad1").to_sway(),
            ("bindcode", "Mod1+87".to_string())
        );
        assert_eq!(
            chord("mouse5").to_sway(),
            ("bindsym --whole-window", "button9".to_string())
        );

        assert_eq!(chord("alt+d").to_niri(), "Alt+D");
        assert_eq!(chord("ctrl+shift+f5").to_niri(), "Ctrl+Shift+F5");
        assert_eq!(chord("mouse4").to_niri(), "MouseBack");
        assert_eq!(chord("super+numpad1").to_niri(), "Super+KP_End");
        assert_eq!(chord("alt+mouse3").to_umbriel(), "Alt+MouseMiddle");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn latin1_keysym_names_match_libxkbcommon() {
        use xkbcommon::xkb;
        for code in (0x20u32..=0x7E).chain(0xA0..=0xFF) {
            // Compared by keysym, not by spelling. The table uses the older
            // spelling `guillemotleft`: every libxkbcommon parses it, while
            // `guillemetleft` is unknown to the versions older distributions ship.
            let c = char::from_u32(code).unwrap();
            let name = char_keysym_name(c);
            assert_eq!(
                xkb::keysym_from_name(&name, xkb::KEYSYM_NO_FLAGS),
                xkb::utf32_to_keysym(code),
                "U+{code:04X} as {name}"
            );
        }
        // Outside Latin-1 the Unicode spelling names a keysym for the same character.
        for c in ['€', 'ж', 'ł', '→'] {
            let name = char_keysym_name(c);
            let sym = xkb::keysym_from_name(&name, xkb::KEYSYM_NO_FLAGS);
            assert_eq!(xkb::keysym_to_utf32(sym), u32::from(c), "{c} as {name}");
        }
    }

    #[test]
    fn serde_round_trip() {
        let chord: Chord = serde_json::from_str("\"Ctrl+Alt+C\"").unwrap();
        assert_eq!(serde_json::to_string(&chord).unwrap(), "\"ctrl+alt+c\"");
    }
}
