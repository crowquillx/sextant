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
    pub(crate) fn keysym_names(self) -> [&'static str; 2] {
        match self {
            Self::CTRL => ["Control_L", "Control_R"],
            Self::ALT => ["Alt_L", "Alt_R"],
            Self::SHIFT => ["Shift_L", "Shift_R"],
            Self::SUPER => ["Super_L", "Super_R"],
            _ => ["", ""],
        }
    }

    /// The modifier produced by an evdev key code, if it is a modifier key.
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
    /// Function key `F1`..=`F24`.
    F(u8),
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
];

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
            other => NAMED
                .iter()
                .find(|e| e.0 == other)
                .map(|e| e.3)
                .unwrap_or(0),
        }
    }

    fn from_name(name: &str) -> Option<NamedKey> {
        if let Some(entry) = NAMED.iter().find(|e| e.1 == name || e.4.contains(&name)) {
            return Some(entry.0);
        }
        let n: u8 = name.strip_prefix('f')?.parse().ok()?;
        (1..=24).contains(&n).then_some(NamedKey::F(n))
    }
}

/// A single non-modifier key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    /// A printable character, stored lowercase (`c`, `1`, `/`).
    Char(char),
    /// A named non-printable key.
    Named(NamedKey),
}

impl Key {
    /// XKB keysym name for this key (`c`, `comma`, `Return`).
    pub fn keysym_name(self) -> String {
        match self {
            Key::Named(named) => named.keysym_name(),
            Key::Char(c) => {
                xkbcommon::xkb::keysym_get_name(xkbcommon::xkb::utf32_to_keysym(u32::from(c)))
            }
        }
    }

    /// evdev key code on a US QWERTY layout, plus whether Shift is needed to
    /// produce the character there. `None` for characters a US keyboard lacks.
    pub fn evdev_us(self) -> Option<(u16, bool)> {
        match self {
            Key::Named(named) => Some((named.evdev_code(), false)).filter(|(code, _)| *code != 0),
            Key::Char(c) => us_char_to_evdev(c),
        }
    }
}

/// US QWERTY rows: (unshifted characters, shifted characters, first evdev code).
const US_ROWS: &[(&str, &str, u16)] = &[
    ("1234567890-=", "!@#$%^&*()_+", 2),
    ("qwertyuiop[]", "QWERTYUIOP{}", 16),
    ("asdfghjkl;'`", "ASDFGHJKL:\"~", 30),
    ("\\zxcvbnm,./", "|ZXCVBNM<>?", 43),
];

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
        let name = self.key.keysym_name();
        if name.chars().count() == 1 {
            out.push_str(&name.to_uppercase());
        } else {
            out.push_str(&name);
        }
        out
    }
}

fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return (!c.is_control() && c != ' ').then_some(Key::Char(c));
    }
    if let Some(named) = NamedKey::from_name(name) {
        return Some(Key::Named(named));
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
    fn serde_round_trip() {
        let chord: Chord = serde_json::from_str("\"Ctrl+Alt+C\"").unwrap();
        assert_eq!(serde_json::to_string(&chord).unwrap(), "\"ctrl+alt+c\"");
    }
}
