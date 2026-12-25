//! Item text copied from a game client in another language, put into English before
//! [`crate::parse_item`] reads it.
//!
//! Everything comes from the game's own text, in two parts:
//!
//! * the words the item text is built from ("Seltenheit: ", "Verderbt", "Gegenstandsstufe: "), which
//!   ship with Sextant in `locale/client_strings.tsv` (`tools/gen_locale_strings.py` makes it from
//!   Awakened PoE Trade and Exiled Exchange 2, both made from the game's `ClientStrings`)
//! * the names of base types and uniques and the texts of modifiers, in a [`LocaleTable`] downloaded
//!   once per language (`sextant_net::locale`): RePoE's exports of the game files for Path of Exile 1,
//!   and Exiled Exchange 2's for Path of Exile 2
//!
//! Nothing is guessed. Every line that can change a price (the item class, rarity, names, item level,
//! quality, sockets, defences, damage, modifiers, corruption...) must be found in those tables, and
//! the numbers of every line put into English must be the same numbers as in the original; otherwise
//! [`translate`] fails and names the lines it could not read. What the parser only shows and never
//! prices is left out when the tables do not know it, and listed in [`Translation::left_out`]:
//! flavour and help text, the descriptions of gems and currency, the weapon type, gem tags, attribute
//! requirements and properties such as weapon range. Modifier names and tags of the advanced copy are
//! left out too: the tables have no translation for them.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::game::Game;

/// A language the game is translated into, other than English.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Language {
    German,
    French,
    Spanish,
    Portuguese,
    Russian,
    Thai,
    Korean,
    Japanese,
    TraditionalChinese,
}

impl Language {
    pub const ALL: [Language; 9] = [
        Language::German,
        Language::French,
        Language::Spanish,
        Language::Portuguese,
        Language::Russian,
        Language::Thai,
        Language::Korean,
        Language::Japanese,
        Language::TraditionalChinese,
    ];

    /// Its name in English.
    pub fn label(self) -> &'static str {
        match self {
            Language::German => "German",
            Language::French => "French",
            Language::Spanish => "Spanish",
            Language::Portuguese => "Portuguese",
            Language::Russian => "Russian",
            Language::Thai => "Thai",
            Language::Korean => "Korean",
            Language::Japanese => "Japanese",
            Language::TraditionalChinese => "Traditional Chinese",
        }
    }

    /// The code Awakened PoE Trade and Exiled Exchange 2 file it under (`de`, `cmn-Hant`).
    pub fn code(self) -> &'static str {
        match self {
            Language::German => "de",
            Language::French => "fr",
            Language::Spanish => "es",
            Language::Portuguese => "pt",
            Language::Russian => "ru",
            Language::Thai => "th",
            Language::Korean => "ko",
            Language::Japanese => "ja",
            Language::TraditionalChinese => "cmn-Hant",
        }
    }

    /// The folder RePoE exports it to (`German`, `Traditional Chinese`).
    pub fn repoe_dir(self) -> &'static str {
        self.label()
    }

    /// The language of a [`Language::code`].
    pub fn from_code(code: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|l| l.code() == code)
    }
}

// ---------------------------------------------------------------------------------------------
// The words of the item text, shipped with Sextant.

/// One value of `client_strings.tsv`.
struct Row {
    source: &'static str,
    key: &'static str,
    lang: &'static str,
    regex: bool,
    value: String,
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

static ROWS: LazyLock<Vec<Row>> = LazyLock::new(|| {
    include_str!("locale/client_strings.tsv")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .filter_map(|l| {
            let mut f = l.splitn(5, '\t');
            let (source, key, lang, kind, value) = (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
            Some(Row { source, key, lang, regex: kind == "r", value: unescape(value) })
        })
        .collect()
});

/// The sources of a game, the one to prefer first.
fn sources(game: Game) -> &'static [&'static str] {
    match game {
        Game::Poe1 => &["apt", "ee2"],
        Game::Poe2 => &["ee2"],
    }
}

/// The value of `key` in `lang` from the first source of `game` that has it: `(regex, value)`.
fn lookup(game: Game, key: &str, lang: &str) -> Option<(bool, &'static str)> {
    sources(game).iter().find_map(|src| ROWS.iter().find(|r| r.source == *src && r.key == key && r.lang == lang).map(|r| (r.regex, r.value.as_str())))
}

/// The English value of `key` of the same kind as a translation: the game's own English for it.
fn english(game: Game, key: &str, regex: bool) -> Option<&'static str> {
    sources(game).iter().find_map(|src| ROWS.iter().find(|r| r.source == *src && r.key == key && r.lang == "en" && r.regex == regex).map(|r| r.value.as_str()))
}

/// A JavaScript regular expression as Rust's `regex` reads it.
fn js_regex(source: &str) -> Option<Regex> {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('u') => {
                let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                out.push_str(&format!("\\x{{{hex}}}"));
            }
            Some('/') => out.push('/'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Regex::new(&out).ok()
}

/// An English pattern with one group (`^Superior (.*)$`, ` \(Tier (\d+)\)$`) as the text it makes,
/// with `{}` where the group goes. `None` when it is anything more complicated.
fn english_format(pattern: &str) -> Option<String> {
    let p = pattern.strip_prefix('^').unwrap_or(pattern);
    let p = p.strip_suffix('$').unwrap_or(p);
    let group = ["(.*)", "(.*?)", "(.+)", "(.+?)", "(\\d+)"].into_iter().find(|g| p.contains(g))?;
    let p = p.replacen(group, "\u{0}", 1);
    let mut out = String::new();
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push(chars.next()?),
            '\u{0}' => out.push_str("{}"),
            '(' | ')' | '[' | ']' | '*' | '+' | '?' | '|' | '^' | '$' | '.' | '{' | '}' => return None,
            c => out.push(c),
        }
    }
    Some(out)
}

const PROPERTY_KEYS: &[&str] = &[
    "ITEM_LEVEL",
    "CORPSE_LEVEL",
    "TALISMAN_TIER",
    "GEM_LEVEL",
    "STACK_SIZE",
    "SOCKETS",
    "QUALITY",
    "PHYSICAL_DAMAGE",
    "ELEMENTAL_DAMAGE",
    "LIGHTNING_DAMAGE",
    "COLD_DAMAGE",
    "FIRE_DAMAGE",
    "CRIT_CHANCE",
    "ATTACK_SPEED",
    "ARMOUR",
    "EVASION",
    "ENERGY_SHIELD",
    "RUNIC_WARD",
    "TAG_WARD",
    "BLOCK_CHANCE",
    "AREA_LEVEL",
    "MAP_TIER",
    "MAP_ITEM_QUANTITY",
    "MAP_ITEM_RARITY",
    "MAP_MONSTER_PACK_SIZE",
    "MAP_ATLAS_DROPS",
    "MAP_MORE_MAPS",
    "MAP_MORE_THREADS",
    "MAP_MORE_CURRENCY",
    "MAP_MORE_DIVINATION_CARDS",
    "MEMORY_STRANDS",
    "STORED_EXPERIENCE",
    "CHARM_SLOTS",
    "BASE_SPIRIT",
    "PRICE_NOTE",
    "WAYSTONE_TIER",
    "RELOAD_SPEED",
    "WAYSTONE_REVIVES",
    "WAYSTONE_PACK_SIZE",
    "WAYSTONE_MAGIC_MONSTERS",
    "WAYSTONE_RARE_MONSTERS",
    "WAYSTONE_DROP_CHANCE",
    "WAYSTONE_RARITY",
    "WAYSTONE_MONSTER_RARITY",
    "WAYSTONE_EFFECTIVENESS",
    "HEIST_WINGS_REVEALED",
    "HEIST_TARGET",
    "SENTINEL_CHARGE",
    "TRIAL_COUNT",
];

const LINE_KEYS: &[&str] = &[
    "CORRUPTED",
    "TWICE_CORRUPTED",
    "DOUBLE_CORRUPTED",
    "UNIDENTIFIED",
    "MIRRORED",
    "SPLIT",
    "UNMODIFIABLE",
    "FOIL_UNIQUE",
    "SANCTIFIED",
    "FRACTURED_ITEM",
    "SECTION_SYNTHESISED",
    "INFLUENCE_SHAPER",
    "INFLUENCE_ELDER",
    "INFLUENCE_CRUSADER",
    "INFLUENCE_HUNTER",
    "INFLUENCE_REDEEMER",
    "INFLUENCE_WARLORD",
    "ITEM_EATER",
    "ITEM_EXARCH",
    "CANNOT_USE_ITEM",
    "VEILED_PREFIX",
    "VEILED_SUFFIX",
];

const RARITY_KEYS: &[&str] = &["RARITY_NORMAL", "RARITY_MAGIC", "RARITY_RARE", "RARITY_UNIQUE", "RARITY_GEM", "RARITY_CURRENCY", "RARITY_DIVCARD", "RARITY_QUEST"];

/// Words of the `{ … }` lines naming where a modifier comes from.
const KIND_KEYS: &[&str] = &[
    "PREFIX_MODIFIER",
    "SUFFIX_MODIFIER",
    "CRAFTED_PREFIX",
    "CRAFTED_SUFFIX",
    "IMPLICIT_MODIFIER",
    "FRACTURED_PREFIX",
    "FRACTURED_SUFFIX",
    "RARE_ONLY_PREFIX",
    "RARE_ONLY_SUFFIX",
    "ENCHANT_MODIFIER",
    "CORRUPTED_MODIFIER",
    "CORRUPTED_IMPLICIT",
    "CRAFTED_MODIFIER",
    "FRACTURED_MODIFIER",
    "DESECRATED_MODIFIER",
    "UNIQUE_MODIFIER",
    "VAAL_UNIQUE_MODIFIER",
    "FOULBORN_MODIFIER",
    "VESTIGIAL_IMPLICIT",
];

/// Name patterns with one group, and what they say in English.
const NAME_KEYS: &[&str] = &["ITEM_SUPERIOR", "ITEM_EXCEPTIONAL", "MAP_BLIGHTED", "MAP_BLIGHT_RAVAGED", "ITEM_SYNTHESISED", "FOULBORN_NAME", "VESTIGIAL_NAME"];

const ELDRITCH_RANKS: &[&str] = &["ELDRITCH_MOD_R1", "ELDRITCH_MOD_R2", "ELDRITCH_MOD_R3", "ELDRITCH_MOD_R4", "ELDRITCH_MOD_R5", "ELDRITCH_MOD_R6"];

/// The words of one game's item text in one language, with their English.
#[derive(Debug, Default)]
struct Words {
    /// Starts of `Key: value` lines, longest first.
    prefixes: Vec<(String, String)>,
    item_class: Option<String>,
    rarity: Option<String>,
    /// Lines of their own (`Corrupted`).
    lines: HashMap<String, String>,
    rarities: HashMap<String, String>,
    /// Words of `{ … }` lines, longest first.
    kinds: Vec<(String, String)>,
    /// Name patterns and their English, `{}` for the group.
    names: Vec<(Regex, String)>,
    /// ` (Tier 16)` after a map's name.
    map_tier: Option<(Regex, String)>,
    unidentified: Option<Regex>,
    modifier_line: Option<Regex>,
    increased: Option<(Regex, String)>,
    eldritch: Vec<(Regex, &'static str)>,
    ranks: HashMap<String, String>,
    unscalable: Option<(String, String)>,
    requirements: Option<String>,
    /// `Requires: Level 52, 60 Str` (Path of Exile 2).
    requires: Option<Regex>,
}

impl Words {
    fn new(game: Game, language: Language) -> Words {
        let lang = language.code();
        let mut w = Words::default();
        let plain = |key: &str| match lookup(game, key, lang) {
            Some((false, local)) => Some((local.to_string(), english(game, key, false)?.to_string())),
            _ => None,
        };
        let pattern = |key: &str| match lookup(game, key, lang) {
            Some((true, local)) => Some((js_regex(local)?, english(game, key, true)?)),
            _ => None,
        };
        for key in PROPERTY_KEYS {
            if let Some((local, en)) = plain(key).filter(|(l, e)| is_key(l) && is_key(e)) {
                w.prefixes.push((local, en));
            }
        }
        w.prefixes.sort_by_key(|(l, _)| std::cmp::Reverse(l.chars().count()));
        w.prefixes.dedup();
        w.item_class = plain("ITEM_CLASS").map(|(l, _)| l);
        w.rarity = plain("RARITY").map(|(l, _)| l);
        for key in LINE_KEYS {
            if let Some((local, en)) = plain(key) {
                w.lines.entry(local.trim().to_string()).or_insert(en.trim().to_string());
            }
        }
        for key in RARITY_KEYS {
            if let Some((local, en)) = plain(key) {
                w.rarities.insert(local, en);
            }
        }
        for key in KIND_KEYS {
            if let Some((local, en)) = plain(key) {
                // French opens the quote of the modifier's name in the text itself (`Préfixe : «`).
                let word = local.strip_suffix('«').map_or(local.as_str(), |l| l.trim_end_matches(|c: char| c == ':' || c.is_whitespace()));
                w.kinds.push((word.to_string(), en));
            }
        }
        w.kinds.sort_by_key(|(l, _)| std::cmp::Reverse(l.chars().count()));
        for key in NAME_KEYS {
            if let Some((re, en)) = pattern(key)
                && let Some(format) = english_format(en)
            {
                w.names.push((re, format));
            }
        }
        w.map_tier = pattern("MAP_TIER").and_then(|(re, en)| Some((re, english_format(en)?)));
        w.unidentified = pattern("UNIDENTIFIED").map(|(re, _)| re);
        // The kind ends where the name starts; the French pattern lets it run on over `«`.
        w.modifier_line = match lookup(game, "MODIFIER_LINE", lang) {
            Some((true, local)) => js_regex(&local.replace(r#"(?<type>[^""#, r#"(?<type>[^"«"#)),
            _ => None,
        };
        w.increased = pattern("MODIFIER_INCREASED").and_then(|(re, en)| Some((re, english_format(en)?)));
        for (key, en) in [("EATER_IMPLICIT", "Eater of Worlds Implicit Modifier"), ("EXARCH_IMPLICIT", "Searing Exarch Implicit Modifier")] {
            if let Some((re, _)) = pattern(key) {
                w.eldritch.push((re, en));
            }
        }
        for key in ELDRITCH_RANKS {
            if let Some((local, en)) = plain(key) {
                w.ranks.insert(local, en);
            }
        }
        w.unscalable = plain("UNSCALABLE_VALUE");
        w.requirements = plain("REQUIREMENTS").map(|(l, _)| l.trim().trim_end_matches([':', '：']).to_string());
        w.requires = pattern("REQUIRES_LINE").map(|(re, _)| re);
        w
    }

    /// `Key: value` in English, when the key is known.
    fn property(&self, line: &str) -> Option<String> {
        self.prefixes.iter().find_map(|(local, en)| line.strip_prefix(local.as_str()).map(|value| format!("{en}{value}")))
    }
}

fn is_key(s: &str) -> bool {
    s.ends_with(": ") || s.ends_with(':') || s.ends_with('：')
}

/// The start of a copied item's first lines in every language: `Item Class: ` and `Rarity: `.
static HEADERS: LazyLock<Vec<(String, Language)>> = LazyLock::new(|| {
    let english: HashSet<&str> = ROWS.iter().filter(|r| r.lang == "en").map(|r| r.value.as_str()).collect();
    let mut out: Vec<(String, Language)> = Vec::new();
    for r in ROWS.iter().filter(|r| !r.regex && (r.key == "ITEM_CLASS" || r.key == "RARITY")) {
        let Some(lang) = Language::from_code(r.lang) else { continue };
        if english.contains(r.value.as_str()) || out.iter().any(|(v, l)| *v == r.value && *l == lang) {
            continue;
        }
        out.push((r.value.clone(), lang));
    }
    out.sort_by_key(|(v, _)| std::cmp::Reverse(v.chars().count()));
    out
});

/// The language of a copied item, from its first lines. `None` for English text and for text that is
/// no item at all.
pub fn detect(text: &str) -> Option<Language> {
    let lines = text.lines().map(|l| l.trim_start_matches('\u{feff}').trim()).filter(|l| !l.is_empty()).take(3);
    for line in lines {
        if line.starts_with("Item Class: ") {
            return None;
        }
        if let Some((_, lang)) = HEADERS.iter().find(|(v, _)| line.starts_with(v.as_str())) {
            return Some(*lang);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Texts of modifiers.

/// A sign the text itself writes before a value (`+{0}`, `-{0} seconds`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    None,
    Plus,
    Minus,
}

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Lit(String),
    /// The value with this index, and the sign the text puts before it.
    Arg(usize, Sign),
}

/// A template with `{0}`, `{1}` for its values.
fn parts(template: &str) -> Vec<Part> {
    static ARG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{(\d+)\}").expect("regex"));
    let mut out = Vec::new();
    let mut at = 0;
    for m in ARG.captures_iter(template) {
        let whole = m.get(0).expect("match");
        let mut lit = template[at..whole.start()].to_string();
        let sign = match lit.chars().last() {
            Some('+') => Sign::Plus,
            Some('-') => Sign::Minus,
            _ => Sign::None,
        };
        if sign != Sign::None {
            lit.pop();
        }
        if !lit.is_empty() {
            out.push(Part::Lit(lit));
        }
        out.push(Part::Arg(m[1].parse().unwrap_or(0), sign));
        at = whole.end();
    }
    if at < template.len() {
        out.push(Part::Lit(template[at..].to_string()));
    }
    out
}

/// A number of a line: its text as written (`+12`, `1.5`) and the range of the advanced copy after it.
#[derive(Clone, Debug, PartialEq)]
struct Num {
    raw: String,
    range: Option<String>,
}

/// What a slot of a template's numbers holds.
#[derive(Clone, Debug, PartialEq)]
enum Slot {
    Arg(usize),
    /// A number that is part of the wording ("for 4 seconds").
    Fixed(f64),
}

fn is_number_start(prev: Option<char>, c: char, next: Option<char>) -> bool {
    c.is_ascii_digit() || ((c == '+' || c == '-') && next.is_some_and(|n| n.is_ascii_digit()) && !prev.is_some_and(|p| p.is_alphanumeric()))
}

/// A line as a key with `#` for every number, and its numbers.
fn tokenize(text: &str) -> (String, Vec<Num>) {
    let chars: Vec<char> = text.chars().collect();
    let mut key = String::with_capacity(text.len());
    let mut nums = Vec::new();
    let mut i = 0;
    let mut space = false;
    while i < chars.len() {
        let c = chars[i];
        if is_number_start(i.checked_sub(1).map(|p| chars[p]), c, chars.get(i + 1).copied()) {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || (chars[i] == '.' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit()))) {
                i += 1;
            }
            let raw: String = chars[start..i].iter().collect();
            // `45(40-50)`: the range of the advanced copy.
            let mut range = None;
            if chars.get(i) == Some(&'(')
                && let Some(len) = chars[i + 1..].iter().position(|c| *c == ')')
            {
                let inner: String = chars[i + 1..i + 1 + len].iter().collect();
                if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')) && inner.chars().any(|c| c.is_ascii_digit()) {
                    range = Some(inner);
                    i += len + 2;
                }
            }
            nums.push(Num { raw, range });
            key.push('#');
            space = false;
            continue;
        }
        if c.is_whitespace() && c != '\n' {
            if !space {
                key.push(' ');
            }
            space = true;
        } else {
            key.extend(c.to_lowercase());
            space = false;
        }
        i += 1;
    }
    (key.trim().to_string(), nums)
}

/// A template's key, as [`tokenize`] makes it of a line it fits, and what its numbers are.
fn template_key(parts: &[Part]) -> (String, Vec<Slot>) {
    let mut key = String::new();
    let mut slots = Vec::new();
    for part in parts {
        match part {
            Part::Lit(text) => {
                let (k, nums) = tokenize(text);
                // Keep the spaces at the ends, which `tokenize` trims.
                if text.starts_with(char::is_whitespace) && !key.ends_with(' ') && !key.is_empty() {
                    key.push(' ');
                }
                key.push_str(&k);
                if text.ends_with(char::is_whitespace) && !k.is_empty() {
                    key.push(' ');
                }
                slots.extend(nums.iter().filter_map(|n| n.raw.parse().ok()).map(Slot::Fixed));
            }
            Part::Arg(i, _) => {
                key.push('#');
                slots.push(Slot::Arg(*i));
            }
        }
    }
    let key = key.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").replace(" \n ", "\n").replace(" \n", "\n").replace("\n ", "\n");
    (key, slots)
}

/// The bounds a value must be within for a text to be the one the game shows (`1` for
/// "1 Socket", `2` and up for "2 Sockets").
pub type Bounds = Option<(Option<f64>, Option<f64>)>;

/// One text of a modifier in the language, and the same text in English.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatPair {
    pub local: String,
    pub english: String,
    /// The bounds of each value, by its index; none where the game changes the value before it
    /// shows it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<Bounds>,
}

struct Compiled {
    slots: Vec<Slot>,
    /// The signs the language's text writes before its values.
    signs: HashMap<usize, Sign>,
    english: Vec<Part>,
    when: Vec<Bounds>,
}

/// What a text makes of a line.
struct Rendered {
    text: String,
    /// How many values carry the sign the text writes before them.
    signs: usize,
    /// The values are within the text's bounds.
    fits: bool,
}

impl Compiled {
    fn new(pair: &StatPair) -> Option<(String, Compiled)> {
        let local = parts(&pair.local);
        let (key, slots) = template_key(&local);
        if key.is_empty() || !key.chars().any(char::is_alphabetic) {
            return None;
        }
        let signs = local.iter().filter_map(|p| if let Part::Arg(i, s) = p { Some((*i, *s)) } else { None }).collect();
        Some((key, Compiled { slots, signs, english: parts(&pair.english), when: pair.when.clone() }))
    }

    /// The English text for the numbers of a line, if they fit.
    fn render(&self, nums: &[Num]) -> Option<Rendered> {
        if nums.len() != self.slots.len() {
            return None;
        }
        let mut args: HashMap<usize, &Num> = HashMap::new();
        for (slot, num) in self.slots.iter().zip(nums) {
            match slot {
                Slot::Fixed(v) => {
                    if num.raw.parse::<f64>().ok() != Some(*v) || num.range.is_some() {
                        return None;
                    }
                }
                Slot::Arg(i) => {
                    if args.insert(*i, num).is_some_and(|before| before.raw != num.raw) {
                        return None;
                    }
                }
            }
        }
        // Each value as the game holds it: a sign the text writes is not part of it.
        let mut values: HashMap<usize, String> = HashMap::new();
        let mut signs = 0;
        for (i, num) in &args {
            let written = self.signs.get(i).copied().unwrap_or(Sign::None);
            let value = match written {
                Sign::None => num.raw.clone(),
                Sign::Plus | Sign::Minus => {
                    if num.raw.starts_with(if written == Sign::Plus { '+' } else { '-' }) {
                        signs += 1;
                    }
                    num.raw.trim_start_matches(['+', '-']).to_string()
                }
            };
            values.insert(*i, value);
        }
        let fits = args.keys().all(|i| match self.when.get(*i).copied().flatten() {
            Some((min, max)) => {
                let v: f64 = values[i].parse().unwrap_or(f64::NAN);
                min.is_none_or(|m| v >= m) && max.is_none_or(|m| v <= m)
            }
            None => true,
        });
        let mut text = String::new();
        let mut said: HashSet<usize> = HashSet::new();
        for part in &self.english {
            match part {
                Part::Lit(lit) => text.push_str(lit),
                Part::Arg(i, sign) => {
                    let value = values.get(i)?;
                    match sign {
                        Sign::Plus if !value.starts_with(['+', '-']) => text.push('+'),
                        Sign::Minus => text.push('-'),
                        _ => {}
                    }
                    text.push_str(if *sign == Sign::Minus { value.trim_start_matches('-') } else { value });
                    if let Some(range) = &args[i].range {
                        text.push_str(&format!("({range})"));
                    }
                    said.insert(*i);
                }
            }
        }
        // Every value of the line must be said in English too.
        if args.keys().any(|i| !said.contains(i)) {
            return None;
        }
        Some(Rendered { text, signs, fits })
    }
}

/// The one English text of several the line could be: those that read its signs as the text writes
/// them first, then those within their bounds. `None` when they still say different things.
fn choose(mut all: Vec<Rendered>) -> Option<String> {
    let best = all.iter().map(|r| r.signs).max()?;
    all.retain(|r| r.signs == best);
    let distinct = |all: &[Rendered]| all.iter().map(|r| r.text.as_str()).collect::<HashSet<_>>().len();
    if distinct(&all) > 1 && all.iter().any(|r| r.fits) {
        all.retain(|r| r.fits);
    }
    (distinct(&all) == 1).then(|| all.swap_remove(0).text)
}

// ---------------------------------------------------------------------------------------------
// The downloaded table.

/// Version of [`LocaleTable`]'s stored form; a copy of another one is built again.
const FORMAT: u32 = 1;

/// The names and modifier texts of one game in one language, with their English. Built by
/// [`LocaleTableBuilder`] from documents `sextant_net::locale` downloads.
#[derive(Serialize, Deserialize)]
pub struct LocaleTable {
    format: u32,
    game: Game,
    language: Language,
    /// Base types, gems, currency, cards: the language's name and the English one.
    bases: Vec<(String, String)>,
    /// Unique items.
    uniques: Vec<(String, String)>,
    /// English base type → the English item class (`Rings`).
    classes: Vec<(String, String)>,
    stats: Vec<StatPair>,
    #[serde(skip)]
    index: Option<Index>,
}

struct Index {
    words: Words,
    bases: HashMap<String, Vec<String>>,
    uniques: HashMap<String, Vec<String>>,
    classes: HashMap<String, String>,
    /// Local base names, longest first, for finding one inside a magic item's name.
    by_length: Vec<(String, String)>,
    stats: HashMap<String, Vec<Compiled>>,
    /// The most lines a text takes.
    max_lines: usize,
}

impl std::fmt::Debug for LocaleTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocaleTable")
            .field("game", &self.game)
            .field("language", &self.language)
            .field("bases", &self.bases.len())
            .field("uniques", &self.uniques.len())
            .field("stats", &self.stats.len())
            .finish()
    }
}

/// A [`LocaleTable`] could not be built or read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleError(pub String);

impl std::fmt::Display for LocaleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LocaleError {}

fn multimap(pairs: &[(String, String)]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for (local, en) in pairs {
        let list = map.entry(local.clone()).or_default();
        if !list.contains(en) {
            list.push(en.clone());
        }
    }
    map
}

impl LocaleTable {
    /// Game the table is for.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Language the table is for.
    pub fn language(&self) -> Language {
        self.language
    }

    /// How many texts of modifiers it holds.
    pub fn stat_count(&self) -> usize {
        self.stats.len()
    }

    /// `true` when it was stored by an older version of Sextant and must be built again.
    pub fn is_outdated(&self) -> bool {
        self.format != FORMAT
    }

    /// The stored form.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a table serialises")
    }

    /// A table from its stored form, ready for [`translate`].
    pub fn from_json(json: &str) -> Result<LocaleTable, LocaleError> {
        let mut table: LocaleTable = serde_json::from_str(json).map_err(|e| LocaleError(format!("locale table: {e}")))?;
        table.build_index();
        Ok(table)
    }

    fn build_index(&mut self) {
        let mut stats: HashMap<String, Vec<Compiled>> = HashMap::new();
        let mut max_lines = 1;
        for pair in &self.stats {
            let Some((key, compiled)) = Compiled::new(pair) else { continue };
            max_lines = max_lines.max(key.matches('\n').count() + 1);
            stats.entry(key).or_default().push(compiled);
        }
        let mut by_length: Vec<(String, String)> = self.bases.iter().filter(|(l, _)| l.chars().count() >= 2).cloned().collect();
        by_length.sort_by_key(|(l, _)| std::cmp::Reverse(l.chars().count()));
        self.index = Some(Index {
            words: Words::new(self.game, self.language),
            bases: multimap(&self.bases),
            uniques: multimap(&self.uniques),
            classes: self.classes.iter().cloned().collect(),
            by_length,
            stats,
            max_lines,
        });
    }

    fn index(&self) -> &Index {
        self.index.as_ref().expect("a table is indexed when it is made")
    }
}

/// Builds a [`LocaleTable`] from the documents it is made from. Each `add_` takes the English
/// document and the same document in the language.
pub struct LocaleTableBuilder {
    table: LocaleTable,
    seen: HashSet<String>,
}

fn json(doc: &str, what: &str) -> Result<Value, LocaleError> {
    serde_json::from_str(doc).map_err(|e| LocaleError(format!("{what}: {e}")))
}

fn ndjson(doc: &str, what: &str) -> Result<Vec<Value>, LocaleError> {
    doc.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).map_err(|e| LocaleError(format!("{what}: {e}")))).collect()
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

impl LocaleTableBuilder {
    pub fn new(game: Game, language: Language) -> Self {
        let table = LocaleTable { format: FORMAT, game, language, bases: Vec::new(), uniques: Vec::new(), classes: Vec::new(), stats: Vec::new(), index: None };
        Self { table, seen: HashSet::new() }
    }

    fn stat(&mut self, local: String, english: String, when: Vec<Bounds>) {
        let (local, english) = (strip_markup(&local), strip_markup(&english));
        let pair = StatPair { local, english, when };
        if self.seen.insert(format!("{}\u{1}{}\u{1}{:?}", pair.local, pair.english, pair.when)) {
            self.table.stats.push(pair);
        }
    }

    /// RePoE's `item_classes` and `base_items` in English: the item class of every base type.
    pub fn add_classes(&mut self, item_classes: &str, base_items: &str) -> Result<usize, LocaleError> {
        let classes = json(item_classes, "item_classes")?;
        let bases = json(base_items, "base_items")?;
        let (Some(classes), Some(bases)) = (classes.as_object(), bases.as_object()) else {
            return Err(LocaleError("item_classes or base_items: not an object".into()));
        };
        let mut seen: HashMap<String, String> = HashMap::new();
        for (_, base) in released_first_with_ids(bases) {
            let (Some(name), Some(class)) = (text(base, "name"), text(base, "item_class")) else { continue };
            let Some(class_name) = classes.get(&class).and_then(|c| text(c, "name")) else { continue };
            seen.entry(name).or_insert(class_name);
        }
        let n = seen.len();
        self.table.classes.extend(seen);
        Ok(n)
    }

    /// RePoE's `base_items` (Path of Exile 1): the names of base types, gems, currency and cards.
    pub fn add_repoe_bases(&mut self, english: &str, local: &str) -> Result<usize, LocaleError> {
        let en = json(english, "base_items")?;
        let lo = json(local, "base_items")?;
        let (Some(en), Some(lo)) = (en.as_object(), lo.as_object()) else {
            return Err(LocaleError("base_items: not an object".into()));
        };
        let mut n = 0;
        let mut taken: HashSet<String> = HashSet::new();
        for (id, base) in released_first_with_ids(lo) {
            let (Some(local_name), Some(en_name)) = (text(base, "name"), en.get(id).and_then(|b| text(b, "name"))) else { continue };
            // A name an unreleased item shares with a released one is the released one's.
            if !taken.insert(local_name.clone()) && !released(base) {
                continue;
            }
            self.table.bases.push((local_name, en_name));
            n += 1;
        }
        Ok(n)
    }

    /// RePoE's `uniques` (Path of Exile 1): the names of unique items.
    pub fn add_repoe_uniques(&mut self, english: &str, local: &str) -> Result<usize, LocaleError> {
        let en = json(english, "uniques")?;
        let lo = json(local, "uniques")?;
        let (Some(en), Some(lo)) = (en.as_object(), lo.as_object()) else {
            return Err(LocaleError("uniques: not an object".into()));
        };
        let mut n = 0;
        for (id, unique) in lo {
            let Some(local_name) = text(unique, "name") else { continue };
            let Some(en_name) = en.get(id).and_then(|u| text(u, "name")).or_else(|| text(unique, "id")) else { continue };
            self.table.uniques.push((local_name, en_name));
            n += 1;
        }
        Ok(n)
    }

    /// RePoE's `stat_translations` (Path of Exile 1): the texts of modifiers. The entries of both
    /// documents are of the same stats in the same order; an entry whose stats or variants differ is
    /// skipped.
    pub fn add_repoe_stats(&mut self, english: &str, local: &str) -> Result<usize, LocaleError> {
        let en = json(english, "stat_translations")?;
        let lo = json(local, "stat_translations")?;
        let (Some(en), Some(lo)) = (en.as_array(), lo.as_array()) else {
            return Err(LocaleError("stat_translations: not an array".into()));
        };
        let lang = self.table.language.repoe_dir();
        let mut by_ids: HashMap<String, &Value> = HashMap::new();
        for entry in en {
            by_ids.insert(entry.get("ids").map(Value::to_string).unwrap_or_default(), entry);
        }
        let before = self.table.stats.len();
        for entry in lo {
            let Some(en_entry) = by_ids.get(&entry.get("ids").map(Value::to_string).unwrap_or_default()) else { continue };
            let (Some(variants), Some(en_variants)) = (entry.get(lang).and_then(Value::as_array), en_entry.get("English").and_then(Value::as_array)) else { continue };
            if variants.len() != en_variants.len() {
                continue;
            }
            for (v, e) in variants.iter().zip(en_variants) {
                if v.get("condition") != e.get("condition") || v.get("format") != e.get("format") {
                    continue;
                }
                if let (Some(local), Some(english)) = (text(v, "string"), text(e, "string")) {
                    self.stat(local, english, bounds(v));
                }
            }
        }
        Ok(self.table.stats.len() - before)
    }

    /// Exiled Exchange 2's `items.ndjson` (Path of Exile 2): names of base types, gems and uniques.
    pub fn add_ee2_items(&mut self, local: &str) -> Result<usize, LocaleError> {
        let mut n = 0;
        for item in ndjson(local, "items.ndjson")? {
            let (Some(name), Some(en), Some(ns)) = (text(&item, "name"), text(&item, "refName"), text(&item, "namespace")) else { continue };
            match ns.as_str() {
                "UNIQUE" => self.table.uniques.push((name, en)),
                _ => self.table.bases.push((name, en)),
            }
            n += 1;
        }
        Ok(n)
    }

    /// Exiled Exchange 2's `stats.ndjson` (Path of Exile 2): the texts of modifiers, `#` for each
    /// number. A stat's texts are paired by their place in its list; a stat whose lists differ in
    /// length, or a text whose number of values differs from the English one, is skipped.
    pub fn add_ee2_stats(&mut self, english: &str, local: &str) -> Result<usize, LocaleError> {
        fn flatten(doc: Vec<Value>) -> HashMap<String, Vec<Value>> {
            let mut out: HashMap<String, Vec<Value>> = HashMap::new();
            for v in doc {
                let stats = match v.get("stats").and_then(Value::as_array) {
                    Some(list) => list.clone(),
                    None => vec![v],
                };
                for s in stats {
                    let key = format!("{}\u{1}{}", text(&s, "ref").unwrap_or_default(), text(&s, "id").unwrap_or_default());
                    out.entry(key).or_default().push(s);
                }
            }
            out
        }
        let en = flatten(ndjson(english, "stats.ndjson")?);
        let lo = flatten(ndjson(local, "stats.ndjson")?);
        let before = self.table.stats.len();
        let numbered = |s: &str| {
            let mut i = 0;
            let mut out = String::with_capacity(s.len() + 8);
            for c in s.chars() {
                if c == '#' {
                    out.push_str(&format!("{{{i}}}"));
                    i += 1;
                } else {
                    out.push(c);
                }
            }
            (out, i)
        };
        for (key, local_stats) in &lo {
            let Some(en_stats) = en.get(key) else { continue };
            for (l, e) in local_stats.iter().zip(en_stats) {
                let (Some(lm), Some(em)) = (l.get("matchers").and_then(Value::as_array), e.get("matchers").and_then(Value::as_array)) else { continue };
                if lm.len() != em.len() {
                    continue;
                }
                for (a, b) in lm.iter().zip(em) {
                    if a.get("negate") != b.get("negate") || a.get("value") != b.get("value") {
                        continue;
                    }
                    let (Some(la), Some(eb)) = (text(a, "string"), text(b, "string")) else { continue };
                    let ((local_text, ln), (english_text, en_n)) = (numbered(&la), numbered(&eb));
                    if ln == en_n {
                        self.stat(local_text, english_text, Vec::new());
                    }
                }
            }
        }
        Ok(self.table.stats.len() - before)
    }

    /// The finished table.
    pub fn finish(mut self) -> Result<LocaleTable, LocaleError> {
        if self.table.bases.is_empty() || self.table.stats.is_empty() {
            return Err(LocaleError(format!("no {} in the documents", if self.table.bases.is_empty() { "names" } else { "modifier texts" })));
        }
        self.table.build_index();
        Ok(self.table)
    }
}

/// A text without the links RePoE keeps in it: `[ContainsAbyss|Abyss]` is "Abyss" in the game.
fn strip_markup(text: &str) -> String {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(?:[^\]|]*\|)?([^\]|]*)\]").expect("regex"));
    LINK.replace_all(text, "$1").into_owned()
}

/// The bounds of each value of a RePoE text, where the game shows the value as it is.
fn bounds(variant: &Value) -> Vec<Bounds> {
    let conditions = variant.get("condition").and_then(Value::as_array).cloned().unwrap_or_default();
    let handlers = variant.get("index_handlers").and_then(Value::as_array).cloned().unwrap_or_default();
    let out: Vec<Bounds> = conditions
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let changed = handlers.get(i).and_then(Value::as_array).is_some_and(|h| !h.is_empty());
            let (min, max) = (c.get("min").and_then(Value::as_f64), c.get("max").and_then(Value::as_f64));
            (!changed && (min.is_some() || max.is_some())).then_some((min, max))
        })
        .collect();
    if out.iter().all(Option::is_none) { Vec::new() } else { out }
}

fn released(base: &Value) -> bool {
    base.get("release_state").and_then(Value::as_str).is_none_or(|s| s == "released" || s == "legacy")
}

fn released_first_with_ids(map: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut all: Vec<(&String, &Value)> = map.iter().collect();
    all.sort_by_key(|(_, v)| !released(v));
    all
}

// ---------------------------------------------------------------------------------------------
// Translating.

/// An item's text put into English.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Translation {
    pub language: Language,
    /// The item text in English, for [`crate::parse_item`].
    pub text: String,
    /// Lines left out because the tables do not know them, none of which is priced.
    pub left_out: Vec<String>,
}

/// The lines of an item that could not be put into English.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Untranslated {
    pub language: Language,
    pub lines: Vec<String>,
}

impl std::fmt::Display for Untranslated {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown: Vec<String> = self.lines.iter().take(3).map(|l| format!("“{l}”")).collect();
        let more = self.lines.len().saturating_sub(3);
        write!(f, "Sextant can't read {} item text yet: {}", self.language.label(), shown.join(", "))?;
        if more > 0 {
            write!(f, " and {more} more line{}", if more == 1 { "" } else { "s" })?;
        }
        Ok(())
    }
}

/// The numbers of a text, for comparing an English line with the line it was made from.
fn digits(text: &str) -> Vec<String> {
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("regex"));
    let mut out: Vec<String> = DIGITS.find_iter(text).map(|m| m.as_str().trim_start_matches('0').to_string()).collect();
    out.sort();
    out
}

fn has_digit(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_digit())
}

const SEPARATOR: &str = "--------";

/// Puts copied item text from another language into English. See the module documentation for what
/// must be read and what may be left out.
pub fn translate(text: &str, table: &LocaleTable) -> Result<Translation, Untranslated> {
    Translator { ix: table.index(), language: table.language, left_out: Vec::new(), unread: Vec::new() }.run(text)
}

struct Translator<'a> {
    ix: &'a Index,
    language: Language,
    left_out: Vec<String>,
    unread: Vec<String>,
}

/// What a line of a section turned out to be.
enum Read {
    /// Lines in English, standing for this many lines of the original.
    English(Vec<String>, usize),
    Unknown,
}

impl Translator<'_> {
    fn run(mut self, text: &str) -> Result<Translation, Untranslated> {
        let text = text.replace('\u{200b}', "");
        let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
        for line in text.lines().map(|l| l.trim_end_matches('\r').trim()) {
            if line == SEPARATOR {
                sections.push(Vec::new());
            } else if !line.is_empty() {
                sections.last_mut().expect("one section").push(line);
            }
        }
        sections.retain(|s| !s.is_empty());
        let Some(header) = sections.first() else {
            return Err(Untranslated { language: self.language, lines: Vec::new() });
        };
        let (header, rarity, base) = self.header(header);
        let gear = matches!(rarity.as_deref(), Some("Normal" | "Magic" | "Rare" | "Unique"));
        let map = header.first().is_some_and(|c| c.contains("Maps") || c.contains("Waystones")) || base.as_deref().is_some_and(|b| b.contains(" Map") || b.starts_with("Waystone"));
        let mut out: Vec<Vec<String>> = vec![header];
        for section in &sections[1..] {
            let english = self.section(section, gear, map);
            if !english.is_empty() {
                out.push(english);
            }
        }
        if !self.unread.is_empty() {
            return Err(Untranslated { language: self.language, lines: self.unread });
        }
        let text = out.into_iter().map(|s| s.join("\n")).collect::<Vec<_>>().join(&format!("\n{SEPARATOR}\n"));
        Ok(Translation { language: self.language, text: text + "\n", left_out: self.left_out })
    }

    fn unread(&mut self, line: &str) {
        self.unread.push(line.to_string());
    }

    /// The first section: item class, rarity and names. Returns the English lines, the rarity and
    /// the base type.
    fn header(&mut self, lines: &[&str]) -> (Vec<String>, Option<String>, Option<String>) {
        let w = &self.ix.words;
        let mut class_line = None;
        let mut rarity = None;
        let mut names: Vec<&str> = Vec::new();
        let mut other = Vec::new();
        for line in lines {
            if let Some(rest) = w.item_class.as_deref().and_then(|p| line.strip_prefix(p)) {
                class_line = Some((*line, rest.trim()));
            } else if let Some(value) = w.rarity.as_deref().and_then(|p| line.strip_prefix(p)).or_else(|| line.strip_prefix("Rarity: ")) {
                match w.rarities.get(value.trim()).or_else(|| w.rarities.values().find(|v| v.as_str() == value.trim())) {
                    Some(en) => rarity = Some(en.clone()),
                    None => self.unread(line),
                }
            } else if let Some(en) = w.lines.get(*line) {
                other.push(en.clone());
            } else {
                names.push(line);
            }
        }
        let mut out = Vec::new();
        let Some(rarity_en) = rarity.clone() else {
            if !self.unread.iter().any(|l| lines.contains(&l.as_str())) {
                self.unread(lines.first().copied().unwrap_or_default());
            }
            return (out, None, None);
        };
        let mut english_names: Vec<String> = Vec::new();
        let mut base: Option<String> = None;
        match names.as_slice() {
            [] => self.unread(lines.last().copied().unwrap_or_default()),
            [only] => match self.base_line(only, &rarity_en) {
                Some((line, b)) => {
                    english_names.push(line);
                    base = Some(b);
                }
                None => self.unread(only),
            },
            [name, .., last] => {
                let name_en = match rarity_en.as_str() {
                    "Unique" => self.unique_name(name),
                    // A rare item's name is made up when it drops: it has no translation.
                    _ => Some(name.to_string()),
                };
                match name_en {
                    Some(n) => english_names.push(n),
                    None => self.unread(name),
                }
                match self.base_line(last, &rarity_en) {
                    Some((line, b)) => {
                        english_names.push(line);
                        base = Some(b);
                    }
                    None => self.unread(last),
                }
            }
        }
        let gear = matches!(rarity_en.as_str(), "Normal" | "Magic" | "Rare" | "Unique");
        if let Some((line, _)) = class_line {
            match base.as_deref().and_then(|b| self.ix.classes.get(b)) {
                Some(class) => out.push(format!("Item Class: {class}")),
                None if gear => self.unread(line),
                None => self.left_out.push(line.to_string()),
            }
        }
        out.push(format!("Rarity: {rarity_en}"));
        out.extend(english_names);
        out.extend(other);
        (out, rarity, base)
    }

    fn unique_name(&self, name: &str) -> Option<String> {
        let one = |n: &str| self.ix.uniques.get(n).filter(|v| v.len() == 1).map(|v| v[0].clone());
        if let Some(en) = one(name) {
            return Some(en);
        }
        for (re, format) in &self.ix.words.names {
            if let Some(inner) = re.captures(name).and_then(|c| c.get(1))
                && let Some(en) = one(inner.as_str().trim())
                && format.starts_with("Foulborn")
            {
                return Some(format.replace("{}", &en));
            }
        }
        None
    }

    /// A base type line in English, and the base type itself.
    fn base_line(&self, line: &str, rarity: &str) -> Option<(String, String)> {
        let w = &self.ix.words;
        let one = |n: &str| self.ix.bases.get(n.trim()).filter(|v| v.len() == 1).map(|v| v[0].clone());
        if let Some(en) = one(line) {
            return Some((en.clone(), en));
        }
        // ` (Tier 16)` after a map's name.
        if let Some((re, format)) = &w.map_tier
            && let Some(c) = re.captures(line)
        {
            let whole = c.get(0)?;
            let tier = c.get(1)?.as_str();
            let (rest, b) = self.base_line(&line[..whole.start()], rarity)?;
            return Some((format!("{rest}{}", format.replace("{}", tier)), b));
        }
        for (re, format) in &w.names {
            if format.starts_with("Foulborn") {
                continue;
            }
            if let Some(inner) = re.captures(line).and_then(|c| c.get(1))
                && let Some((rest, b)) = self.base_line(inner.as_str(), rarity)
            {
                return Some((format.replace("{}", &rest), b));
            }
        }
        // A magic item's name holds its base type between the names of its modifiers.
        if rarity == "Magic" {
            let mut found: Option<(usize, &str)> = None;
            for (local, en) in &self.ix.by_length {
                let len = local.chars().count();
                if found.is_some_and(|(l, _)| len < l) {
                    break;
                }
                if line.contains(local.as_str()) {
                    match found {
                        Some((_, other)) if other != en => return None,
                        _ => found = Some((len, en)),
                    }
                }
            }
            return found.map(|(_, en)| (en.to_string(), en.to_string()));
        }
        None
    }

    /// A section after the first.
    fn section(&mut self, lines: &[&str], gear: bool, map: bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut unknown: Vec<&str> = Vec::new();
        let (mut stats, mut properties) = (0, 0);
        let mut requirements = false;
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            if let Some(header) = self.requirements_header(line) {
                out.push(header);
                requirements = true;
                properties += 1;
                i += 1;
                continue;
            }
            match self.line(&lines[i..], requirements) {
                (Read::English(english, used), kind) => {
                    match kind {
                        Kind::Stat => stats += 1,
                        Kind::Property => properties += 1,
                        Kind::Other => {}
                    }
                    out.extend(english);
                    i += used;
                }
                (Read::Unknown, _) => {
                    unknown.push(line);
                    i += 1;
                }
            }
        }
        if unknown.is_empty() {
            return out;
        }
        if stats > 0 {
            // A line among modifiers that is no modifier the tables know.
            for line in unknown {
                if is_reminder(line) {
                    self.left_out.push(line.to_string());
                } else {
                    self.unread(line);
                }
            }
            return out;
        }
        if properties > 0 {
            for line in unknown {
                // `Chaos Damage: 10-20` would change the damage per second, and a map's
                // properties its value.
                let damage = line.split_once(':').is_some_and(|(_, v)| range_like(v));
                if requirements || !has_digit(line) || !(gear && (damage || map)) {
                    self.left_out.push(line.to_string());
                } else {
                    self.unread(line);
                }
            }
            return out;
        }
        // Nothing in the section is known. Without numbers it is flavour, help or a description;
        // the numbers of a gem's or currency's description are never priced either.
        if !gear || !unknown.iter().any(|l| has_digit(l) && !is_reminder(l)) {
            self.left_out.extend(unknown.iter().map(|l| l.to_string()));
            return out;
        }
        for line in unknown {
            self.unread(line);
        }
        out
    }

    fn requirements_header(&self, line: &str) -> Option<String> {
        let local = self.ix.words.requirements.as_deref()?;
        let rest = line.strip_prefix(local)?;
        matches!(rest.trim(), "" | ":" | "：").then(|| "Requirements:".to_string())
    }

    /// Reads the line at the start of `lines`, with the lines after it for texts of several lines.
    fn line(&self, lines: &[&str], requirements: bool) -> (Read, Kind) {
        let line = lines[0];
        let w = &self.ix.words;
        if let Some(en) = w.lines.get(line) {
            return (Read::English(vec![en.clone()], 1), Kind::Other);
        }
        if let Some(re) = &w.unidentified
            && let Some(c) = re.captures(line)
        {
            let english = match c.name("tier") {
                Some(t) => format!("Unidentified (Tier {})", t.as_str()),
                None => "Unidentified".to_string(),
            };
            return (Read::English(vec![english], 1), Kind::Other);
        }
        if let Some(en) = w.property(line) {
            return (Read::English(vec![en], 1), Kind::Property);
        }
        if let Some(c) = w.requires.as_ref().and_then(|re| re.captures(line)) {
            let mut parts = Vec::new();
            for (group, before, after) in [("level", "Level ", ""), ("str", "", " Str"), ("dex", "", " Dex"), ("int", "", " Int")] {
                if let Some(n) = c.name(group) {
                    parts.push(format!("{before}{}{after}", n.as_str()));
                }
            }
            if !parts.is_empty() && digits(line) == digits(&parts.join(" ")) {
                return (Read::English(vec![format!("Requires: {}", parts.join(", "))], 1), Kind::Property);
            }
        }
        if requirements {
            return (Read::Unknown, Kind::Property);
        }
        if line.starts_with('{') && line.ends_with('}') {
            return match self.mod_header(line) {
                Some(en) => (Read::English(vec![en], 1), Kind::Stat),
                None => (Read::Unknown, Kind::Stat),
            };
        }
        if let Some(read) = self.stat(lines) {
            return (read, Kind::Stat);
        }
        // A Vaal gem's second name, alone in its section.
        if let Some(en) = self.ix.bases.get(line).filter(|v| v.len() == 1) {
            return (Read::English(vec![en[0].clone()], 1), Kind::Other);
        }
        (Read::Unknown, Kind::Other)
    }

    /// The modifier texts starting at `lines[0]`, longest first.
    fn stat(&self, lines: &[&str]) -> Option<Read> {
        let w = &self.ix.words;
        for k in (1..=self.ix.max_lines.min(lines.len())).rev() {
            let mut markers: Option<String> = None;
            let mut unscalable = false;
            let mut bodies = Vec::with_capacity(k);
            let mut fits = true;
            for line in &lines[..k] {
                let (mut body, suffix) = split_markers(line);
                if let Some((local, _)) = &w.unscalable
                    && let Some(rest) = body.strip_suffix(local.as_str())
                {
                    body = rest;
                    unscalable = true;
                }
                // Lines of one text carry the same markers.
                if markers.as_ref().is_some_and(|m| *m != suffix) {
                    fits = false;
                    break;
                }
                markers = Some(suffix);
                bodies.push(body);
            }
            if !fits {
                continue;
            }
            let joined = bodies.join("\n");
            let (key, nums) = tokenize(&joined);
            let Some(candidates) = self.ix.stats.get(&key) else { continue };
            // None fit, or the same text is two different ones in English.
            let Some(english) = choose(candidates.iter().filter_map(|c| c.render(&nums)).collect()) else { continue };
            let suffix = markers.unwrap_or_default();
            let tail = match (&w.unscalable, unscalable) {
                (Some((_, en)), true) => en.as_str(),
                _ => "",
            };
            let out = english.lines().map(|l| format!("{l}{tail}{suffix}")).collect();
            return Some(Read::English(out, k));
        }
        None
    }

    /// A `{ Prefix Modifier "Name" (Tier: 2) — Life }` line of the advanced copy, without the name
    /// and the tags of the modifier, which the tables do not translate.
    fn mod_header(&self, line: &str) -> Option<String> {
        let w = &self.ix.words;
        let inner = line.trim_start_matches('{').trim_end_matches('}').trim();
        let mut parts = inner.split(['—', '–']).map(str::trim);
        let main = parts.next()?;
        let mut english = String::new();
        if let Some((re, en)) = w.eldritch.iter().find(|(re, _)| re.is_match(main)) {
            let rank = re.captures(main)?.name("rank")?.as_str().trim();
            english = format!("{en} ({})", w.ranks.get(rank)?);
        } else {
            let c = w.modifier_line.as_ref()?.captures(main)?;
            let kind = c.name("type")?.as_str().trim();
            english.push_str(&self.kind(kind)?);
            if let Some(tier) = c.name("tier") {
                english.push_str(&format!(" (Tier: {})", tier.as_str()));
            }
            if let Some(rank) = c.name("rank") {
                english.push_str(&format!(" (Rank: {})", rank.as_str()));
            }
        }
        if digits(&english) != digits(&strip_name(main)) {
            return None;
        }
        for part in parts.filter(|p| !p.is_empty()) {
            if let Some((re, format)) = &w.increased
                && let Some(n) = re.captures(part).and_then(|c| c.get(1))
            {
                english.push_str(&format!(" — {}", format.replace("{}", n.as_str().trim())));
            }
        }
        Some(format!("{{ {english} }}"))
    }

    /// The kind of a modifier in English: every word of it must be known.
    fn kind(&self, local: &str) -> Option<String> {
        let mut rest = local.trim().to_string();
        let mut found: Vec<(usize, &str)> = Vec::new();
        for (l, en) in &self.ix.words.kinds {
            while let Some(at) = rest.find(l.as_str()) {
                found.push((at, en.as_str()));
                rest.replace_range(at..at + l.len(), &" ".repeat(l.len()));
            }
        }
        if found.is_empty() || rest.chars().any(|c| c.is_alphanumeric()) {
            return None;
        }
        found.sort();
        let mut words: Vec<&str> = Vec::new();
        for (_, en) in found {
            if !words.contains(&en) {
                words.push(en);
            }
        }
        Some(words.join(" "))
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Stat,
    Property,
    Other,
}

fn is_reminder(line: &str) -> bool {
    (line.starts_with('(') && line.ends_with(')')) || (line.starts_with('（') && line.ends_with('）'))
}

fn range_like(value: &str) -> bool {
    static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+\s*-\s*\d+").expect("regex"));
    RANGE.is_match(value)
}

fn strip_name(main: &str) -> String {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*"|„[^“]*“|«[^»]*»|「[^」]*」"#).expect("regex"));
    NAME.replace_all(main, "").into_owned()
}

/// A line without the markers the game adds in English whatever the language (` (implicit)`,
/// ` (crafted)`, ` (augmented)`), and those markers.
fn split_markers(line: &str) -> (&str, String) {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\s\([a-z]+\))+$").expect("regex"));
    match MARKER.find(line) {
        Some(m) => (&line[..m.start()], line[m.start()..].to_string()),
        None => (line, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../testdata/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// A small table for Path of Exile 1 in Korean, from the parts of RePoE's documents the Korean
    /// fixtures need.
    fn korean() -> LocaleTable {
        let mut b = LocaleTableBuilder::new(Game::Poe1, Language::Korean);
        b.add_classes(&fixture("locale/poe1_item_classes.json"), &fixture("locale/poe1_base_items_en.json")).unwrap();
        b.add_repoe_bases(&fixture("locale/poe1_base_items_en.json"), &fixture("locale/poe1_base_items_ko.json")).unwrap();
        b.add_repoe_uniques(&fixture("locale/poe1_uniques_en.json"), &fixture("locale/poe1_uniques_ko.json")).unwrap();
        b.add_repoe_stats(&fixture("locale/poe1_stat_translations_en.json"), &fixture("locale/poe1_stat_translations_ko.json")).unwrap();
        let table = b.finish().unwrap();
        // What the cache stores is what is read back.
        LocaleTable::from_json(&table.to_json()).unwrap()
    }

    fn trade_data(game: Game) -> crate::GameData {
        let api = |what: &str| fixture(&format!("api/{}_data_{what}.json", game.trade_api_segment()));
        crate::GameData::from_json(game, &api("stats"), &api("items"), &api("static")).unwrap()
    }

    fn german2() -> LocaleTable {
        let mut b = LocaleTableBuilder::new(Game::Poe2, Language::German);
        b.add_classes(&fixture("locale/poe2_item_classes.json"), &fixture("locale/poe2_base_items_en.json")).unwrap();
        b.add_ee2_items(&fixture("locale/poe2_items_de.ndjson")).unwrap();
        b.add_ee2_stats(&fixture("locale/poe2_stats_en.ndjson"), &fixture("locale/poe2_stats_de.ndjson")).unwrap();
        LocaleTable::from_json(&b.finish().unwrap().to_json()).unwrap()
    }

    #[test]
    fn languages_are_told_by_the_first_lines() {
        assert_eq!(detect("Item Class: Rings\nRarity: Rare\nX"), None);
        assert_eq!(detect("아이템 종류: 허리띠\n아이템 희귀도: 고유"), Some(Language::Korean));
        assert_eq!(detect("Gegenstandsklasse: Ringe\nSeltenheit: Selten"), Some(Language::German));
        assert_eq!(detect("Класс предмета: Кольца\nРедкость: Редкий"), Some(Language::Russian));
        assert_eq!(detect("Classe d'objet: Anneaux\nRareté: Rare"), Some(Language::French));
        assert_eq!(detect("Clase de objeto: Anillos"), Some(Language::Spanish));
        assert_eq!(detect("Classe do Item: Anéis"), Some(Language::Portuguese));
        // The Thai client writes `Rarity: ` in English; its item class line is Thai.
        assert_eq!(detect("ชนิดไอเทม: แหวน\nRarity: Rare"), Some(Language::Thai));
        assert_eq!(detect("アイテムクラス: 指輪\nレアリティ: レア"), Some(Language::Japanese));
        assert_eq!(detect("物品種類: 戒指\n稀有度: 稀有"), Some(Language::TraditionalChinese));
        assert_eq!(detect("hello"), None);
    }

    #[test]
    fn the_words_of_every_language_are_there() {
        for game in Game::ALL {
            for lang in Language::ALL {
                let w = Words::new(game, lang);
                assert!(w.item_class.is_some() && w.rarity.is_some(), "{game:?} {lang:?}");
                assert!(w.rarities.len() >= 6, "{game:?} {lang:?}: {:?}", w.rarities);
                assert!(w.prefixes.len() >= 15, "{game:?} {lang:?}: {}", w.prefixes.len());
                assert!(w.lines.values().any(|v| v == "Corrupted"), "{game:?} {lang:?}");
                assert!(w.modifier_line.is_some(), "{game:?} {lang:?}");
                assert!(!w.names.is_empty(), "{game:?} {lang:?}");
            }
        }
        // Path of Exile 1 keeps its own English where the two games differ.
        let w = Words::new(Game::Poe1, Language::Russian);
        assert!(w.prefixes.iter().any(|(_, en)| en == "Critical Strike Chance: "), "{:?}", w.prefixes);
        let w = Words::new(Game::Poe2, Language::Russian);
        assert!(w.prefixes.iter().any(|(_, en)| en == "Critical Hit Chance: "));
    }

    fn compiled(local: &str, english: &str) -> Compiled {
        Compiled::new(&StatPair { local: local.into(), english: english.into(), when: Vec::new() }).unwrap().1
    }

    fn render(c: &Compiled, line: &str) -> Option<String> {
        c.render(&tokenize(line).1).map(|r| r.text)
    }

    #[test]
    fn templates_put_numbers_where_english_has_them() {
        let (key, slots) = template_key(&parts("자신의 비-저주 오라 스킬 효과 {0}% 증가"));
        assert_eq!(key, "자신의 비-저주 오라 스킬 효과 #% 증가");
        assert_eq!(slots, vec![Slot::Arg(0)]);
        assert_eq!(tokenize("자신의 비-저주 오라 스킬 효과 14% 증가").0, key);
        let c = compiled("자신의 비-저주 오라 스킬 효과 {0}% 증가", "{0}% increased effect of Non-Curse Auras from your Skills");
        assert_eq!(render(&c, "자신의 비-저주 오라 스킬 효과 14% 증가").unwrap(), "14% increased effect of Non-Curse Auras from your Skills");
        // Values in another order, a fixed number of the wording and the range of the advanced copy.
        let c = compiled("{1} bis {0} für 4 Sekunden", "{0} to {1} for 4 seconds");
        assert_eq!(render(&c, "12(10-14) bis 3 für 4 Sekunden").unwrap(), "3 to 12(10-14) for 4 seconds");
        assert_eq!(render(&c, "12 bis 3 für 5 Sekunden"), None);
        // A `+` the English text writes.
        let c = compiled("{0} zu maximalem Leben", "+{0} to maximum Life");
        assert_eq!(render(&c, "45 zu maximalem Leben").unwrap(), "+45 to maximum Life");
        assert_eq!(render(&c, "-5 zu maximalem Leben").unwrap(), "-5 to maximum Life");
        // A sign only the language writes is no part of the value.
        let c = compiled("토템의 카오스 저항 -{0}%", "Totems lose {0}% to Chaos Resistance");
        assert_eq!(render(&c, "토템의 카오스 저항 -11%").unwrap(), "Totems lose 11% to Chaos Resistance");
    }

    #[test]
    fn of_several_english_texts_the_signs_and_bounds_choose_one() {
        let lose = compiled("토템의 카오스 저항 -{0}%", "Totems lose {0}% to Chaos Resistance");
        let gain = compiled("토템의 카오스 저항 {0}%", "Totems gain {0}% to Chaos Resistance");
        let nums = tokenize("토템의 카오스 저항 -11%").1;
        assert_eq!(choose(vec![gain.render(&nums).unwrap(), lose.render(&nums).unwrap()]).unwrap(), "Totems lose 11% to Chaos Resistance");
        let one = Compiled::new(&StatPair { local: "홈 {0}개".into(), english: "Has {0} Socket".into(), when: vec![Some((Some(1.0), Some(1.0)))] }).unwrap().1;
        let many = Compiled::new(&StatPair { local: "홈 {0}개".into(), english: "Has {0} Sockets".into(), when: vec![Some((Some(2.0), None))] }).unwrap().1;
        let pick = |line: &str| {
            let nums = tokenize(line).1;
            choose(vec![one.render(&nums).unwrap(), many.render(&nums).unwrap()])
        };
        assert_eq!(pick("홈 1개").unwrap(), "Has 1 Socket");
        assert_eq!(pick("홈 3개").unwrap(), "Has 3 Sockets");
        // Two texts that say different things for the same value: neither is taken.
        let other = compiled("홈 {0}개", "Has {0} Abyssal Sockets");
        let nums = tokenize("홈 3개").1;
        assert_eq!(choose(vec![many.render(&nums).unwrap(), other.render(&nums).unwrap()]), None);
    }

    #[test]
    fn javascript_patterns_are_read() {
        let re = js_regex(r"^(?:Синтезированный|Синтезированная) (.*?)\u00a0*$").unwrap();
        assert_eq!(&re.captures("Синтезированное Кольцо\u{a0}").map(|c| c[1].to_string()).unwrap_or_default(), "");
        assert_eq!(&re.captures("Синтезированный Пояс\u{a0}").unwrap()[1], "Пояс");
        assert_eq!(english_format(r"^Superior (.*)$").unwrap(), "Superior {}");
        assert_eq!(english_format(r" \(Tier (\d+)\)$").unwrap(), " (Tier {})");
        assert_eq!(english_format(r"^(?<type>[^\x22]+)$"), None);
    }

    #[test]
    fn a_korean_unique_is_read_in_english() {
        let t = translate(&fixture("items/poe1/locale_korean_unique_belt.txt"), &korean()).unwrap();
        assert_eq!(t.language, Language::Korean);
        let expected = "Item Class: Belts\nRarity: Unique\nFoulborn Maligaro's Restraint\nChain Belt";
        assert!(t.text.starts_with(expected), "{}", t.text);
        assert!(t.text.contains("+15 to maximum Energy Shield (implicit)"), "{}", t.text);
        assert!(t.text.contains("40% of Lightning Damage Converted to Chaos Damage (mutated)"), "{}", t.text);
        // The flavour text is left out.
        assert!(t.left_out.iter().any(|l| l.contains("명철")), "{:?}", t.left_out);
        let item = crate::parse_item(&t.text, Game::Poe1, &trade_data(Game::Poe1)).unwrap();
        assert_eq!(item.item_level, Some(74));
        assert_eq!(item.rarity, crate::Rarity::Unique);
        assert!(item.flags.foulborn && item.known, "{item:?}");
        assert_eq!(item.category.as_deref(), Some("accessory.belt"));
    }

    #[test]
    fn a_line_no_table_knows_stops_the_translation() {
        let text = fixture("items/poe1/locale_korean_unique_belt.txt").replace("감전 상태일 때 이동 속도 15% 증가", "알 수 없는 줄 15% 증가");
        let err = translate(&text, &korean()).unwrap_err();
        assert_eq!(err.lines, vec!["알 수 없는 줄 15% 증가".to_string()]);
        assert!(err.to_string().starts_with("Sextant can't read Korean item text yet: “알 수 없는 줄 15% 증가”"), "{err}");
    }

    #[test]
    fn a_german_poe2_rare_is_read_in_english() {
        let t = translate(&fixture("items/poe2/synthetic_locale_german_rare_ring.txt"), &german2()).unwrap();
        let lines: Vec<&str> = t.text.lines().collect();
        assert_eq!(&lines[..4], ["Item Class: Rings", "Rarity: Rare", "Sturmschlinge", "Sapphire Ring"], "{}", t.text);
        assert!(lines.contains(&"Item Level: 81"), "{}", t.text);
        assert!(lines.contains(&"+20% to Cold Resistance (implicit)"), "{}", t.text);
        assert!(lines.contains(&"+31% to Fire Resistance"), "{}", t.text);
        assert!(lines.contains(&"10% reduced Attack Speed"), "{}", t.text);
        assert!(lines.contains(&"Corrupted"), "{}", t.text);
        assert!(lines.contains(&"Requires: Level 40"), "{}", t.text);
        let item = crate::parse_item(&t.text, Game::Poe2, &trade_data(Game::Poe2)).unwrap();
        assert_eq!(item.base_type, "Sapphire Ring");
        assert!(item.flags.corrupted);
        assert_eq!(item.modifiers.iter().filter(|m| m.stat.is_some()).count(), 4, "{:?}", item.modifiers);
    }

    #[test]
    fn advanced_copies_keep_kinds_tiers_and_ranges() {
        let t = translate(&fixture("items/poe2/synthetic_locale_german_rare_ring_advanced.txt"), &german2()).unwrap();
        assert!(t.text.contains("{ Prefix Modifier (Tier: 4) }\n+58(50-59) to maximum Life"), "{}", t.text);
        assert!(t.text.contains("{ Suffix Modifier (Tier: 6) }\n+31(31-35)% to Fire Resistance"), "{}", t.text);
        assert!(t.text.contains("{ Implicit Modifier }\n+20(20-30)% to Cold Resistance (implicit)"), "{}", t.text);
    }

    #[test]
    fn a_modifier_raised_by_quality_keeps_its_header() {
        let text = fixture("items/poe2/synthetic_locale_german_rare_ring_advanced.txt").replace("Feuer, Widerstand }", "Feuer, Widerstand — 22% erhöht }");
        let t = translate(&text, &german2()).unwrap();
        assert!(t.text.contains("{ Suffix Modifier (Tier: 6) — 22% Increased }\n+31(31-35)% to Fire Resistance"), "{}", t.text);
    }

    /// Put together from the client's strings: no French copy was at hand.
    #[test]
    fn french_modifier_names_stand_in_guillemets() {
        for game in Game::ALL {
            let mut table = german2();
            (table.game, table.language) = (game, Language::French);
            table.build_index();
            let header = |line: &str| Translator { ix: table.index(), language: table.language, left_out: Vec::new(), unread: Vec::new() }.mod_header(line);
            assert_eq!(header("{ Préfixe : «Sain» (Palier : 4) — Vie }").as_deref(), Some("{ Prefix Modifier (Tier: 4) }"));
            assert_eq!(header("{ Suffixe : « du Four » (Palier : 6) — Feu — Augmentation : 22% }").as_deref(), Some("{ Suffix Modifier (Tier: 6) — 22% Increased }"));
            assert_eq!(header("{ Modificateur Implicite — Vie }").as_deref(), Some("{ Implicit Modifier }"));
        }
    }

    #[test]
    fn magic_names_hold_the_base_type() {
        let text = fixture("items/poe2/synthetic_locale_german_magic_ring.txt");
        let t = translate(&text, &german2()).unwrap();
        assert!(t.text.starts_with("Item Class: Rings\nRarity: Magic\nSapphire Ring\n"), "{}", t.text);
        assert!(t.text.contains("+12% to Cold Resistance"), "{}", t.text);
        // Written another way than the game writes it: unread, not guessed.
        let err = translate(&text.replace("+12% zu", "+12 % zu"), &german2()).unwrap_err();
        assert_eq!(err.lines, vec!["+12 % zu Kältewiderstand".to_string()]);
    }

    #[test]
    fn properties_requirements_and_flavour() {
        let table = korean();
        let t = translate(&fixture("items/poe1/locale_korean_unique_amulet.txt"), &table).unwrap();
        assert!(t.text.contains("Requirements:\nLevel: 48\n"), "{}", t.text);
        assert!(t.text.contains("+34 to Intelligence\n+27% to Chaos Resistance"), "{}", t.text);
        assert_eq!(t.left_out.len(), 3, "the flavour text: {:?}", t.left_out);
        let item = crate::parse_item(&t.text, Game::Poe1, &trade_data(Game::Poe1)).unwrap();
        assert_eq!(item.requirements.level, Some(48));
        assert!(item.modifiers.iter().all(|m| m.stat.is_some()), "{:?}", item.modifiers);
        // A damage property no table knows would change the damage per second: it stops the
        // translation. One that changes nothing priced is left out.
        let weapon = "아이템 종류: 허리띠\n아이템 희귀도: 고유\n징크스 액막이\n황수정 목걸이\n--------\n아이템 레벨: 80\n카오스 피해: 10-20\n--------\n지능 +34\n";
        assert_eq!(translate(weapon, &table).unwrap_err().lines, vec!["카오스 피해: 10-20".to_string()]);
        let t = translate(&weapon.replace("카오스 피해: 10-20", "무기 범위: 1.3 미터"), &table).unwrap();
        assert_eq!(t.left_out, vec!["무기 범위: 1.3 미터".to_string()]);
    }
}
