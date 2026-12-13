//! Keyboard layout knowledge: which key (and level) produces which keysym.
//!
//! A [`Layout`] is compiled once from an XKB keymap string and then reduced
//! to plain lookup tables, so it is `Send` and needs no live libxkbcommon
//! objects afterwards.

use std::collections::HashMap;

use xkbcommon::xkb;

use crate::error::{Error, Result};
use crate::hotkeys_common::ModRole;
use crate::keys::{Key, Modifiers};

/// Where a keysym lives in a layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPosition {
    /// XKB keycode (evdev code + 8).
    pub keycode: u32,
    /// Layout (group) index the symbol is found in.
    pub group: u32,
    /// XKB real-modifier mask that selects the symbol's level (0 for level 1).
    pub level_mods: u32,
}

impl KeyPosition {
    /// The evdev key code (`keycode - 8`).
    pub fn evdev(&self) -> u32 {
        self.keycode.saturating_sub(8)
    }
}

/// XKB modifier bit masks of a keymap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModMasks {
    /// `Shift`
    pub shift: u32,
    /// `Lock` (Caps Lock)
    pub lock: u32,
    /// `Control`
    pub ctrl: u32,
    /// `Mod1` (Alt)
    pub alt: u32,
    /// `Mod4` (Super)
    pub logo: u32,
}

impl ModMasks {
    /// Translates crate modifiers into this keymap's XKB mask.
    pub fn mask(&self, mods: Modifiers) -> u32 {
        let mut mask = 0;
        for (m, bit) in [
            (Modifiers::CTRL, self.ctrl),
            (Modifiers::ALT, self.alt),
            (Modifiers::SHIFT, self.shift),
            (Modifiers::SUPER, self.logo),
        ] {
            if mods.contains(m) {
                mask |= bit;
            }
        }
        mask
    }
}

/// A compiled keyboard layout reduced to lookup tables.
#[derive(Clone, Debug)]
pub struct Layout {
    keymap_text: String,
    positions: HashMap<u32, KeyPosition>,
    masks: ModMasks,
    /// What each key does as a modifier in this layout, by evdev code: `None` for a key that
    /// types or does something else (Caps Lock made Control, Alt and Super swapped, AltGr).
    modifier_roles: Vec<(u16, Option<ModRole>)>,
}

fn context() -> xkb::Context {
    xkb::Context::new(xkb::CONTEXT_NO_FLAGS)
}

/// The other case of a letter, when it is one character that turns back into `c`: `ß`
/// (upper case "SS") or a dotless `ı` (upper case `I`, which lowers to `i`) have none, so
/// a hotkey on them is not quietly put on another key.
fn other_case<I: Iterator<Item = char>>(c: char, change: impl Fn(char) -> I) -> Option<char> {
    let mut it = change(c);
    let (one, more) = (it.next()?, it.next());
    let back: String = if one.is_lowercase() { one.to_uppercase().collect() } else { one.to_lowercase().collect() };
    (more.is_none() && one != c && back == c.to_string()).then_some(one)
}

impl Layout {
    /// Compiles an XKB keymap in text format (as sent by `wl_keyboard.keymap`).
    pub fn from_keymap_string(text: &str) -> Result<Layout> {
        let text = text.trim_end_matches('\0').to_string();
        let keymap = xkb::Keymap::new_from_string(
            &context(),
            text.clone(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| Error::Parse("libxkbcommon rejected the keymap".into()))?;
        Ok(Self::from_keymap(&keymap, text))
    }

    /// Compiles the system's plain US layout (used when the seat keymap is unknown).
    pub fn us() -> Result<Layout> {
        Self::named("us", "")
    }

    /// Compiles a layout from the system's XKB database by name, e.g.
    /// `("fr", "")` or `("us", "dvorak")`. For users whose seat layout cannot
    /// be read (X11 sessions) and who do not type on US QWERTY.
    pub fn named(layout: &str, variant: &str) -> Result<Layout> {
        let keymap = xkb::Keymap::new_from_names(
            &context(),
            "evdev",
            "pc105",
            layout,
            variant,
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .ok_or_else(|| {
            Error::unsupported(
                format!("XKB layout `{layout}` `{variant}`"),
                "libxkbcommon could not compile it; check the name against \
                 `localectl list-x11-keymap-layouts` and install xkeyboard-config",
            )
        })?;
        let text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        Ok(Self::from_keymap(&keymap, text))
    }

    /// A throw-away keymap whose keys produce exactly `chars` (one key each,
    /// first level). Used to type text the user's layout cannot produce.
    pub fn for_text(chars: &[char]) -> Result<Layout> {
        let mut keycodes = String::new();
        let mut symbols = String::new();
        for (i, c) in chars.iter().enumerate() {
            let name = match c {
                '\n' | '\r' => "Return".to_string(),
                '\t' => "Tab".to_string(),
                _ => {
                    let sym = xkb::utf32_to_keysym(u32::from(*c));
                    let name = xkb::keysym_get_name(sym);
                    if sym.raw() == 0 || name.is_empty() {
                        return Err(Error::Unmappable(format!("{c:?}")));
                    }
                    name
                }
            };
            keycodes.push_str(&format!("<K{i}> = {};\n", i + 9));
            symbols.push_str(&format!("key <K{i}> {{ [ {name} ] }};\n"));
        }
        let text = format!(
            "xkb_keymap {{\n\
             xkb_keycodes \"sextant\" {{\nminimum = 8;\nmaximum = {max};\n{keycodes}}};\n\
             xkb_types \"sextant\" {{ include \"complete\" }};\n\
             xkb_compatibility \"sextant\" {{ include \"complete\" }};\n\
             xkb_symbols \"sextant\" {{\n{symbols}}};\n}};\n",
            max = chars.len() + 9,
        );
        Self::from_keymap_string(&text)
    }

    fn from_keymap(keymap: &xkb::Keymap, keymap_text: String) -> Layout {
        let index = |name: &str| {
            let idx = keymap.mod_get_index(name);
            if idx == xkb::MOD_INVALID {
                0
            } else {
                1u32 << idx
            }
        };
        let masks = ModMasks {
            shift: index(xkb::MOD_NAME_SHIFT),
            lock: index(xkb::MOD_NAME_CAPS),
            ctrl: index(xkb::MOD_NAME_CTRL),
            alt: index(xkb::MOD_NAME_ALT),
            logo: index(xkb::MOD_NAME_LOGO),
        };
        // Level-selecting modifiers we refuse: they would turn text into shortcuts.
        let forbidden = masks.ctrl | masks.alt | masks.logo | masks.lock;

        let mut positions: HashMap<u32, (KeyPosition, (u32, u32))> = HashMap::new();
        let (min, max) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
        for raw in min..=max {
            let keycode = xkb::Keycode::new(raw);
            for group in 0..keymap.num_layouts_for_key(keycode) {
                for level in 0..keymap.num_levels_for_key(keycode, group) {
                    let syms = keymap.key_get_syms_by_level(keycode, group, level);
                    let [sym] = syms else { continue };
                    let mut level_masks = [0u32; 16];
                    let count =
                        keymap.key_get_mods_for_level(keycode, group, level, &mut level_masks);
                    let Some(level_mods) = level_masks[..count.min(level_masks.len())]
                        .iter()
                        .copied()
                        .filter(|mask| mask & forbidden == 0)
                        .min_by_key(|mask| mask.count_ones())
                    else {
                        continue;
                    };
                    // Prefer the first group, then the fewest level modifiers, then the lowest keycode.
                    let rank = (group, level_mods.count_ones());
                    let candidate = KeyPosition {
                        keycode: raw,
                        group,
                        level_mods,
                    };
                    match positions.get(&sym.raw()) {
                        Some((_, best)) if *best <= rank => {}
                        _ => {
                            positions.insert(sym.raw(), (candidate, rank));
                        }
                    }
                }
            }
        }
        // What a key is as a modifier is what pressing it alone sets: Caps Lock made Control
        // keeps its keysym and only sets Control, a German AltGr sets the level-three modifier.
        let other = !(masks.shift | masks.lock | masks.ctrl | masks.alt | masks.logo | index(xkb::MOD_NAME_NUM));
        let mut modifier_roles = Vec::new();
        for raw in min.max(8)..=max.min(u32::from(u16::MAX) + 8) {
            let keycode = xkb::Keycode::new(raw);
            if keymap.num_layouts_for_key(keycode) == 0 {
                continue;
            }
            let mut state = xkb::State::new(keymap);
            state.update_key(keycode, xkb::KeyDirection::Down);
            let set = state.serialize_mods(xkb::STATE_MODS_DEPRESSED);
            let role = [(masks.ctrl, Modifiers::CTRL), (masks.alt, Modifiers::ALT), (masks.shift, Modifiers::SHIFT), (masks.logo, Modifiers::SUPER)]
                .into_iter()
                .find(|(mask, _)| *mask != 0 && set & mask != 0)
                .map(|(_, m)| ModRole::Mod(m))
                .or((set & other != 0).then_some(ModRole::Level3));
            modifier_roles.push(((raw - 8) as u16, role));
        }
        Layout {
            keymap_text,
            positions: positions
                .into_iter()
                .map(|(sym, (pos, _))| (sym, pos))
                .collect(),
            masks,
            modifier_roles,
        }
    }

    /// What each key does as a modifier here, by evdev code (see [`ModRole`]); `None` for a
    /// key that is no modifier in this layout. Keys the layout does not have are not listed.
    pub(crate) fn modifier_roles(&self) -> &[(u16, Option<ModRole>)] {
        &self.modifier_roles
    }

    /// A layout from the system's XKB database with XKB options (`caps:ctrl_modifier`).
    #[cfg(test)]
    pub(crate) fn with_options(layout: &str, variant: &str, options: &str) -> Result<Layout> {
        let keymap = xkb::Keymap::new_from_names(&context(), "evdev", "pc105", layout, variant, Some(options.to_string()), xkb::KEYMAP_COMPILE_NO_FLAGS)
            .ok_or_else(|| Error::Parse(format!("cannot compile {layout} {variant} {options}")))?;
        let text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
        Ok(Self::from_keymap(&keymap, text))
    }

    /// The keymap in XKB text format, ready to upload to a virtual keyboard.
    pub fn keymap_text(&self) -> &str {
        &self.keymap_text
    }

    /// The keymap's modifier masks.
    pub fn masks(&self) -> ModMasks {
        self.masks
    }

    /// Finds the key producing the keysym with the given XKB name.
    pub fn find_keysym_name(&self, name: &str) -> Option<KeyPosition> {
        let sym = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
        (sym.raw() != 0)
            .then(|| self.positions.get(&sym.raw()).copied())
            .flatten()
    }

    /// Finds the key producing a character (`\n` and `\t` map to Return and Tab).
    pub fn find_char(&self, c: char) -> Option<KeyPosition> {
        match c {
            '\n' | '\r' => self.find_keysym_name("Return"),
            '\t' => self.find_keysym_name("Tab"),
            _ => {
                let sym = xkb::utf32_to_keysym(u32::from(c));
                (sym.raw() != 0)
                    .then(|| self.positions.get(&sym.raw()).copied())
                    .flatten()
            }
        }
    }

    /// Finds the key for a chord key. Letters are matched case-insensitively.
    ///
    /// Numpad keys resolve to their fixed physical position without level
    /// modifiers: their keysyms sit behind Num Lock, and pressing Shift to
    /// reach `KP_1` would turn the key into `KP_End`. Mouse buttons are not
    /// keyboard keys and are never found.
    pub fn find_key(&self, key: Key) -> Option<KeyPosition> {
        match key {
            Key::Mouse(_) => None,
            Key::Named(named) if named.is_numpad() => Some(KeyPosition {
                keycode: u32::from(named.evdev_code()) + 8,
                group: 0,
                level_mods: 0,
            }),
            Key::Named(named) => self.find_keysym_name(&named.keysym_name()),
            Key::Char(c) => self
                .find_char(c)
                .or_else(|| other_case(c, char::to_lowercase).and_then(|l| self.find_char(l)))
                .or_else(|| other_case(c, char::to_uppercase).and_then(|u| self.find_char(u))),
        }
    }

    /// Like [`find_key`](Self::find_key), but falls back to the key's US
    /// QWERTY position when the layout has no such symbol (`ctrl+c` on a
    /// Cyrillic-only layout). Games and Wine identify shortcut keys by
    /// position, so the physical key is the right substitute.
    pub fn find_key_or_us_position(&self, key: Key) -> Option<KeyPosition> {
        if key.is_mouse() {
            return None;
        }
        self.find_key(key).or_else(|| {
            let (code, shift) = key.evdev_us()?;
            (!shift).then_some(KeyPosition {
                keycode: u32::from(code) + 8,
                group: 0,
                level_mods: 0,
            })
        })
    }

    /// Whether this looks like a real keyboard's keymap rather than the
    /// throw-away keymap of some other tool's virtual keyboard (which the
    /// seat reports while that keyboard was the last one used).
    pub fn is_complete(&self) -> bool {
        ["Return", "Escape", "Control_L", "Shift_L", "Alt_L", "Left"]
            .iter()
            .all(|name| self.find_keysym_name(name).is_some())
    }

    /// The evdev code of the key to press for a single modifier: the first key the layout
    /// gives it (with Ctrl and Caps Lock swapped, where Caps Lock is printed), else the US one.
    pub fn modifier_evdev(&self, modifier: Modifiers) -> u32 {
        self.modifier_keycodes(modifier).first().and_then(|k| k.checked_sub(8)).unwrap_or_else(|| u32::from(modifier.evdev_codes()[0]))
    }

    /// Keycodes of the left and right keys for a single modifier, where present.
    pub fn modifier_keycodes(&self, modifier: Modifiers) -> Vec<u32> {
        modifier
            .keysym_names()
            .iter()
            .filter_map(|name| self.find_keysym_name(name))
            .map(|pos| pos.keycode)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::NamedKey;

    #[test]
    fn a_letter_without_a_true_other_case_is_not_put_on_another_key() {
        let Ok(us) = Layout::us() else {
            eprintln!("skipping: no xkeyboard-config data");
            return;
        };
        assert_eq!(us.find_key(Key::Char('A')).map(|p| p.keycode), us.find_key(Key::Char('a')).map(|p| p.keycode));
        for c in ['ß', 'ı', 'ﬁ', 'ſ', 'ǰ'] {
            assert_eq!(us.find_key(Key::Char(c)), None, "{c}");
        }
        assert_eq!((other_case('É', char::to_lowercase), other_case('é', char::to_uppercase)), (Some('é'), Some('É')));
    }

    #[test]
    fn a_moved_modifier_is_pressed_where_the_layout_puts_it() {
        let Ok(us) = Layout::us() else {
            eprintln!("skipping: no xkeyboard-config data");
            return;
        };
        assert_eq!([Modifiers::CTRL, Modifiers::ALT, Modifiers::SHIFT, Modifiers::SUPER].map(|m| us.modifier_evdev(m)), [29, 56, 42, 125]);
        let compile = |options: &str| {
            let keymap = xkb::Keymap::new_from_names(&context(), "evdev", "pc105", "us", "", Some(options.to_owned()), xkb::KEYMAP_COMPILE_NO_FLAGS).expect("keymap");
            let text = keymap.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1);
            Layout::from_keymap(&keymap, text)
        };
        // Ctrl where Caps Lock is printed: pressing evdev 29 would toggle Caps Lock.
        assert_eq!(compile("ctrl:swapcaps").modifier_evdev(Modifiers::CTRL), 58);
        assert_eq!(compile("altwin:swap_alt_win").modifier_evdev(Modifiers::ALT), 125);
    }

    #[test]
    fn us_layout_matches_evdev_table() {
        let Ok(layout) = Layout::us() else {
            eprintln!("skipping: no xkeyboard-config data");
            return;
        };
        for c in "abcxyz0123456789-=[];',./\\`".chars() {
            let pos = layout
                .find_char(c)
                .unwrap_or_else(|| panic!("no key for {c}"));
            assert_eq!(pos.level_mods, 0, "{c}");
            assert_eq!(
                Some((pos.evdev() as u16, false)),
                Key::Char(c).evdev_us(),
                "{c}"
            );
        }
        for c in "ABC!@#?{}|~\"".chars() {
            let pos = layout
                .find_char(c)
                .unwrap_or_else(|| panic!("no key for {c}"));
            assert_eq!(pos.level_mods, layout.masks().shift, "{c}");
            assert_eq!(
                Some((pos.evdev() as u16, true)),
                Key::Char(c).evdev_us(),
                "{c}"
            );
        }
        assert_eq!(
            layout
                .find_key(Key::Named(NamedKey::Enter))
                .unwrap()
                .evdev(),
            28
        );
        assert_eq!(
            layout.find_key(Key::Named(NamedKey::Left)).unwrap().evdev(),
            105
        );
        assert_eq!(
            layout.find_key(Key::Named(NamedKey::F(5))).unwrap().evdev(),
            63
        );
        assert_eq!(
            layout.modifier_keycodes(Modifiers::CTRL),
            vec![29 + 8, 97 + 8]
        );
        assert_eq!(
            layout.masks().mask(Modifiers::CTRL | Modifiers::SHIFT),
            0b101
        );
        assert!(layout.find_char('é').is_none());
        assert!(layout.is_complete());
        // Round trip through the text form.
        let again = Layout::from_keymap_string(layout.keymap_text()).unwrap();
        assert_eq!(again.find_char('c'), layout.find_char('c'));
    }

    #[test]
    fn text_keymap_contains_requested_characters() {
        let chars = ['é', '😀', 'a', 'Ж'];
        let Ok(layout) = Layout::for_text(&chars) else {
            eprintln!("skipping: no xkeyboard-config data");
            return;
        };
        for (i, c) in chars.iter().enumerate() {
            let pos = layout.find_char(*c).unwrap();
            assert_eq!(pos.keycode, i as u32 + 9);
            assert_eq!(pos.level_mods, 0);
        }
        // Such a keymap must never be mistaken for the user's layout...
        assert!(!layout.is_complete());
        // ...and shortcut keys missing from a layout fall back to their US position.
        assert_eq!(layout.find_key(Key::Char('c')), None);
        assert_eq!(
            layout
                .find_key_or_us_position(Key::Char('c'))
                .unwrap()
                .evdev(),
            46
        );
        assert_eq!(layout.find_key_or_us_position(Key::Char('?')), None);
        // Numpad keys are positional on every layout; mouse buttons are not keys.
        let kp1 = layout.find_key(Key::Named(NamedKey::Numpad(1))).unwrap();
        assert_eq!((kp1.evdev(), kp1.level_mods), (79, 0));
        assert_eq!(
            layout.find_key_or_us_position(Key::Mouse(crate::keys::MouseButton::Back)),
            None
        );
    }

    #[test]
    fn rejects_garbage_keymap() {
        assert!(Layout::from_keymap_string("not a keymap").is_err());
    }
}
