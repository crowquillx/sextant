//! Modifier reference: "what can roll on this item".
//!
//! Built from the RePoE exports of the game data (`base_items`, `mods` and the stat
//! translations; see `sextant_net::repoe` for the download side). [`ModTable`] keeps only
//! the prefixes and suffixes that can actually spawn on some base, [`ModTable::for_base`]
//! lists them for one base grouped into families with their tiers, and
//! [`BaseMods::mark_existing`] marks the families an inspected item already has.
//!
//! Text lines come from the `text` field RePoE renders for each mod when it is present, completed
//! with the conditions it leaves out (see [`whole_text`]). Mods without it are rendered here with
//! [`StatTranslations`]; when that fails too the line falls back to the stat's id and its range.
//! [`ModTable::coverage`] counts the three cases.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::sync::LazyLock;

use regex::Regex;
use serde::de::{DeserializeOwned, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item::{Affix, Influence, ModKind, Modifier, ParsedItem};

/// Error raised when a RePoE document or a compact table cannot be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModRefError(pub String);

impl fmt::Display for ModRefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "modifier reference error: {}", self.0)
    }
}

impl std::error::Error for ModRefError {}

fn json_error(what: &str, e: serde_json::Error) -> ModRefError {
    ModRefError(format!("{what}: {e}"))
}

/// One stat of a modifier with its roll range (raw game values, before any display handler).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModStat {
    /// Stat id, e.g. `base_maximum_life`.
    pub id: String,
    /// Lowest roll.
    pub min: f64,
    /// Highest roll.
    pub max: f64,
}

/// Where the text line of a modifier came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TextSource {
    /// The `text` field rendered by RePoE.
    Upstream,
    /// Rendered here from the stat translations.
    Translated,
    /// No translation: the stat's id and its range.
    Fallback,
}

/// One prefix or suffix of the game data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModEntry {
    /// Mod id, e.g. `IncreasedLife10`.
    pub id: String,
    /// Affix name shown by the advanced item copy, e.g. `Vigorous` or `of the Brute`.
    pub name: String,
    /// Prefix or suffix.
    pub affix: Affix,
    /// Mod domain: `item`, `flask`, `jewel`, `abyss_jewel`, `area`, `misc` (PoE2 jewels)... Those
    /// that do not roll by themselves have one of [`pools`] instead.
    pub domain: String,
    /// Mod groups; an item cannot have two mods sharing a group.
    pub groups: Vec<String>,
    /// Mod type id; the tiers of one modifier share it.
    pub mod_type: String,
    /// Item level needed for the mod to spawn.
    pub required_level: u32,
    /// Stats with their roll ranges.
    pub stats: Vec<ModStat>,
    /// Spawn weight by tag, in game order: the first tag the item has decides.
    pub spawn_weights: Vec<(String, u32)>,
    /// Weight multipliers in percent by tag, same first-match rule.
    pub generation_weights: Vec<(String, u32)>,
    /// Display text, one line per stat line, e.g. `+(145-159) to maximum Life`.
    pub text: String,
    /// Origin of `text`.
    pub text_source: TextSource,
    /// What the modifier is about (`life`, `fire`, `attack`...), some of it never shown in game.
    /// PoE2's homogenising omens go by it, PoE1's fossils and Harvest crafts.
    pub tags: Vec<String>,
    /// Tags an item gains by having the modifier; only those some weight depends on.
    pub adds: Vec<String>,
}

impl ModEntry {
    /// Spawn weight on an item carrying `tags`, 0 when the mod cannot spawn.
    pub fn weight_for(&self, tags: &HashSet<&str>) -> u32 {
        let Some(base) = first_match(&self.spawn_weights, tags) else { return 0 };
        match first_match(&self.generation_weights, tags) {
            Some(percent) => (u64::from(base) * u64::from(percent) / 100).min(u64::from(u32::MAX)) as u32,
            None => base,
        }
    }
}

fn first_match(weights: &[(String, u32)], tags: &HashSet<&str>) -> Option<u32> {
    weights.iter().find(|(tag, _)| tags.contains(tag.as_str())).map(|(_, w)| *w)
}

/// One base item type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseEntry {
    /// Base type name, e.g. `Vaal Regalia`.
    pub name: String,
    /// Item class id, e.g. `Body Armour`.
    pub item_class: String,
    /// Mod domain of the base.
    pub domain: String,
    /// Tags, most specific first, e.g. `int_armour`, `body_armour`, `armour`, `default`.
    pub tags: Vec<String>,
    /// Level at which the base starts dropping.
    pub drop_level: u32,
    /// Defences and weapon numbers before any modifier. Empty for tables kept by older versions.
    #[serde(default)]
    pub props: BaseProps,
}

/// What a base item has before its modifiers: the numbers its local modifiers raise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BaseProps {
    /// Armour as `(lowest, highest)`: a Path of Exile base rolls within it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armour: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evasion: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_shield: Option<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ward: Option<(u32, u32)>,
    /// Physical damage of a weapon, `(min, max)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical: Option<(u32, u32)>,
    /// Milliseconds per attack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_time: Option<u32>,
    /// Critical chance in hundredths of a percent (`700` is 7%).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit: Option<u32>,
}

impl BaseProps {
    /// True when the base has none of these numbers.
    pub fn is_empty(&self) -> bool {
        *self == BaseProps::default()
    }
}

/// How the text lines of a table were produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Coverage {
    /// Mods in the table.
    pub mods: usize,
    /// Mods whose text is the one rendered by RePoE.
    pub upstream: usize,
    /// Mods rendered here from the stat translations.
    pub translated: usize,
    /// Mods shown by the ids of their stats.
    pub fallback: usize,
}

// ---------------------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------------------

/// Which passive skills in a Time-Lost jewel's radius a modifier of it gives its bonus to, by the
/// modifier's id: `Small` or `Notable`. See `tools/gen_radius_jewels.py`.
static RADIUS_JEWELS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    include_str!("modref/radius_jewels.tsv").lines().filter_map(|l| l.split_once('\t')).map(|(id, kind)| (id, if kind == "small" { "Small" } else { "Notable" })).collect()
});

/// A modifier's text with what the export leaves out of it: that the stronger eldritch implicits
/// only work near a boss, which is a stat of its own there, and which passive skills a modifier of
/// PoE2's Time-Lost jewels is for, which it does not say at all.
fn whole_text(game: Game, id: &str, stats: &[ModStat], text: String) -> String {
    if game == Game::Poe2 {
        return match RADIUS_JEWELS.get(id).filter(|_| !text.contains("in Radius")) {
            Some(kind) => format!("{kind} Passive Skills in Radius also grant {text}"),
            None => text,
        };
    }
    let near = |boss: &str| stats.iter().any(|s| s.id.strip_prefix("local_influence_mod_requires_").and_then(|s| s.strip_suffix("_presence")) == Some(boss));
    let whose = match () {
        () if text.contains("in your Presence") => return text,
        () if near("unique_monster") => "Unique Enemy",
        () if near("celestial_boss") => "Pinnacle Atlas Boss",
        () => return text,
    };
    format!("While a {whose} is in your Presence, {text}")
}

/// Whether two texts differ at most in their numbers. Compares without taking them apart.
fn same_wording(a: &str, b: &str) -> bool {
    let words = |c: &char| !matches!(c, '0'..='9' | '.' | '(' | ')' | '+' | '-');
    a.chars().filter(words).eq(b.chars().filter(words))
}

/// Whether two texts can be strengths of one modifier: the same but for the numbers and for what
/// goes with them, such as "fire an additional Arrow" and "fire 2 additional Arrows".
fn akin(a: &str, b: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text_template(text).split_whitespace().map(|w| if matches!(w, "a" | "an") { "#".to_owned() } else { w.trim_end_matches('s').to_owned() }).collect()
    };
    same_wording(a, b) || words(a) == words(b)
}

/// Removes the game's link markup: `[Key|Shown]` becomes `Shown`, `[Shown]` becomes `Shown`.
pub fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find(']') {
            Some(close) if !after[..close].contains(['[', '\n']) => {
                let inner = &after[..close];
                out.push_str(inner.rsplit('|').next().unwrap_or(inner));
                rest = &after[close + 1..];
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

static NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\(\s*-?(\d+(?:\.\d+)?)\s*-\s*-?(\d+(?:\.\d+)?)\s*\)|(\d+(?:\.\d+)?)").ok());

/// Normalised template of a modifier text: lower case, markup removed, every number or
/// `(min-max)` range replaced by `#`, signs and repeated spaces dropped. Lines stay
/// separated by `\n`. `+(145-159) to maximum Life` and `+151 to maximum Life` both give
/// `# to maximum life`.
pub fn text_template(text: &str) -> String {
    let plain = strip_markup(text).to_lowercase();
    let replaced = match NUMBER.as_ref() {
        Some(re) => re.replace_all(&plain, "#").into_owned(),
        None => plain,
    };
    let lines: Vec<String> = replaced
        .lines()
        .map(|l| l.replace("+#", "#").replace("-#", "#").split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

/// Every number of a text as an absolute `(min, max)` range, in order of appearance.
/// `(60-50)% reduced` gives `(50, 60)`, a plain `12` gives `(12, 12)`.
pub fn text_ranges(text: &str) -> Vec<(f64, f64)> {
    let Some(re) = NUMBER.as_ref() else { return Vec::new() };
    re.captures_iter(text)
        .filter_map(|c| {
            let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<f64>().ok());
            match (num(1), num(2), num(3)) {
                (Some(a), Some(b), _) => Some((a.min(b), a.max(b))),
                (_, _, Some(n)) => Some((n, n)),
                _ => None,
            }
        })
        .collect()
}

fn format_number(v: f64, decimals: u32) -> String {
    let factor = 10f64.powi(decimals as i32);
    let rounded = (v * factor).round() / factor;
    if rounded == rounded.trunc() {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{rounded:.*}", decimals as usize);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

// ---------------------------------------------------------------------------------------
// Stat translations
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize)]
struct Condition {
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    negated: bool,
}

impl Condition {
    fn holds(&self, v: f64) -> bool {
        let inside = self.min.is_none_or(|m| v >= m) && self.max.is_none_or(|m| v <= m);
        inside != self.negated
    }
}

#[derive(Debug, Clone, Deserialize)]
struct Variant {
    #[serde(default)]
    condition: Vec<Condition>,
    #[serde(default)]
    format: Vec<String>,
    #[serde(default)]
    index_handlers: Vec<Vec<String>>,
    string: String,
}

#[derive(Debug, Clone, Deserialize)]
struct TranslationEntry {
    ids: Vec<String>,
    #[serde(default, rename = "English")]
    english: Vec<Variant>,
}

/// Result of [`StatTranslations::translate`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Translation {
    /// Rendered lines joined by `\n`; empty when nothing could be rendered.
    pub text: String,
    /// Stat ids the table has no entry for. With the complete translation documents
    /// loaded these are stats the game never displays.
    pub missing: Vec<String>,
    /// Stat ids whose entry could not be rendered: an index handler this module does not
    /// implement, or no variant for the rolled values.
    pub unsupported: Vec<String>,
}

/// Stat description table of the game (`stat_translations` in RePoE): turns stat ids and
/// roll ranges into display lines such as `Adds (5-7) to (11-13) Fire Damage to Attacks`.
///
/// Implemented: single and multi-stat entries, `{0}`-style placeholders, the `#`, `+#` and
/// `ignore` formats, range conditions, and the numeric index handlers (`negate`, `double`,
/// `divide_by_*`, `times_*`, `per_minute_to_per_second`, `milliseconds_to_seconds`,
/// `deciseconds_to_seconds`, with their `_Ndp` variants). Handlers that look a value up in
/// another game table (`passive_hash`, `mod_value_to_item_class`...) are reported as missing.
#[derive(Debug, Clone, Default)]
pub struct StatTranslations {
    entries: Vec<TranslationEntry>,
    by_stat: HashMap<String, usize>,
}

impl StatTranslations {
    /// Empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a whole translation document.
    pub fn from_json(json: &str) -> Result<Self, ModRefError> {
        let mut t = Self::new();
        t.add_json(json, |_| true)?;
        Ok(t)
    }

    /// Adds the entries of a translation document that describe at least one stat accepted
    /// by `keep`; the rest is skipped while parsing, so a multi-megabyte document costs
    /// little memory. Earlier documents win when a stat is described twice. Returns the
    /// number of entries kept.
    pub fn add_json(&mut self, json: &str, keep: impl Fn(&str) -> bool) -> Result<usize, ModRefError> {
        let mut added = 0;
        for_each_seq_item(json, |entry: TranslationEntry| {
            if entry.english.is_empty() || !entry.ids.iter().any(|id| keep(id) && !self.by_stat.contains_key(id)) {
                return;
            }
            let index = self.entries.len();
            for id in &entry.ids {
                self.by_stat.entry(id.clone()).or_insert(index);
            }
            self.entries.push(entry);
            added += 1;
        })
        .map_err(|e| json_error("stat translations", e))?;
        Ok(added)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no entry was loaded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Renders the stats of one modifier. Stats that render to nothing on purpose (`ignore`
    /// format, zero values) are neither in the text nor reported.
    pub fn translate(&self, stats: &[ModStat]) -> Translation {
        let mut out = Translation::default();
        let mut done: HashSet<usize> = HashSet::new();
        let mut lines: Vec<String> = Vec::new();
        for stat in stats {
            let Some(&index) = self.by_stat.get(&stat.id) else {
                out.missing.push(stat.id.clone());
                continue;
            };
            if !done.insert(index) {
                continue;
            }
            let entry = &self.entries[index];
            let values: Vec<(f64, f64)> = entry
                .ids
                .iter()
                .map(|id| stats.iter().find(|s| &s.id == id).map(|s| (s.min, s.max)).unwrap_or((0.0, 0.0)))
                .collect();
            match render_entry(entry, &values) {
                Rendered::Line(line) => lines.extend(line.lines().map(str::to_string).filter(|l| !l.trim().is_empty())),
                Rendered::Nothing => {}
                Rendered::Unsupported => out.unsupported.push(stat.id.clone()),
            }
        }
        out.text = lines.join("\n");
        out
    }
}

enum Rendered {
    Line(String),
    Nothing,
    Unsupported,
}

fn render_entry(entry: &TranslationEntry, values: &[(f64, f64)]) -> Rendered {
    // The game shows nothing for a stat rolled at zero.
    if values.iter().all(|r| r.0 == 0.0 && r.1 == 0.0) {
        return Rendered::Nothing;
    }
    let fits = |v: &Variant, pick: fn(&(f64, f64)) -> f64| {
        v.condition.iter().enumerate().all(|(i, c)| values.get(i).is_none_or(|range| c.holds(pick(range))))
    };
    let variant = entry
        .english
        .iter()
        .find(|v| fits(v, |r| r.0) && fits(v, |r| r.1))
        .or_else(|| entry.english.iter().find(|v| fits(v, |r| r.1)));
    let Some(variant) = variant else { return Rendered::Unsupported };
    let mut line = strip_markup(&variant.string);
    for (i, &(min, max)) in values.iter().enumerate() {
        let format = variant.format.get(i).map(String::as_str).unwrap_or("#");
        let placeholder = format!("{{{i}}}");
        if format == "ignore" {
            continue;
        }
        let (mut lo, mut hi, mut precision) = (min, max, Precision { decimals: 2, fixed: false });
        for handler in variant.index_handlers.get(i).map(Vec::as_slice).unwrap_or_default() {
            let Some((factor, offset, wanted)) = handler_transform(handler) else { return Rendered::Unsupported };
            lo = lo * factor + offset;
            hi = hi * factor + offset;
            if let Some(wanted) = wanted {
                precision = wanted;
            }
        }
        let plus = format == "+#";
        let (a, b) = (precision.format(lo), precision.format(hi));
        let shown = if a == b {
            if plus && lo >= 0.0 { format!("+{a}") } else { a }
        } else if lo < 0.0 && hi <= 0.0 {
            // The game writes a negative range as `-(10-8)`.
            format!("-({}-{})", precision.format(-lo), precision.format(-hi))
        } else if plus && lo >= 0.0 {
            format!("+({a}-{b})")
        } else {
            format!("({a}-{b})")
        };
        line = line.replace(&placeholder, &shown);
    }
    if line.trim().is_empty() { Rendered::Nothing } else { Rendered::Line(line) }
}

/// Number of decimals of a displayed value; `fixed` keeps trailing zeros (`0.20`).
#[derive(Clone, Copy)]
struct Precision {
    decimals: u32,
    fixed: bool,
}

impl Precision {
    fn format(self, v: f64) -> String {
        if self.fixed { format!("{v:.*}", self.decimals as usize) } else { format_number(v, self.decimals) }
    }
}

/// `(factor, offset, precision)` of a numeric index handler; `None` for handlers that are
/// not plain arithmetic.
fn handler_transform(handler: &str) -> Option<(f64, f64, Option<Precision>)> {
    let (name, precision) = split_precision(handler);
    let (factor, offset, default_dp): (f64, f64, Option<u32>) = match name {
        "negate" => (-1.0, 0.0, None),
        "double" => (2.0, 0.0, None),
        "negate_and_double" => (-2.0, 0.0, None),
        "canonical_stat" => (1.0, 0.0, None),
        "per_minute_to_per_second" => (1.0 / 60.0, 0.0, Some(1)),
        "milliseconds_to_seconds" => (0.001, 0.0, None),
        "deciseconds_to_seconds" => (0.1, 0.0, None),
        "locations_to_metres" => (0.1, 0.0, Some(1)),
        "divide_by_one_hundred" => (0.01, 0.0, None),
        "divide_by_one_hundred_and_negate" => (-0.01, 0.0, None),
        "divide_by_one_thousand" => (0.001, 0.0, None),
        "divide_by_two" => (0.5, 0.0, None),
        "divide_by_three" => (1.0 / 3.0, 0.0, None),
        "divide_by_four" => (0.25, 0.0, None),
        "divide_by_five" => (0.2, 0.0, None),
        "divide_by_six" => (1.0 / 6.0, 0.0, None),
        "divide_by_ten" => (0.1, 0.0, None),
        "divide_by_twelve" => (1.0 / 12.0, 0.0, None),
        "divide_by_fifteen" => (1.0 / 15.0, 0.0, None),
        "divide_by_twenty" => (0.05, 0.0, None),
        "divide_by_fifty" => (0.02, 0.0, None),
        "divide_by_twenty_then_double" => (0.1, 0.0, None),
        "times_twenty" => (20.0, 0.0, None),
        "times_one_point_five" => (1.5, 0.0, None),
        "30%_of_value" => (0.3, 0.0, None),
        "60%_of_value" => (0.6, 0.0, None),
        "plus_two_hundred" => (1.0, 200.0, None),
        "add_one" => (1.0, 1.0, None),
        "subtract_one" => (1.0, -1.0, None),
        _ => return None,
    };
    Some((factor, offset, precision.or(default_dp.map(|decimals| Precision { decimals, fixed: false }))))
}

/// Splits `milliseconds_to_seconds_2dp_if_required` into the handler name and its precision.
fn split_precision(handler: &str) -> (&str, Option<Precision>) {
    let (base, fixed) = match handler.strip_suffix("_if_required") {
        Some(base) => (base, false),
        None => (handler, true),
    };
    for decimals in 0..=2u32 {
        if let Some(name) = base.strip_suffix(&format!("_{decimals}dp")) {
            return (name, Some(Precision { decimals, fixed }));
        }
    }
    (handler, None)
}

// ---------------------------------------------------------------------------------------
// Streaming helpers: visit a top-level JSON object or array entry by entry
// ---------------------------------------------------------------------------------------

struct EachEntry<F, V>(F, PhantomData<V>);

impl<'de, F: FnMut(String, V), V: DeserializeOwned> Visitor<'de> for EachEntry<F, V> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        while let Some((key, value)) = map.next_entry::<String, V>()? {
            (self.0)(key, value);
        }
        Ok(())
    }
}

impl<'de, F: FnMut(String, V), V: DeserializeOwned> DeserializeSeed<'de> for EachEntry<F, V> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_map(self)
    }
}

struct EachItem<F, V>(F, PhantomData<V>);

impl<'de, F: FnMut(V), V: DeserializeOwned> Visitor<'de> for EachItem<F, V> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        while let Some(value) = seq.next_element::<V>()? {
            (self.0)(value);
        }
        Ok(())
    }
}

impl<'de, F: FnMut(V), V: DeserializeOwned> DeserializeSeed<'de> for EachItem<F, V> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

fn for_each_map_entry<V: DeserializeOwned>(json: &str, f: impl FnMut(String, V)) -> Result<(), serde_json::Error> {
    let mut de = serde_json::Deserializer::from_str(json);
    EachEntry(f, PhantomData).deserialize(&mut de)?;
    de.end()
}

fn for_each_seq_item<V: DeserializeOwned>(json: &str, f: impl FnMut(V)) -> Result<(), serde_json::Error> {
    let mut de = serde_json::Deserializer::from_str(json);
    EachItem(f, PhantomData).deserialize(&mut de)?;
    de.end()
}

// ---------------------------------------------------------------------------------------
// Building the table from RePoE documents
// ---------------------------------------------------------------------------------------

/// The domains, made up here, of modifiers that only a particular currency adds. Ordinary lookups
/// go by the domain of the base and never meet them; see [`ModTable::pool`].
pub mod pools {
    /// Implicits of the PoE1 Eldritch Embers and Ichors.
    pub const EXARCH: &str = "exarch";
    pub const EATER: &str = "eater";
    /// What a PoE1 veiled modifier can turn into (the game's own domain).
    pub const UNVEILED: &str = "unveiled";
    /// PoE1 crafting bench modifiers (the game's own domain), those of [`super::Recipes::bench`].
    pub const CRAFTED: &str = "crafted";
    /// PoE1 modifiers that come only from an essence.
    pub const ESSENCE: &str = "essence";
    /// PoE1 modifiers that come only from a fossil.
    pub const DELVE: &str = "delve";
    /// The PoE2 desecrated modifiers only the Altered Collarbone brings.
    pub const OTHERWORLDLY: &str = "otherworldly";

    /// What a Vaal Orb adds to the bases of a domain.
    pub fn corrupted(domain: &str) -> String {
        format!("corrupted:{domain}")
    }
}

/// One modifier of the PoE1 crafting bench.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchRecipe {
    pub mod_id: String,
    /// Item class ids it is offered for; the modifier's weights do not say.
    pub classes: Vec<String>,
    /// Currency name and amount.
    pub cost: Vec<(String, u32)>,
}

/// One PoE1 essence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EssenceRecipe {
    pub name: String,
    /// 1 for Whispering to 7 for Deafening, 8 for a corrupted essence.
    pub level: u32,
    /// The highest item level the other modifiers are rolled at.
    pub level_cap: Option<u32>,
    /// Insanity, Horror, Delirium, Hysteria and the like.
    pub corrupted: bool,
    /// Modifier id by item class id.
    pub mods: BTreeMap<String, String>,
}

/// One PoE1 fossil.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FossilRecipe {
    pub name: String,
    /// Weight of the modifiers with a tag, in percent: 1000 is ten times, 0 never.
    pub weights: Vec<(String, u32)>,
    /// Modifiers that join the pool, and modifiers that are always added.
    pub added: Vec<String>,
    pub forced: Vec<String>,
    /// Tags of the bases it works on (empty: all), and of those it does not.
    pub allowed_tags: Vec<String>,
    pub forbidden_tags: Vec<String>,
    /// High modifiers are likelier.
    pub lucky: bool,
    /// Adds a corrupted essence's modifier.
    pub corrupted_essence: bool,
    /// What the game says it does, one entry per line.
    pub text: Vec<String>,
}

/// What can be made on purpose in PoE1. Empty for PoE2, whose export lacks it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Recipes {
    pub bench: Vec<BenchRecipe>,
    pub essences: Vec<EssenceRecipe>,
    pub fossils: Vec<FossilRecipe>,
}

impl Recipes {
    /// Every modifier they name.
    fn mod_ids(&self) -> HashSet<&str> {
        let essences = self.essences.iter().flat_map(|e| e.mods.values());
        let fossils = self.fossils.iter().flat_map(|f| f.added.iter().chain(&f.forced));
        self.bench.iter().map(|b| &b.mod_id).chain(essences).chain(fossils).map(String::as_str).collect()
    }
}

#[derive(Deserialize)]
struct RawBench {
    #[serde(default)]
    actions: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    cost: BTreeMap<String, u32>,
    #[serde(default)]
    item_classes: Vec<String>,
}

#[derive(Deserialize)]
struct RawEssenceType {
    #[serde(default)]
    is_corruption_only: bool,
}

#[derive(Deserialize)]
struct RawEssence {
    #[serde(default)]
    name: String,
    #[serde(default)]
    level: u32,
    #[serde(default)]
    item_level_restriction: Option<u32>,
    #[serde(default)]
    mods: BTreeMap<String, String>,
    #[serde(default, rename = "type")]
    kind: Option<RawEssenceType>,
}

#[derive(Deserialize)]
struct RawFossil {
    #[serde(default)]
    name: String,
    #[serde(default)]
    positive_mod_weights: Vec<RawWeight>,
    #[serde(default)]
    negative_mod_weights: Vec<RawWeight>,
    #[serde(default)]
    added_mods: Vec<String>,
    #[serde(default)]
    forced_mods: Vec<String>,
    #[serde(default)]
    allowed_tags: Vec<String>,
    #[serde(default)]
    forbidden_tags: Vec<String>,
    #[serde(default)]
    rolls_lucky: bool,
    #[serde(default)]
    corrupted_essence_chance: u32,
    #[serde(default)]
    descriptions: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct RawBase {
    #[serde(default)]
    name: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    item_class: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    drop_level: u32,
    #[serde(default)]
    release_state: String,
    #[serde(default)]
    properties: RawProps,
}

/// The numbers of `properties` that local modifiers raise; the rest (descriptions, stack sizes)
/// is left alone.
#[derive(Deserialize, Default)]
struct RawProps {
    armour: Option<RawRange>,
    evasion: Option<RawRange>,
    energy_shield: Option<RawRange>,
    ward: Option<RawRange>,
    physical_damage_min: Option<u32>,
    physical_damage_max: Option<u32>,
    attack_time: Option<u32>,
    critical_strike_chance: Option<u32>,
}

#[derive(Deserialize)]
struct RawRange {
    min: u32,
    max: u32,
}

impl RawProps {
    fn reduce(&self) -> BaseProps {
        let range = |r: &Option<RawRange>| r.as_ref().map(|r| (r.min.min(r.max), r.max.max(r.min)));
        BaseProps {
            armour: range(&self.armour),
            evasion: range(&self.evasion),
            energy_shield: range(&self.energy_shield),
            ward: range(&self.ward),
            physical: self.physical_damage_min.zip(self.physical_damage_max),
            attack_time: self.attack_time.filter(|t| *t > 0),
            crit: self.critical_strike_chance,
        }
    }
}

#[derive(Deserialize)]
struct RawWeight {
    tag: String,
    weight: f64,
}

#[derive(Deserialize)]
struct RawMod {
    #[serde(default)]
    domain: String,
    #[serde(default)]
    generation_type: String,
    #[serde(default)]
    groups: Vec<String>,
    #[serde(default)]
    is_essence_only: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    required_level: u32,
    #[serde(default)]
    spawn_weights: Vec<RawWeight>,
    #[serde(default)]
    generation_weights: Vec<RawWeight>,
    #[serde(default)]
    stats: Vec<ModStat>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default, rename = "type")]
    mod_type: String,
    #[serde(default)]
    implicit_tags: Vec<String>,
    #[serde(default)]
    adds_tags: Vec<String>,
}

/// Domain of the modifiers a PoE2 abyssal bone adds. They go by the tags of the item alone,
/// whatever domain it belongs to; see [`ModTable::desecrated`].
pub const DESECRATED_DOMAIN: &str = "desecrated";

fn weights(raw: Vec<RawWeight>) -> Vec<(String, u32)> {
    raw.into_iter().map(|w| (w.tag, w.weight.clamp(0.0, f64::from(u32::MAX)) as u32)).collect()
}

/// Incremental builder so that the large RePoE documents can be fed one at a time and
/// dropped as soon as they are reduced: base items first, then mods, then (only when
/// [`ModTableBuilder::needs_translations`] says so) the stat translations.
#[derive(Debug, Clone)]
pub struct ModTableBuilder {
    game: Game,
    bases: Vec<BaseEntry>,
    domains: HashSet<String>,
    mods: Vec<ModEntry>,
    untranslated: Vec<usize>,
    translations: StatTranslations,
    recipes: Recipes,
    /// Names of the currency items by id, which is how the bench states its costs.
    currency: HashMap<String, String>,
    gems: BTreeMap<String, String>,
}

/// The end of a gem's id in small letters, which is all that tells gems apart: the folder before
/// it is written in three ways. `None` for other items.
fn gem_key(id: &str) -> Option<String> {
    let last = id.trim().rsplit('/').next()?.to_ascii_lowercase();
    (last.starts_with("skillgem") || last.starts_with("supportgem")).then_some(last)
}

impl ModTableBuilder {
    /// Empty builder for one game.
    pub fn new(game: Game) -> Self {
        Self {
            game,
            bases: Vec::new(),
            domains: HashSet::new(),
            mods: Vec::new(),
            untranslated: Vec::new(),
            translations: StatTranslations::new(),
            recipes: Recipes::default(),
            currency: HashMap::new(),
            gems: BTreeMap::new(),
        }
    }

    /// Reads `base_items.json`. Keeps released bases of every real mod domain; bases that
    /// share a name and tags (the three `Two-Stone Ring`s) are kept once. Returns the
    /// number of bases kept so far.
    pub fn add_base_items(&mut self, json: &str) -> Result<usize, ModRefError> {
        let mut seen: HashSet<(String, Vec<String>)> = self.bases.iter().map(|b| (b.name.clone(), b.tags.clone())).collect();
        let mut bases = Vec::new();
        let currency = &mut self.currency;
        let gems = &mut self.gems;
        let gem_names = self.game == Game::Poe2;
        for_each_map_entry(json, |id, raw: RawBase| {
            // `Spectre: {0}` is completed by the monster; `[DNT]` marks what is not in the game.
            if let Some(key) = gem_key(&id).filter(|_| gem_names) {
                let name = raw.name.trim_end_matches(": {0}").trim();
                if !name.is_empty() && !name.starts_with("[DNT") {
                    gems.insert(key, name.to_owned());
                }
            }
            if id.starts_with("Metadata/Items/Currency/") {
                currency.insert(id, raw.name.clone());
            }
            let usable = !raw.name.is_empty()
                && !matches!(raw.domain.as_str(), "" | "undefined" | "dummy")
                && matches!(raw.release_state.as_str(), "" | "released" | "legacy");
            if usable && seen.insert((raw.name.clone(), raw.tags.clone())) {
                let props = raw.properties.reduce();
                bases.push(BaseEntry { name: raw.name, item_class: raw.item_class, domain: raw.domain, tags: raw.tags, drop_level: raw.drop_level, props });
            }
        })
        .map_err(|e| json_error("base items", e))?;
        self.domains.extend(bases.iter().map(|b| b.domain.clone()));
        self.bases.extend(bases);
        Ok(self.bases.len())
    }

    /// Reads PoE1's `crafting_bench_options.json`: the modifiers it offers, not the socket and
    /// quality crafts. To be fed, like the other recipes, between the base items and the mods,
    /// which keep the modifiers the recipes name. Returns the number of recipes.
    pub fn add_bench(&mut self, json: &str) -> Result<usize, ModRefError> {
        let (bench, currency) = (&mut self.recipes.bench, &self.currency);
        for_each_seq_item(json, |raw: RawBench| {
            let Some(mod_id) = raw.actions.get("add_explicit_mod").and_then(|v| v.as_str()) else { return };
            let cost = raw.cost.into_iter().map(|(id, n)| (currency.get(&id).cloned().unwrap_or_else(|| id.rsplit('/').next().unwrap_or(&id).to_owned()), n)).collect();
            bench.push(BenchRecipe { mod_id: mod_id.to_owned(), classes: raw.item_classes, cost });
        })
        .map_err(|e| json_error("crafting bench", e))?;
        Ok(bench.len())
    }

    /// Reads PoE1's `essences.json`. Returns the number of essences.
    pub fn add_essences(&mut self, json: &str) -> Result<usize, ModRefError> {
        let essences = &mut self.recipes.essences;
        for_each_map_entry(json, |_, raw: RawEssence| {
            if !raw.name.is_empty() && !raw.mods.is_empty() {
                let corrupted = raw.kind.is_some_and(|k| k.is_corruption_only);
                essences.push(EssenceRecipe { name: raw.name, level: raw.level, level_cap: raw.item_level_restriction, corrupted, mods: raw.mods });
            }
        })
        .map_err(|e| json_error("essences", e))?;
        Ok(essences.len())
    }

    /// Reads PoE1's `fossils.json`. Returns the number of fossils.
    pub fn add_fossils(&mut self, json: &str) -> Result<usize, ModRefError> {
        let fossils = &mut self.recipes.fossils;
        for_each_map_entry(json, |id, raw: RawFossil| {
            // Each result of the Tangled Fossil has an entry of its own.
            if raw.name.is_empty() || id.contains("Outcome") {
                return;
            }
            fossils.push(FossilRecipe {
                name: raw.name,
                weights: weights(raw.positive_mod_weights).into_iter().chain(weights(raw.negative_mod_weights)).collect(),
                added: raw.added_mods,
                forced: raw.forced_mods,
                allowed_tags: raw.allowed_tags,
                forbidden_tags: raw.forbidden_tags,
                lucky: raw.rolls_lucky,
                corrupted_essence: raw.corrupted_essence_chance >= 100,
                text: raw.descriptions.values().flat_map(|d| d.lines()).map(str::to_owned).collect(),
            });
        })
        .map_err(|e| json_error("fossils", e))?;
        Ok(fossils.len())
    }

    /// Reads `mods.json`. Keeps prefixes and suffixes of the domains seen in the base
    /// items that have a positive spawn weight on some tag, map modifiers (`area` domain) whatever
    /// their weights, the modifiers the recipes name and those of the other [`pools`]; uniques and
    /// the rest are left out. Returns the number of mods kept so far.
    pub fn add_mods(&mut self, json: &str) -> Result<usize, ModRefError> {
        if self.bases.is_empty() {
            return Err(ModRefError("base items must be added before mods".into()));
        }
        let mut kept: Vec<(ModEntry, bool)> = Vec::new();
        let domains = &self.domains;
        let game = self.game;
        let poe2 = game == Game::Poe2;
        let wanted = self.recipes.mod_ids();
        for_each_map_entry(json, |id, raw: RawMod| {
            // PoE Royale's event mods still carry weights but never roll in a league.
            if id.contains("Royale") {
                return;
            }
            let known = domains.contains(&raw.domain);
            let rolls = raw.spawn_weights.iter().any(|w| w.weight > 0.0);
            let (affix, domain) = match raw.generation_type.as_str() {
                "prefix" | "suffix" => {
                    let otherworldly = raw.spawn_weights.iter().any(|w| w.tag == "breach_desecration");
                    let domain = match raw.domain.as_str() {
                        DESECRATED_DOMAIN if poe2 && otherworldly => pools::OTHERWORLDLY.to_owned(),
                        DESECRATED_DOMAIN if poe2 && rolls => raw.domain,
                        pools::UNVEILED if !poe2 && rolls => raw.domain,
                        // Map modifiers are kept even when nothing spawns them any more: maps in a stash
                        // still carry them, and the search expression builder must know their text.
                        "area" if known && !raw.is_essence_only => raw.domain,
                        _ if known && rolls && !raw.is_essence_only => raw.domain,
                        pools::CRAFTED | pools::DELVE if wanted.contains(id.as_str()) => raw.domain,
                        _ if wanted.contains(id.as_str()) => pools::ESSENCE.to_owned(),
                        _ => return,
                    };
                    (if raw.generation_type == "prefix" { Affix::Prefix } else { Affix::Suffix }, domain)
                }
                // These are implicits: the side means nothing.
                "corrupted" if known && rolls => (Affix::Prefix, pools::corrupted(&raw.domain)),
                "searing_exarch_implicit" if rolls => (Affix::Prefix, pools::EXARCH.to_owned()),
                "eater_of_worlds_implicit" if rolls => (Affix::Prefix, pools::EATER.to_owned()),
                _ => return,
            };
            let mut spawn_weights = weights(raw.spawn_weights);
            // Trailing zero weights behave exactly like "no tag matched".
            while spawn_weights.last().is_some_and(|(_, w)| *w == 0) {
                spawn_weights.pop();
            }
            let upstream = raw.text.as_deref().map(strip_markup).filter(|t| !t.trim().is_empty()).map(|t| whole_text(game, &id, &raw.stats, t));
            let has_text = upstream.is_some();
            // The game data marks the modifiers of every influence but the Hunter's.
            let mut tags = raw.implicit_tags;
            if !poe2 && spawn_weights.iter().any(|(tag, _)| tag.ends_with("_basilisk")) && !tags.iter().any(|t| t == "influence_mod") {
                tags.push("influence_mod".into());
            }
            let entry = ModEntry {
                id,
                name: raw.name,
                affix,
                domain,
                groups: raw.groups,
                mod_type: raw.mod_type,
                required_level: raw.required_level,
                stats: raw.stats,
                spawn_weights,
                generation_weights: weights(raw.generation_weights),
                text: upstream.unwrap_or_default(),
                text_source: TextSource::Upstream,
                tags,
                adds: raw.adds_tags,
            };
            kept.push((entry, has_text));
        })
        .map_err(|e| json_error("mods", e))?;
        for (entry, has_text) in kept {
            if !has_text {
                self.untranslated.push(self.mods.len());
            }
            self.mods.push(entry);
        }
        Ok(self.mods.len())
    }

    /// True when some kept mod has no text from RePoE, so the stat translations are
    /// worth downloading.
    pub fn needs_translations(&self) -> bool {
        !self.untranslated.is_empty()
    }

    /// Stat ids of the mods that still need a translation.
    pub fn needed_stats(&self) -> BTreeSet<String> {
        self.untranslated.iter().flat_map(|&i| self.mods[i].stats.iter().map(|s| s.id.clone())).collect()
    }

    /// Reads one stat translation document, keeping only the entries for
    /// [`ModTableBuilder::needed_stats`]. Returns the number of entries kept.
    pub fn add_translations(&mut self, json: &str) -> Result<usize, ModRefError> {
        let needed = self.needed_stats();
        self.translations.add_json(json, |id| needed.contains(id))
    }

    /// Finishes the table: renders the text of the mods RePoE gave none for.
    pub fn finish(mut self) -> ModTable {
        let mut coverage = Coverage { mods: self.mods.len(), upstream: self.mods.len() - self.untranslated.len(), ..Coverage::default() };
        for &i in &self.untranslated {
            let entry = &mut self.mods[i];
            let translation = self.translations.translate(&entry.stats);
            // Stats without any entry are ones the game never displays.
            if translation.unsupported.is_empty() && !translation.text.is_empty() {
                entry.text = translation.text;
                entry.text_source = TextSource::Translated;
                coverage.translated += 1;
            } else {
                entry.text = fallback_text(&entry.stats);
                entry.text_source = TextSource::Fallback;
                coverage.fallback += 1;
            }
        }
        // Thousands of modifiers add tags (`has_attack_mod`) that nothing asks for any more.
        let asked: HashSet<String> = self.mods.iter().flat_map(|m| m.spawn_weights.iter().chain(&m.generation_weights)).map(|(tag, _)| tag.clone()).collect();
        self.mods.iter_mut().for_each(|m| m.adds.retain(|tag| asked.contains(tag)));
        ModTable { gems: self.gems, ..ModTable::assemble(self.game, self.bases, self.mods, coverage, self.recipes) }
    }
}

/// What is shown of a modifier nobody wrote a text for: the names its stats have inside the game.
fn fallback_text(stats: &[ModStat]) -> String {
    let lines: Vec<String> = stats
        .iter()
        .map(|s| {
            let (a, b) = (format_number(s.min, 2), format_number(s.max, 2));
            let range = if a == b { a } else { format!("{a}-{b}") };
            format!("[no text in the game data] {}: {range}", s.id.replace('_', " "))
        })
        .collect();
    lines.join("\n")
}

// ---------------------------------------------------------------------------------------
// The table
// ---------------------------------------------------------------------------------------

/// Version of the compact JSON form; bumped whenever its shape or the reduction rules change.
pub const COMPACT_VERSION: u32 = 7;

/// The oldest form still read, for want of a newer one: it knows what rolls on an item, but not
/// the recipes, types and pools crafting needs, nor the gems. See [`ModTable::is_outdated`].
const OLDEST_COMPACT_VERSION: u32 = 2;

/// Every prefix and suffix that can spawn in one game, with the base items they spawn on.
#[derive(Debug, Clone, PartialEq)]
pub struct ModTable {
    game: Game,
    bases: Vec<BaseEntry>,
    mods: Vec<ModEntry>,
    coverage: Coverage,
    base_index: HashMap<String, usize>,
    mod_index: HashMap<String, usize>,
    recipes: Recipes,
    /// Names of PoE2's gems by [`gem_key`].
    gems: BTreeMap<String, String>,
    game_version: Option<String>,
    outdated: bool,
}

#[derive(Serialize, Deserialize)]
struct CompactMod {
    i: String,
    n: String,
    a: Affix,
    d: u16,
    g: Vec<String>,
    t: String,
    l: u32,
    s: Vec<(String, f64, f64)>,
    w: Vec<(u32, u32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gw: Vec<(u32, u32)>,
    x: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    src: Option<TextSource>,
    /// Indexes into the table's `tags`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    it: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ad: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
struct CompactBase {
    n: String,
    c: String,
    d: u16,
    t: Vec<u32>,
    l: u32,
    #[serde(default, skip_serializing_if = "BaseProps::is_empty")]
    p: BaseProps,
}

#[derive(Serialize, Deserialize)]
struct CompactTable {
    version: u32,
    game: Game,
    coverage: Coverage,
    domains: Vec<String>,
    tags: Vec<String>,
    bases: Vec<CompactBase>,
    mods: Vec<CompactMod>,
    #[serde(default)]
    recipes: Recipes,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    gems: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    game_version: Option<String>,
}

#[derive(Default)]
struct Interner {
    names: Vec<String>,
    index: HashMap<String, u32>,
}

impl Interner {
    fn get(&mut self, name: &str) -> u32 {
        if let Some(&i) = self.index.get(name) {
            return i;
        }
        let i = self.names.len() as u32;
        self.names.push(name.to_string());
        self.index.insert(name.to_string(), i);
        i
    }
}

impl ModTable {
    fn assemble(game: Game, bases: Vec<BaseEntry>, mods: Vec<ModEntry>, coverage: Coverage, recipes: Recipes) -> Self {
        let mut base_index = HashMap::with_capacity(bases.len());
        for (i, base) in bases.iter().enumerate() {
            base_index.entry(base.name.to_lowercase()).or_insert(i);
        }
        let mod_index = mods.iter().enumerate().map(|(i, m)| (m.id.clone(), i)).collect();
        Self { game, bases, mods, coverage, base_index, mod_index, recipes, gems: BTreeMap::new(), game_version: None, outdated: false }
    }

    /// Builds the table from whole RePoE documents: `base_items`, `mods` and any number of
    /// stat translation documents (used only for mods RePoE rendered no text for).
    pub fn from_repoe(game: Game, base_items_json: &str, mods_json: &str, translations_json: &[&str]) -> Result<Self, ModRefError> {
        Self::from_repoe_with(game, base_items_json, None, mods_json, translations_json)
    }

    /// [`ModTable::from_repoe`] with PoE1's recipes: bench, essences and fossils.
    pub fn from_repoe_with(game: Game, base_items_json: &str, recipes_json: Option<[&str; 3]>, mods_json: &str, translations_json: &[&str]) -> Result<Self, ModRefError> {
        let mut builder = ModTableBuilder::new(game);
        builder.add_base_items(base_items_json)?;
        if let Some([bench, essences, fossils]) = recipes_json {
            builder.add_bench(bench)?;
            builder.add_essences(essences)?;
            builder.add_fossils(fossils)?;
        }
        builder.add_mods(mods_json)?;
        if builder.needs_translations() {
            for json in translations_json {
                builder.add_translations(json)?;
            }
        }
        Ok(builder.finish())
    }

    /// Game the table belongs to.
    pub fn game(&self) -> Game {
        self.game
    }

    /// The version of the game the documents were made from, such as `3.30.0.6`, where it is known.
    pub fn game_version(&self) -> Option<&str> {
        self.game_version.as_deref()
    }

    /// The same table, from documents of this version of the game.
    pub fn of_version(self, game_version: Option<String>) -> Self {
        Self { game_version, ..self }
    }

    /// Every mod kept, in game data order.
    pub fn mods(&self) -> &[ModEntry] {
        &self.mods
    }

    /// A kept mod by its id.
    pub fn mod_by_id(&self, id: &str) -> Option<&ModEntry> {
        self.mod_index.get(id).map(|&i| &self.mods[i])
    }

    /// Whether it was read from the compact form of an older Sextant, which lacks what crafting
    /// needs: to be replaced as soon as the documents can be downloaded.
    pub fn is_outdated(&self) -> bool {
        self.outdated
    }

    /// What can be made on purpose (PoE1).
    pub fn recipes(&self) -> &Recipes {
        &self.recipes
    }

    /// What the game calls the PoE2 gem with this id (`Metadata/Items/Gems/SkillGemIceShot`).
    /// The id alone does not tell: `SupportGemMartialTempo` is Rapid Attacks I.
    pub fn gem_name(&self, id: &str) -> Option<&str> {
        self.gems.get(&gem_key(id)?).map(String::as_str)
    }

    /// Every base item kept.
    pub fn bases(&self) -> &[BaseEntry] {
        &self.bases
    }

    /// How the text lines were produced.
    pub fn coverage(&self) -> Coverage {
        self.coverage
    }

    /// Looks a base up by name, ignoring case.
    pub fn base(&self, base_type_name: &str) -> Option<&BaseEntry> {
        self.base_index.get(&base_type_name.trim().to_lowercase()).map(|&i| &self.bases[i])
    }

    /// Prefixes and suffixes that can roll on a base, grouped into families with their
    /// tiers from best to worst. `None` when the base is unknown.
    ///
    /// `extra_tags` are tags the item has beyond those of its base: influence tags in PoE1
    /// (see [`influence_tags`]), map tier tags such as `top_tier_map` for PoE1 maps. They
    /// are checked before the base's own tags, as the game does.
    ///
    /// Tier 1 is the best tier among those that can spawn on this base; `item_level`
    /// only decides [`ModTier::allowed`], never the numbering.
    pub fn for_base(&self, base_type_name: &str, item_level: Option<u32>, extra_tags: &[&str]) -> Option<BaseMods> {
        self.for_base_tagged(base_type_name, None, item_level, extra_tags)
    }

    /// Looks a base up by name, ignoring case; of several bases sharing the name (the three
    /// Two-Toned Boots), the one carrying the tag `prefer` (see [`defence_tag`]).
    pub fn base_tagged(&self, base_type_name: &str, prefer: Option<&str>) -> Option<&BaseEntry> {
        let first = self.base(base_type_name)?;
        let Some(tag) = prefer.filter(|t| !first.tags.iter().any(|f| f == t)) else { return Some(first) };
        Some(self.bases.iter().find(|b| b.name.eq_ignore_ascii_case(&first.name) && b.tags.iter().any(|t| t == tag)).unwrap_or(first))
    }

    /// [`ModTable::for_base`] for the base of that name carrying the tag `prefer`.
    pub fn for_base_tagged(&self, base_type_name: &str, prefer: Option<&str>, item_level: Option<u32>, extra_tags: &[&str]) -> Option<BaseMods> {
        let base = self.base_tagged(base_type_name, prefer)?;
        // A named map's bases each belong to one tier, and the first of that name may be of
        // another: the tier the item states replaces the base's own.
        let tier_given = extra_tags.iter().any(|t| is_map_tier_tag(t));
        let own = base.tags.iter().map(String::as_str).filter(|t| !(tier_given && is_map_tier_tag(t)));
        let tags: HashSet<&str> = extra_tags.iter().copied().chain(own.clone()).collect();
        let (prefixes, suffixes) = self.families(&base.domain, &tags, item_level);
        Some(BaseMods {
            game: self.game,
            base: base.name.clone(),
            item_class: base.item_class.clone(),
            domain: base.domain.clone(),
            tags: extra_tags.iter().copied().chain(own).map(str::to_string).collect(),
            item_level,
            prefixes,
            suffixes,
        })
    }

    /// The prefix and suffix families of one domain that spawn on an item with these tags.
    fn families(&self, domain: &str, tags: &HashSet<&str>, item_level: Option<u32>) -> (Vec<ModFamily>, Vec<ModFamily>) {
        let mut families: Vec<ModFamily> = Vec::new();
        let mut index: HashMap<(Affix, &str, &[String], bool, String), usize> = HashMap::new();
        // The same implicit comes plain and "While a Unique Enemy is in your Presence".
        let by_text = domain == pools::EXARCH || domain == pools::EATER;
        // Desecrated modifiers of different Abyssal lords can share a type and group.
        let desecrated = domain == DESECRATED_DOMAIN;
        for entry in self.mods.iter().filter(|m| m.domain == domain) {
            let weight = entry.weight_for(tags);
            if weight == 0 {
                continue;
            }
            // Influence and ordinary tiers can share a type and group (Redeemer MinionDamage on a Bone Ring).
            let influence = entry.tags.iter().any(|t| t == "influence_mod");
            let variant = if by_text {
                text_template(&entry.text)
            } else if desecrated {
                entry.spawn_weights.iter().find_map(|(tag, _)| matches!(tag.as_str(), "ulaman_mod" | "amanamu_mod" | "kurgal_mod").then(|| tag.clone())).unwrap_or_default()
            } else {
                String::new()
            };
            let slot = *index.entry((entry.affix, entry.mod_type.as_str(), entry.groups.as_slice(), influence, variant)).or_insert_with(|| {
                families.push(ModFamily {
                    affix: entry.affix,
                    groups: entry.groups.clone(),
                    mod_type: entry.mod_type.clone(),
                    template: String::new(),
                    tags: entry.tags.clone(),
                    adds: entry.adds.clone(),
                    tiers: Vec::new(),
                    other_wordings: Vec::new(),
                    present: false,
                    present_tier: None,
                    present_between: None,
                });
                families.len() - 1
            });
            // Zero weights before the tag that lets it spawn: another modifier adding one of these would rule it out.
            let guards = entry.spawn_weights.iter().take_while(|(tag, _)| !tags.contains(tag.as_str())).filter(|(_, w)| *w == 0).map(|(tag, _)| tag.clone()).collect();
            families[slot].tiers.push(ModTier {
                mod_id: entry.id.clone(),
                name: entry.name.clone(),
                tier: 0,
                rank: 0,
                required_level: entry.required_level,
                text: entry.text.clone(),
                stats: entry.stats.clone(),
                weight,
                allowed: item_level.is_none_or(|level| level >= entry.required_level),
                guards,
            });
        }
        // Better tiers need a higher item level, except on Deepwater charts, whose levels do
        // not follow strength ("High" charges need level 1, "Med" 68): there strength decides.
        let by_strength = domain == "deepwater_chart";
        let mut sorted: Vec<ModFamily> = Vec::with_capacity(families.len());
        for mut family in families {
            family.tiers.sort_by(|a, b| {
                let level = b.required_level.cmp(&a.required_level);
                let strength = stat_strength(b).total_cmp(&stat_strength(a));
                if by_strength { strength.then(level) } else { level.then(strength) }.then_with(|| a.mod_id.cmp(&b.mod_id))
            });
            // What differs in more than strength at one and the same level is no tier of the other:
            // a Hunter helmet's three Confluxes, an Elder amulet's Zombies and Skeletons.
            if family.tiers.windows(2).any(|w| w[0].required_level == w[1].required_level && !akin(&w[0].text, &w[1].text)) {
                let first = sorted.len();
                for tier in std::mem::take(&mut family.tiers) {
                    match sorted[first..].iter_mut().find(|f| akin(&f.tiers[0].text, &tier.text)) {
                        Some(of) => of.tiers.push(tier),
                        None => sorted.push(ModFamily { tiers: vec![tier], ..family.clone() }),
                    }
                }
            } else {
                sorted.push(family);
            }
        }
        for family in &mut sorted {
            let count = family.tiers.len() as u32;
            for (i, tier) in family.tiers.iter_mut().enumerate() {
                tier.tier = i as u32 + 1;
                tier.rank = count - i as u32;
            }
            let Some((best, others)) = family.tiers.split_first() else { continue };
            family.template = text_template(&best.text);
            let mut last = best;
            for tier in others.iter().filter(|t| !same_wording(&t.text, &best.text)) {
                if !std::ptr::eq(last, best) && same_wording(&last.text, &tier.text) {
                    continue;
                }
                last = tier;
                let wording = text_template(&tier.text);
                if wording != family.template && !family.other_wordings.contains(&wording) {
                    family.other_wordings.push(wording);
                }
            }
        }
        sorted.into_iter().partition(|f| f.affix == Affix::Prefix)
    }

    /// The modifiers of one of [`pools`] that can go on the base `of` was made for, in the same
    /// shape. `extra_tags` join those of the base.
    pub fn pool(&self, domain: &str, of: &BaseMods, item_level: Option<u32>, extra_tags: &[&str]) -> BaseMods {
        let tags: HashSet<&str> = of.tags.iter().map(String::as_str).chain(extra_tags.iter().copied()).collect();
        let (prefixes, suffixes) = self.families(domain, &tags, item_level);
        let mut all_tags = of.tags.clone();
        all_tags.extend(extra_tags.iter().map(|t| (*t).to_owned()));
        BaseMods { domain: domain.to_owned(), item_level, tags: all_tags, prefixes, suffixes, ..of.clone() }
    }

    /// The desecrated modifiers a PoE2 bone can add to the base `of` was made for. Those only the
    /// Altered Collarbone brings are in [`pools::OTHERWORLDLY`].
    pub fn desecrated(&self, of: &BaseMods) -> BaseMods {
        self.pool(DESECRATED_DOMAIN, of, of.item_level, &[])
    }

    /// Serialises the reduced table (tags interned) so the application can cache it
    /// instead of parsing the RePoE documents again.
    pub fn to_compact_json(&self) -> String {
        let (mut tags, mut domains) = (Interner::default(), Interner::default());
        let pack = |tags: &mut Interner, list: &[(String, u32)]| -> Vec<(u32, u32)> { list.iter().map(|(tag, w)| (tags.get(tag), *w)).collect() };
        let mods: Vec<CompactMod> = self
            .mods
            .iter()
            .map(|m| CompactMod {
                i: m.id.clone(),
                n: m.name.clone(),
                a: m.affix,
                d: domains.get(&m.domain) as u16,
                g: m.groups.clone(),
                t: m.mod_type.clone(),
                l: m.required_level,
                s: m.stats.iter().map(|s| (s.id.clone(), s.min, s.max)).collect(),
                w: pack(&mut tags, &m.spawn_weights),
                gw: pack(&mut tags, &m.generation_weights),
                x: m.text.clone(),
                src: Some(m.text_source).filter(|s| *s != TextSource::Upstream),
                it: m.tags.iter().map(|t| tags.get(t)).collect(),
                ad: m.adds.iter().map(|t| tags.get(t)).collect(),
            })
            .collect();
        let bases: Vec<CompactBase> = self
            .bases
            .iter()
            .map(|b| CompactBase {
                n: b.name.clone(),
                c: b.item_class.clone(),
                d: domains.get(&b.domain) as u16,
                t: b.tags.iter().map(|t| tags.get(t)).collect(),
                l: b.drop_level,
                p: b.props,
            })
            .collect();
        let compact = CompactTable {
            version: COMPACT_VERSION,
            game: self.game,
            coverage: self.coverage,
            domains: domains.names,
            tags: tags.names,
            bases,
            mods,
            recipes: self.recipes.clone(),
            gems: self.gems.clone(),
            game_version: self.game_version.clone(),
        };
        serde_json::to_string(&compact).unwrap_or_default()
    }

    /// Restores a table written by [`ModTable::to_compact_json`]. Fails on an
    /// unknown version; one of an older version is [`ModTable::is_outdated`].
    pub fn from_compact_json(json: &str) -> Result<Self, ModRefError> {
        let compact: CompactTable = serde_json::from_str(json).map_err(|e| json_error("compact table", e))?;
        if !(OLDEST_COMPACT_VERSION..=COMPACT_VERSION).contains(&compact.version) {
            return Err(ModRefError(format!("compact table version {} (expected {COMPACT_VERSION})", compact.version)));
        }
        let name = |list: &[String], i: u32| -> Result<String, ModRefError> {
            list.get(i as usize).cloned().ok_or_else(|| ModRefError(format!("compact table: index {i} out of range")))
        };
        let unpack = |list: Vec<(u32, u32)>| -> Result<Vec<(String, u32)>, ModRefError> {
            list.into_iter().map(|(tag, w)| Ok((name(&compact.tags, tag)?, w))).collect()
        };
        let mut mods = Vec::with_capacity(compact.mods.len());
        for m in compact.mods {
            mods.push(ModEntry {
                id: m.i,
                name: m.n,
                affix: m.a,
                domain: name(&compact.domains, u32::from(m.d))?,
                groups: m.g,
                mod_type: m.t,
                required_level: m.l,
                stats: m.s.into_iter().map(|(id, min, max)| ModStat { id, min, max }).collect(),
                spawn_weights: unpack(m.w)?,
                generation_weights: unpack(m.gw)?,
                text: m.x,
                text_source: m.src.unwrap_or(TextSource::Upstream),
                tags: m.it.into_iter().map(|t| name(&compact.tags, t)).collect::<Result<_, _>>()?,
                adds: m.ad.into_iter().map(|t| name(&compact.tags, t)).collect::<Result<_, _>>()?,
            });
        }
        let mut bases = Vec::with_capacity(compact.bases.len());
        for b in compact.bases {
            bases.push(BaseEntry {
                name: b.n,
                item_class: b.c,
                domain: name(&compact.domains, u32::from(b.d))?,
                tags: b.t.into_iter().map(|t| name(&compact.tags, t)).collect::<Result<_, _>>()?,
                drop_level: b.l,
                props: b.p,
            });
        }
        Ok(Self { outdated: compact.version != COMPACT_VERSION, gems: compact.gems, game_version: compact.game_version, ..Self::assemble(compact.game, bases, mods, compact.coverage, compact.recipes) })
    }
}

/// The tags that place a PoE1 map in a band of tiers (`low_tier_map` … `uber_tier_map`).
fn is_map_tier_tag(tag: &str) -> bool {
    matches!(tag, "low_tier_map" | "mid_tier_map" | "top_tier_map" | "uber_tier_map")
}

fn stat_strength(tier: &ModTier) -> f64 {
    tier.stats.iter().map(|s| s.min.abs() + s.max.abs()).sum()
}

// ---------------------------------------------------------------------------------------
// Per-base view
// ---------------------------------------------------------------------------------------

/// One tier of a modifier family on a given base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModTier {
    /// Mod id, e.g. `IncreasedLife10`.
    pub mod_id: String,
    /// Affix name, e.g. `Vigorous`.
    pub name: String,
    /// Tier number, 1 = best tier that can spawn on this base (PoE1 convention).
    pub tier: u32,
    /// Position counted from the worst tier, 1 = worst (the numbering PoE2 shows in game).
    pub rank: u32,
    /// Item level needed.
    pub required_level: u32,
    /// Display text, e.g. `+(145-159) to maximum Life`.
    pub text: String,
    /// Stats with their roll ranges.
    pub stats: Vec<ModStat>,
    /// Spawn weight on this base. PoE2 exports every weight as 1, so it only says
    /// "can spawn" there.
    pub weight: u32,
    /// False when the item level given to [`ModTable::for_base`] is too low.
    pub allowed: bool,
    /// Zero-weight tags that come before any the base has: adding one to the item would rule this tier out.
    #[serde(default)]
    pub guards: Vec<String>,
}

/// The tiers of one modifier on a given base.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModFamily {
    /// Prefix or suffix.
    pub affix: Affix,
    /// Mod groups; families sharing a group exclude each other on an item.
    pub groups: Vec<String>,
    /// Mod type id shared by the tiers.
    pub mod_type: String,
    /// [`text_template`] of the best tier, e.g. `# to maximum life`.
    pub template: String,
    /// The templates of the tiers that read differently ("fire an additional Arrow" where the best
    /// one says "fire 2 additional Arrows").
    #[serde(default)]
    pub other_wordings: Vec<String>,
    /// [`ModEntry::tags`] of the best tier.
    pub tags: Vec<String>,
    /// [`ModEntry::adds`] of the best tier.
    pub adds: Vec<String>,
    /// Tiers, best first.
    pub tiers: Vec<ModTier>,
    /// Set by [`BaseMods::mark_existing`] when the item already has this modifier.
    pub present: bool,
    /// Index into `tiers` of the tier the item has, when it could be told.
    pub present_tier: Option<usize>,
    /// See [`ExistingMod::between`].
    #[serde(default)]
    pub present_between: Option<(usize, usize)>,
}

impl ModFamily {
    /// Best tier the item level allows.
    pub fn best_allowed(&self) -> Option<&ModTier> {
        self.tiers.iter().find(|t| t.allowed)
    }

    /// Sum of the weights of the tiers the item level allows.
    pub fn allowed_weight(&self) -> u64 {
        self.tiers.iter().filter(|t| t.allowed).map(|t| u64::from(t.weight)).sum()
    }
}

/// One modifier of an inspected item, as input of [`BaseMods::mark_existing`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemModLine {
    /// Text of the modifier; a hybrid modifier has one line per stat, separated by `\n`.
    pub text: String,
    /// Affix name from the advanced copy format (`Vigorous`), when known.
    pub name: Option<String>,
    /// Prefix or suffix, when known.
    pub affix: Option<Affix>,
    /// Made at the crafting bench: it takes the family's place, but at none of its tiers.
    pub crafted: bool,
    /// The copy has no details and something on the item (a catalyst, "increased Explicit Modifier
    /// magnitudes") may have raised the numbers it shows: they do not tell the tier.
    pub raised: bool,
}

/// Where one item modifier was found by [`BaseMods::mark_existing`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingMod {
    /// Prefix or suffix list the family is in.
    pub affix: Affix,
    /// Index into [`BaseMods::prefixes`] or [`BaseMods::suffixes`].
    pub family: usize,
    /// Index into the family's tiers, when the tier could be told.
    pub tier: Option<usize>,
    /// The best and the worst tier it can be, when several fit: a copy without details does not say
    /// which of two overlapping tiers a number belongs to.
    pub between: Option<(usize, usize)>,
    /// True when the affix name matched; false when only the text template did.
    pub by_name: bool,
}

/// What can roll on one base: result of [`ModTable::for_base`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseMods {
    /// Game.
    pub game: Game,
    /// Base type name.
    pub base: String,
    /// Item class id.
    pub item_class: String,
    /// Mod domain.
    pub domain: String,
    /// Tags used for the lookup, extra tags first.
    pub tags: Vec<String>,
    /// Item level the tiers were gated with.
    pub item_level: Option<u32>,
    /// Prefix families.
    pub prefixes: Vec<ModFamily>,
    /// Suffix families.
    pub suffixes: Vec<ModFamily>,
}

impl BaseMods {
    /// Families of one affix kind.
    pub fn families(&self, affix: Affix) -> &[ModFamily] {
        match affix {
            Affix::Prefix => &self.prefixes,
            Affix::Suffix => &self.suffixes,
        }
    }

    fn families_mut(&mut self, affix: Affix) -> &mut Vec<ModFamily> {
        match affix {
            Affix::Prefix => &mut self.prefixes,
            Affix::Suffix => &mut self.suffixes,
        }
    }

    /// Sum of the weights of every tier the item level allows, for one affix kind.
    pub fn total_weight(&self, affix: Affix) -> u64 {
        self.families(affix).iter().map(ModFamily::allowed_weight).sum()
    }

    /// Marks the families the item already has and returns, for each input modifier, where
    /// it was found (`None` for modifiers that cannot roll on this base: crafted-only,
    /// essence, unique...).
    ///
    /// A modifier is matched by its affix name and its text when a name is given (advanced copy
    /// format), with the roll ranges settling ties; by the name alone only where one modifier of
    /// this base has it. Otherwise it is matched by text template, its tier being the one whose
    /// ranges contain the item's values, if that is one alone.
    ///
    /// Without annotations the lines of a hybrid modifier come apart; two or three lines in a
    /// row that together are one modifier of this base, at a tier holding their values, are
    /// taken as that modifier. A map modifier's reward lines ("increased Pack size"), which a
    /// plain copy does not show, are left out of the comparison.
    pub fn mark_existing(&mut self, mods: &[ItemModLine]) -> Vec<Option<ExistingMod>> {
        let rewards = self.reward_lines();
        let plain = |l: &ItemModLine| l.name.is_none() && l.affix.is_none() && !l.crafted;
        let mut hits: Vec<Option<ExistingMod>> = vec![None; mods.len()];
        let mut i = 0;
        while i < mods.len() {
            let joined = [3, 2].into_iter().filter(|k| i + k <= mods.len() && mods[i..i + k].iter().all(plain)).find_map(|k| {
                let text = mods[i..i + k].iter().map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n");
                let line = ItemModLine { text, raised: mods[i..i + k].iter().any(|m| m.raised), ..ItemModLine::default() };
                self.locate(&line, &rewards).filter(|(score, _)| *score >= 3).map(|(_, hit)| (k, hit))
            });
            let (k, hit) = joined.map_or_else(|| (1, self.locate(&mods[i], &rewards).map(|(_, hit)| hit)), |(k, hit)| (k, Some(hit)));
            hits[i..i + k].fill(hit);
            i += k;
        }
        for hit in hits.iter().flatten() {
            let family = &mut self.families_mut(hit.affix)[hit.family];
            family.present = true;
            if hit.tier.is_some() || hit.between.is_some() {
                (family.present_tier, family.present_between) = (hit.tier, hit.between);
            }
        }
        hits
    }

    /// [`BaseMods::mark_existing`] for a parsed item: uses its explicit, fractured,
    /// crafted and desecrated modifiers.
    pub fn mark_item(&mut self, item: &ParsedItem) -> ItemMarks {
        let mods = item_mods(item);
        let lines: Vec<ItemModLine> = mods.iter().map(|(_, l)| l.clone()).collect();
        let hits = self.mark_existing(&lines);
        // Every modifier of the item says its side, or (in a copy without details) none does.
        let count = |affix: Affix| {
            let said = lines.iter().filter(|l| l.affix == Some(affix)).count();
            if said > 0 { said } else { self.families(affix).iter().filter(|f| f.present).count() }
        };
        let others = mods
            .iter()
            .zip(&hits)
            .filter(|((_, line), hit)| hit.is_none() && !line.text.starts_with("Grants Skill:"))
            .map(|((m, line), _)| OtherMod { text: line.text.clone(), affix: line.affix, origin: origin(m.kind, line.name.as_deref().unwrap_or_default()) })
            .collect();
        ItemMarks { prefixes: count(Affix::Prefix), suffixes: count(Affix::Suffix), others }
    }

    /// Line templates of this base's map modifiers that many kinds of modifier carry: the
    /// rewards a modifier adds, not what it does.
    fn reward_lines(&self) -> HashSet<String> {
        if self.domain != "area" {
            return HashSet::new();
        }
        let mut groups: HashMap<&str, HashSet<&[String]>> = HashMap::new();
        for family in self.prefixes.iter().chain(&self.suffixes) {
            for line in family.template.lines() {
                groups.entry(line).or_default().insert(family.groups.as_slice());
            }
        }
        groups.into_iter().filter(|(_, g)| g.len() >= crate::mapregex::REWARD_LINE_MIN_GROUPS).map(|(line, _)| line.to_owned()).collect()
    }

    /// The family `line` belongs to, with how sure that is: 4 by name and text, 3 by text with
    /// a tier holding its values, 2 by a name only one family has, 1 by text only.
    fn locate(&self, line: &ItemModLine, rewards: &HashSet<String>) -> Option<(u8, ExistingMod)> {
        let template = text_template(&line.text);
        let item_lines: Vec<(&str, Vec<(f64, f64)>)> =
            template.lines().zip(strip_markup(&line.text).lines().map(text_ranges).collect::<Vec<_>>()).collect();
        let reads_so = |wording: &str| {
            same_lines(wording, &template) || {
                let effect: Vec<&str> = wording.lines().filter(|l| !rewards.contains(*l)).collect();
                !effect.is_empty() && effect.len() < wording.lines().count() && same_lines(&effect.join("\n"), &template)
            }
        };
        let kinds: &[Affix] = match line.affix {
            Some(Affix::Prefix) => &[Affix::Prefix],
            Some(Affix::Suffix) => &[Affix::Suffix],
            None => &[Affix::Prefix, Affix::Suffix],
        };
        let name = line.name.as_deref().filter(|n| !n.is_empty());
        let mut best: Option<(u8, ExistingMod)> = None;
        // PoE1's influence modifiers all have one name: it does not say which of them this is.
        let mut by_name_only: Vec<ExistingMod> = Vec::new();
        for &affix in kinds {
            for (family_index, family) in self.families(affix).iter().enumerate() {
                let one_wording = family.other_wordings.is_empty();
                let same_text = reads_so(&family.template) || family.other_wordings.iter().any(|w| reads_so(w));
                let named: Vec<usize> = name.map(|n| (0..family.tiers.len()).filter(|&i| family.tiers[i].name == n).collect()).unwrap_or_default();
                if named.is_empty() && !same_text {
                    continue;
                }
                let found = |tier: Option<usize>, between: Option<(usize, usize)>, by_name: bool| ExistingMod { affix, family: family_index, tier, between, by_name };
                // The tiers it can be: those of its name, or else all, as far as they read as it does.
                let readable = |i: &usize| same_text && (one_wording || reads_so(&text_template(&family.tiers[*i].text)));
                let of_name: Vec<usize> = named.iter().copied().filter(readable).collect();
                if !named.is_empty() && of_name.is_empty() {
                    by_name_only.push(found(named.first().copied().filter(|_| named.len() == 1), None, true));
                    continue;
                }
                let by_name = !of_name.is_empty();
                let candidates = if by_name { of_name } else { (0..family.tiers.len()).filter(readable).collect() };
                let holding: Vec<usize> = candidates.iter().copied().filter(|&i| tier_contains(&family.tiers[i], &item_lines)).collect();
                let (tier, between) = match holding[..] {
                    // Rolled before the numbers were changed: the name alone tells it.
                    [] => (candidates.first().copied().filter(|_| by_name && candidates.len() == 1), None),
                    [only] => (Some(only), None),
                    [first, .., last] => (None, Some((first, last))),
                };
                let (tier, between) = if line.raised && !by_name { (None, None) } else { (tier, between) };
                let score = if by_name { 4 } else if holding.is_empty() { 1 } else { 3 };
                if best.as_ref().is_none_or(|(s, _)| score > *s) {
                    best = Some((score, found(tier, between, by_name)));
                }
            }
        }
        if let [only] = by_name_only[..]
            && best.as_ref().is_none_or(|(s, _)| *s < 2)
        {
            best = Some((2, only));
        }
        best.map(|(score, hit)| (score, if line.crafted { ExistingMod { tier: None, between: None, by_name: false, ..hit } } else { hit }))
    }
}

/// What an item has, as [`BaseMods::mark_item`] finds it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemMarks {
    /// How many prefixes the item has, those that do not roll on its base included. In a copy
    /// without details only those found are counted.
    pub prefixes: usize,
    /// How many suffixes.
    pub suffixes: usize,
    /// Those that do not roll on its base by themselves.
    pub others: Vec<OtherMod>,
}

/// A modifier of an item that is not among those its base can roll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherMod {
    /// Its text as on the item.
    pub text: String,
    /// Prefix or suffix, when known.
    pub affix: Option<Affix>,
    /// Where it is from (`desecrated`), when that is known.
    pub origin: Option<&'static str>,
}

/// Where a modifier that does not roll by itself is from.
fn origin(kind: ModKind, name: &str) -> Option<&'static str> {
    match kind {
        ModKind::Desecrated => Some("desecrated"),
        ModKind::Crafted => Some("crafted"),
        _ if name.contains("Elevated") => Some("elevated"),
        _ if matches!(name, "Essences" | "of the Essence") => Some("from an essence"),
        _ => None,
    }
}

/// True when both templates have the same set of lines (order ignored).
fn same_lines(a: &str, b: &str) -> bool {
    let (mut a, mut b): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    a.sort_unstable();
    b.sort_unstable();
    !a.is_empty() && a == b
}

/// True when every item line has a line of the tier with the same template whose ranges
/// contain the item's values.
fn tier_contains(tier: &ModTier, item_lines: &[(&str, Vec<(f64, f64)>)]) -> bool {
    let tier_template = text_template(&tier.text);
    let tier_lines: Vec<(&str, Vec<(f64, f64)>)> = tier_template.lines().zip(tier.text.lines().map(text_ranges)).collect();
    !item_lines.is_empty()
        && item_lines.iter().all(|(template, values)| {
            tier_lines.iter().any(|(t, ranges)| {
                t == template
                    && ranges.len() == values.len()
                    && ranges.iter().zip(values).all(|(range, value)| value.0 >= range.0 - 1e-6 && value.1 <= range.1 + 1e-6)
            })
        })
}

/// The modifiers of a parsed item that occupy a prefix or suffix slot, one entry per
/// modifier (the lines of a hybrid modifier are joined with `\n`).
pub fn item_mod_lines(item: &ParsedItem) -> Vec<ItemModLine> {
    item_mods(item).into_iter().map(|(_, line)| line).collect()
}

/// [`item_mod_lines`], each with the (first) parsed modifier it was made from.
pub(crate) fn item_mods(item: &ParsedItem) -> Vec<(&Modifier, ItemModLine)> {
    let mut out: Vec<(&Modifier, ItemModLine)> = Vec::new();
    let raises = item.quality_type.is_some() && item.quality.is_some_and(|q| q > 0)
        || item.modifiers.iter().any(|m| m.text.to_lowercase().contains("modifier magnitudes"));
    for m in &item.modifiers {
        if !matches!(m.kind, ModKind::Explicit | ModKind::Fractured | ModKind::Crafted | ModKind::Desecrated) {
            continue;
        }
        if m.info.as_ref().is_some_and(|i| i.unique) {
            continue;
        }
        // Without the advanced format there is no annotation to tell which lines belong together.
        let joinable = m.info.is_some();
        // Tiers are told apart by what was rolled, before catalysts and the like.
        let rolled = m.rolled.as_ref().unwrap_or(&m.text);
        match out.last_mut() {
            Some((first, line)) if joinable && first.group == m.group && first.kind == m.kind => {
                line.text.push('\n');
                line.text.push_str(rolled);
            }
            _ => out.push((
                m,
                ItemModLine {
                    text: rolled.clone(),
                    name: m.info.as_ref().and_then(|i| i.name.clone()),
                    affix: m.info.as_ref().and_then(|i| i.affix),
                    crafted: m.kind == ModKind::Crafted,
                    raised: raises && m.info.is_none(),
                },
            )),
        }
    }
    out
}

/// The armour tag of a base with these defences: `str_dex_armour` for armour and evasion.
/// Tells apart bases that share a name but not their defences (Two-Toned Boots).
pub fn defence_tag(defences: &crate::item::Defences) -> Option<String> {
    let parts: Vec<&str> =
        [(defences.armour, "str"), (defences.evasion, "dex"), (defences.energy_shield, "int")].into_iter().filter(|(v, _)| v.is_some_and(|v| v > 0.0)).map(|(_, name)| name).collect();
    (!parts.is_empty()).then(|| format!("{}_armour", parts.join("_")))
}

/// PoE1 influence tags of an item class, to pass as `extra_tags` of
/// [`ModTable::for_base`]: `Body Armour` + Shaper gives `body_armour_shaper`, a
/// `Two Hand Sword` + Warlord gives `2h_sword_adjudicator`. Eldritch influences
/// (Searing Exarch, Eater of Worlds) only grant implicits and give nothing.
pub fn influence_tags(item_class: &str, influences: &[Influence]) -> Vec<String> {
    let class = match item_class {
        "Two Hand Sword" => "2h_sword".to_string(),
        "Two Hand Axe" => "2h_axe".to_string(),
        "Two Hand Mace" => "2h_mace".to_string(),
        "One Hand Sword" | "Thrusting One Hand Sword" => "sword".to_string(),
        "One Hand Axe" => "axe".to_string(),
        "One Hand Mace" => "mace".to_string(),
        other => other.to_lowercase().replace(' ', "_"),
    };
    influences
        .iter()
        .filter_map(|influence| {
            let suffix = match influence {
                Influence::Shaper => "shaper",
                Influence::Elder => "elder",
                Influence::Crusader => "crusader",
                Influence::Redeemer => "eyrie",
                Influence::Hunter => "basilisk",
                Influence::Warlord => "adjudicator",
                Influence::SearingExarch | Influence::EaterOfWorlds => return None,
            };
            Some(format!("{class}_{suffix}"))
        })
        .collect()
}

/// The tags of the modifiers PoE2's runes let an item roll besides those of its base: "Can roll
/// Marksman modifiers" gives `marksman`. To pass as `extra_tags` of [`ModTable::for_base`].
pub fn rune_tags(item: &ParsedItem) -> Vec<String> {
    let opened = |line: &str| {
        let line = line.trim().to_lowercase();
        line.strip_prefix("can roll ")?.strip_suffix(" modifiers").filter(|what| !what.is_empty() && !what.contains(' ')).map(str::to_owned)
    };
    if item.game != Game::Poe2 {
        return Vec::new();
    }
    item.modifiers.iter().flat_map(|m| m.text.lines()).filter_map(opened).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../testdata/reference/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn table(game: Game) -> ModTable {
        let g = game.short();
        ModTable::from_repoe(
            game,
            &fixture(&format!("{g}_base_items.json")),
            &fixture(&format!("{g}_mods.json")),
            &[&fixture(&format!("{g}_stat_translations.json"))],
        )
        .unwrap()
    }

    fn family<'a>(list: &'a [ModFamily], mod_type: &str) -> &'a ModFamily {
        list.iter().find(|f| f.mod_type == mod_type).unwrap_or_else(|| panic!("no family {mod_type}"))
    }

    fn line(text: &str, name: Option<&str>, affix: Option<Affix>) -> ItemModLine {
        ItemModLine { text: text.to_string(), name: name.map(str::to_string), affix, ..ItemModLine::default() }
    }

    #[test]
    fn gems_are_named_by_the_game_not_by_their_ids() {
        let bases = r#"{
            "Metadata/Items/Gems/SupportGemMagnifiedEffect": {"name": "Magnified Area I", "item_class": "Support Skill Gem", "domain": "undefined", "release_state": "released"},
            "Metadata/items/Gems/SkillGemSummonSpectre": {"name": "Spectre: {0}", "item_class": "Active Skill Gem", "domain": "undefined", "release_state": "released"},
            "Metadata/Items/Gems/SkillGemAxeChop": {"name": "[DNT-UNUSED] Axe Chop", "item_class": "Active Skill Gem", "domain": "undefined", "release_state": "released"},
            "Metadata/Items/Currency/CurrencyRerollRare": {"name": "Chaos Orb", "item_class": "StackableCurrency", "domain": "undefined", "release_state": "released"},
            "Metadata/Items/Rings/Ring1": {"name": "Iron Ring", "item_class": "Ring", "domain": "item", "release_state": "released"}
        }"#;
        let t = ModTable::from_repoe(Game::Poe2, bases, "{}", &[]).unwrap();
        for t in [ModTable::from_compact_json(&t.to_compact_json()).unwrap(), t] {
            assert_eq!(t.gem_name("Metadata/Items/Gems/SupportGemMagnifiedEffect"), Some("Magnified Area I"));
            // Saves write the folder in other ways than the game.
            assert_eq!(t.gem_name("Metadata/Items/Gem/SupportGemMagnifiedEffect"), Some("Magnified Area I"));
            assert_eq!(t.gem_name("SkillGemSummonSpectre"), Some("Spectre"));
            assert_eq!(t.gem_name("Metadata/Items/Gems/SkillGemAxeChop"), None);
            assert_eq!(t.gem_name("Metadata/Items/Currency/CurrencyRerollRare"), None);
        }
        // Path of Exile's ids do not tell its transfigured gems apart.
        assert_eq!(ModTable::from_repoe(Game::Poe1, bases, "{}", &[]).unwrap().gem_name("SupportGemMagnifiedEffect"), None);
    }

    #[test]
    fn markup_and_templates() {
        assert_eq!(strip_markup("+(5-8) to [Strength|Strength]"), "+(5-8) to Strength");
        assert_eq!(strip_markup("Adds 1 to 2 [Fire] damage to [Attack|Attacks]"), "Adds 1 to 2 Fire damage to Attacks");
        assert_eq!(strip_markup("odd [ bracket"), "odd [ bracket");
        assert_eq!(text_template("+(145-159) to maximum Life"), "# to maximum life");
        assert_eq!(text_template("+151 to maximum Life"), "# to maximum life");
        assert_eq!(text_template("(33-38)% increased Energy Shield\n(14-15)% increased  Stun and Block Recovery"), "#% increased energy shield\n#% increased stun and block recovery");
        assert_eq!(text_template("Regenerate 1.5 Life per second"), "regenerate # life per second");
        assert_eq!(text_ranges("Adds (5-7) to (11-13) Fire Damage, (60-50)% and 4"), vec![(5.0, 7.0), (11.0, 13.0), (50.0, 60.0), (4.0, 4.0)]);
    }

    #[test]
    fn poe1_body_armour_families_and_tiers() {
        let t = table(Game::Poe1);
        let mods = t.for_base("vaal regalia", None, &[]).unwrap();
        assert_eq!((mods.base.as_str(), mods.item_class.as_str(), mods.domain.as_str()), ("Vaal Regalia", "Body Armour", "item"));
        let life = family(&mods.prefixes, "IncreasedLife");
        assert_eq!(life.groups, ["IncreasedLife"]);
        assert_eq!(life.template, "# to maximum life");
        // Best first, numbered from 1, levels never increasing.
        assert_eq!(life.tiers[0].tier, 1);
        assert_eq!(life.tiers[0].rank as usize, life.tiers.len());
        assert!(life.tiers.windows(2).all(|w| w[0].required_level >= w[1].required_level && w[0].tier + 1 == w[1].tier));
        assert!(life.tiers.windows(2).all(|w| w[0].stats[0].max > w[1].stats[0].max));
        let vigorous = life.tiers.iter().find(|t| t.name == "Vigorous").unwrap();
        assert_eq!((vigorous.mod_id.as_str(), vigorous.required_level, vigorous.weight), ("IncreasedLife10", 73, 1000));
        assert_eq!(vigorous.text, "+(145-159) to maximum Life");
        // An energy shield base gets energy shield mods and no armour mods.
        assert!(mods.prefixes.iter().any(|f| f.template == "#% increased energy shield"));
        assert!(!mods.prefixes.iter().any(|f| f.template == "#% increased armour"));
        let plate = t.for_base("Astral Plate", None, &[]).unwrap();
        assert!(plate.prefixes.iter().any(|f| f.template == "#% increased armour"));
        // Every family holds one affix kind and at least one tier with a positive weight.
        for (list, affix) in [(&mods.prefixes, Affix::Prefix), (&mods.suffixes, Affix::Suffix)] {
            assert!(!list.is_empty());
            assert!(list.iter().all(|f| f.affix == affix && !f.tiers.is_empty() && f.tiers.iter().all(|t| t.weight > 0)));
        }
        assert!(t.for_base("No Such Base", None, &[]).is_none());
    }

    #[test]
    fn two_stat_mod_text_and_translation() {
        let t = table(Game::Poe1);
        let mods = t.for_base("Vaal Regalia", None, &[]).unwrap();
        let hybrid = family(&mods.prefixes, "LocalEnergyShieldAndStunRecoveryPercent");
        let djinn = hybrid.tiers.iter().find(|t| t.name == "Djinn's").unwrap();
        assert_eq!(djinn.text, "(33-38)% increased Energy Shield\n(14-15)% increased Stun and Block Recovery");
        // The same through this module's own translator.
        let tr = StatTranslations::from_json(&fixture("poe1_stat_translations.json")).unwrap();
        assert_eq!(tr.translate(&djinn.stats).text, djinn.text);
        // One entry fed by two stats, with both placeholders.
        let ring = t.for_base("Two-Stone Ring", None, &[]).unwrap();
        let fire = family(&ring.prefixes, "FireDamage");
        let smoking = fire.tiers.iter().find(|t| t.name == "Smoking").unwrap();
        assert_eq!(smoking.text, "Adds (5-7) to (11-13) Fire Damage to Attacks");
        assert_eq!(tr.translate(&smoking.stats), Translation { text: smoking.text.clone(), missing: vec![], unsupported: vec![] });
    }

    #[test]
    fn translation_handlers_and_fallback() {
        let json = r##"[
            {"ids":["regen_per_minute"],"English":[{"condition":[{}],"format":["#"],"index_handlers":[["per_minute_to_per_second"]],"string":"Regenerate {0} Life per second"}]},
            {"ids":["speed_+%"],"English":[
                {"condition":[{"min":1}],"format":["#"],"index_handlers":[[]],"string":"{0}% increased Speed"},
                {"condition":[{"max":-1}],"format":["#"],"index_handlers":[["negate"]],"string":"{0}% reduced Speed"}]},
            {"ids":["leech_permyriad"],"English":[{"condition":[{}],"format":["#"],"index_handlers":[["divide_by_one_hundred"]],"string":"{0}% of Damage Leeched as [Life|Life]"}]},
            {"ids":["duration_ms"],"English":[{"condition":[{}],"format":["+#"],"index_handlers":[["milliseconds_to_seconds_2dp_if_required"]],"string":"{0} seconds to Duration"}]},
            {"ids":["min_dmg","max_dmg","hidden"],"English":[{"condition":[{},{},{}],"format":["#","#","ignore"],"index_handlers":[[],[],[]],"string":"Adds {0} to {1} Damage"}]},
            {"ids":["max_res"],"English":[{"condition":[{}],"format":["#"],"index_handlers":[[]],"string":"{0}% maximum Player Resistances"}]},
            {"ids":["charges_per_minute"],"English":[{"condition":[{}],"format":["#"],"index_handlers":[["per_minute_to_per_second_2dp"]],"string":"Gains {0} Charges per Second"}]},
            {"ids":["keystone"],"English":[{"condition":[{}],"format":["#"],"index_handlers":[["passive_hash"]],"string":"Grants {0}"}]}
        ]"##;
        let tr = StatTranslations::from_json(json).unwrap();
        let stat = |id: &str, min: f64, max: f64| ModStat { id: id.to_string(), min, max };
        let text = |stats: &[ModStat]| tr.translate(stats).text;
        assert_eq!(text(&[stat("regen_per_minute", 90.0, 150.0)]), "Regenerate (1.5-2.5) Life per second");
        assert_eq!(text(&[stat("speed_+%", 10.0, 15.0)]), "(10-15)% increased Speed");
        assert_eq!(text(&[stat("speed_+%", -15.0, -10.0)]), "(15-10)% reduced Speed");
        assert_eq!(text(&[stat("leech_permyriad", 20.0, 40.0)]), "(0.2-0.4)% of Damage Leeched as Life");
        assert_eq!(text(&[stat("duration_ms", 1500.0, 1500.0)]), "+1.5 seconds to Duration");
        assert_eq!(text(&[stat("min_dmg", 1.0, 2.0), stat("max_dmg", 3.0, 3.0), stat("hidden", 1.0, 1.0)]), "Adds (1-2) to 3 Damage");
        // A zero roll shows nothing and is not an error.
        assert_eq!(tr.translate(&[stat("speed_+%", 0.0, 0.0)]), Translation::default());
        // Lookup handlers and unknown stats are reported, never guessed.
        assert_eq!(tr.translate(&[stat("keystone", 5.0, 5.0)]).unsupported, ["keystone"]);
        // Negative ranges and fixed decimals follow the game's notation.
        assert_eq!(text(&[stat("max_res", -10.0, -8.0)]), "-(10-8)% maximum Player Resistances");
        assert_eq!(text(&[stat("charges_per_minute", 12.0, 12.0)]), "Gains 0.20 Charges per Second");
        // A hidden stat next to a displayed one does not get in the way.
        let both = tr.translate(&[stat("speed_+%", 10.0, 10.0), stat("hidden_flag", 1.0, 1.0)]);
        assert_eq!((both.text.as_str(), both.missing.as_slice(), both.unsupported.is_empty()), ("10% increased Speed", &["hidden_flag".to_string()][..], true));
        assert_eq!(tr.translate(&[stat("nope", 1.0, 2.0)]).missing, ["nope"]);
        assert_eq!(fallback_text(&[stat("no_pe_%", 1.0, 2.0), stat("flag", 1.0, 1.0)]), "[no text in the game data] no pe %: 1-2\n[no text in the game data] flag: 1");
        // Filtered loading keeps only what is asked for.
        let mut some = StatTranslations::new();
        assert_eq!(some.add_json(json, |id| id == "max_dmg").unwrap(), 1);
        assert_eq!(some.len(), 1);
    }

    #[test]
    fn missing_upstream_text_is_translated_or_falls_back() {
        let bases = fixture("poe1_base_items.json");
        let mods = r#"{
            "A1":{"domain":"item","generation_type":"prefix","groups":["G"],"name":"Hale","required_level":1,"type":"T",
                  "spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[{"id":"base_maximum_life","min":10,"max":19}]},
            "A2":{"domain":"item","generation_type":"suffix","groups":["H"],"name":"of X","required_level":1,"type":"U",
                  "spawn_weights":[{"tag":"ring","weight":1000}],"stats":[{"id":"no_such_stat","min":1,"max":3}]}
        }"#;
        let t = ModTable::from_repoe(Game::Poe1, &bases, mods, &[&fixture("poe1_stat_translations.json")]).unwrap();
        assert_eq!(t.coverage(), Coverage { mods: 2, upstream: 0, translated: 1, fallback: 1 });
        assert_eq!((t.mods()[0].text.as_str(), t.mods()[0].text_source), ("+(10-19) to maximum Life", TextSource::Translated));
        assert_eq!((t.mods()[1].text.as_str(), t.mods()[1].text_source), ("[no text in the game data] no such stat: 1-3", TextSource::Fallback));
        assert!(ModTableBuilder::new(Game::Poe1).add_mods(mods).is_err());
        assert!(ModTable::from_repoe(Game::Poe1, "[]", mods, &[]).is_err());
    }

    /// The export marks the modifiers of every influence but the Hunter's, whose orb asks for them.
    #[test]
    fn hunter_modifiers_are_influence_modifiers() {
        let mods = r#"{"H":{"domain":"item","generation_type":"prefix","groups":["G"],"name":"Hunter's","required_level":68,"type":"T","text":"x",
            "implicit_tags":["chaos"],"spawn_weights":[{"tag":"ring_basilisk","weight":500},{"tag":"default","weight":0}],"stats":[]}}"#;
        let t = ModTable::from_repoe(Game::Poe1, &fixture("poe1_base_items.json"), mods, &[]).unwrap();
        assert_eq!(t.mods()[0].tags, ["chaos", "influence_mod"]);
    }

    /// Ordinary and influence tiers that share a type and group (such as MinionDamage on a Redeemer
    /// Bone Ring) stay in separate families so influence orbs and Harvest see the influence tiers.
    #[test]
    fn influence_tiers_do_not_merge_into_ordinary_families() {
        let mods = r#"{
            "Normal":{"domain":"item","generation_type":"prefix","groups":["MinionDamage"],"name":"Ruling","required_level":1,"type":"MinionDamage","text":"Minions deal (10-15)% increased Damage",
                "implicit_tags":["minion","damage"],"spawn_weights":[{"tag":"ring","weight":1000},{"tag":"default","weight":0}],"stats":[]},
            "Redeemer":{"domain":"item","generation_type":"prefix","groups":["MinionDamage"],"name":"Redeemer's","required_level":68,"type":"MinionDamage","text":"Minions deal (20-25)% increased Damage",
                "implicit_tags":["minion","damage","influence_mod"],"spawn_weights":[{"tag":"ring_eyrie","weight":500},{"tag":"default","weight":0}],"stats":[]}
        }"#;
        let t = ModTable::from_repoe(Game::Poe1, &fixture("poe1_base_items.json"), mods, &[]).unwrap();
        let bm = t.for_base("Paua Ring", Some(86), &["ring_eyrie"]).unwrap();
        assert_eq!(bm.prefixes.len(), 2);
        assert!(bm.prefixes.iter().any(|f| !f.tags.iter().any(|t| t == "influence_mod") && f.tiers.len() == 1));
        assert!(bm.prefixes.iter().any(|f| f.tags.iter().any(|t| t == "influence_mod") && f.tiers.len() == 1));
    }

    /// The export keeps apart from the text that the stronger eldritch implicits need a boss nearby.
    #[test]
    fn eldritch_implicits_say_when_they_work() {
        let t = table(Game::Poe1);
        for (boss, words) in [("unique_monster", "While a Unique Enemy is in your Presence, "), ("celestial_boss", "While a Pinnacle Atlas Boss is in your Presence, ")] {
            let stat = format!("local_influence_mod_requires_{boss}_presence");
            let mods: Vec<&ModEntry> = t.mods().iter().filter(|m| m.stats.iter().any(|s| s.id == stat)).collect();
            assert!(mods.len() > 50 && mods.iter().all(|m| m.text.starts_with(words)), "{boss}: {}", mods.len());
        }
        // They are modifiers of their own, not tiers of the plain one.
        let gloves = t.for_base("Sorcerer Gloves", None, &[]).unwrap();
        let of = t.pool(pools::EXARCH, &gloves, None, &[]);
        let mut speed: Vec<&str> = of.prefixes.iter().map(|f| f.template.as_str()).filter(|f| f.ends_with("#% increased attack speed")).collect();
        speed.sort_unstable();
        assert_eq!(speed, ["#% increased attack speed", "while a pinnacle atlas boss is in your presence, #% increased attack speed", "while a unique enemy is in your presence, #% increased attack speed"]);
    }

    /// The export says what a Time-Lost jewel's modifiers give, but not that they give it to passive
    /// skills, nor to which.
    #[test]
    fn radius_jewels_say_which_passives_they_are_for() {
        let bases = r#"{"J":{"name":"Time-Lost Ruby","domain":"misc","item_class":"Jewel","tags":["jewel","str_radius_jewel","radius_jewel","default"],"drop_level":20,"release_state":"released"}}"#;
        let entry = |id: &str, kind: &str, name: &str, text: &str| {
            format!(r#""{id}":{{"domain":"misc","generation_type":"{kind}","groups":["{id}"],"name":"{name}","required_level":1,"type":"{id}","text":"{text}","spawn_weights":[{{"tag":"radius_jewel","weight":1}}],"stats":[]}}"#)
        };
        let mods = [
            entry("JewelRadiusTotemDamage", "prefix", "Shaman's", "(2-3)% increased [Totem|Totem] Damage"),
            entry("JewelRadiusBleedingEffect", "prefix", "Haemorrhaging", "(4-6)% increased [BuffMagnitude|Magnitude] of [Bleeding|Bleeding] you inflict"),
            entry("JewelRadiusMaceStun", "suffix", "of Thumping", "(8-12)% increased [Stun|Stun Buildup] with [Mace|Maces]"),
            entry("JewelRadiusSmallNodeEffect", "suffix", "of Potency", "(16-24)% increased Effect of [SmallPassive|Small Passive] Skills in Radius"),
        ];
        let t = ModTable::from_repoe(Game::Poe2, bases, &format!("{{{}}}", mods.join(",")), &[]).unwrap();
        let text = |id: &str| t.mod_by_id(id).unwrap().text.clone();
        assert_eq!(text("JewelRadiusTotemDamage"), "Small Passive Skills in Radius also grant (2-3)% increased Totem Damage");
        assert_eq!(text("JewelRadiusMaceStun"), "Notable Passive Skills in Radius also grant (8-12)% increased Stun Buildup with Maces");
        assert_eq!(text("JewelRadiusSmallNodeEffect"), "(16-24)% increased Effect of Small Passive Skills in Radius");
        // A jewel copied from the game is recognised by it.
        let api = |what: &str| fixture(&format!("../api/trade2_data_{what}.json"));
        let data = crate::GameData::from_json(Game::Poe2, &api("stats"), &api("items"), &api("static")).unwrap();
        let jewel = crate::parse_item(&fixture("../items/poe2/jewel_fulgent_shard.txt"), Game::Poe2, &data).unwrap();
        let mut mods = t.for_base(&jewel.base_type, jewel.item_level, &[]).unwrap();
        assert_eq!(mods.mark_item(&jewel), ItemMarks { prefixes: 2, suffixes: 1, others: Vec::new() });
    }

    /// The list is whole and says `Small` or `Notable` of every modifier in it.
    #[test]
    fn the_radius_jewel_list_is_read() {
        assert_eq!(RADIUS_JEWELS.len(), include_str!("modref/radius_jewels.tsv").lines().count());
        assert!(RADIUS_JEWELS.len() > 180 && RADIUS_JEWELS.keys().all(|id| id.contains("JewelRadius") || id.contains("RadiusJewel")));
        assert!(include_str!("modref/radius_jewels.tsv").lines().all(|l| l.ends_with("\tsmall") || l.ends_with("\tnotable")));
    }

    /// PoE1's influence modifiers share one name, and some of one level are no tiers of each other.
    #[test]
    fn a_name_several_modifiers_have_does_not_settle_it() {
        let bases = r#"{"H":{"name":"Hubris Circlet","domain":"item","item_class":"Helmet","tags":["int_armour","helmet","armour","default"],"drop_level":69,"release_state":"released"}}"#;
        let entry = |id: &str, kind: &str, level: u32, text: &str| {
            format!(
                r#""{id}":{{"domain":"item","generation_type":"suffix","groups":["{kind}"],"name":"of the Hunt","required_level":{level},"type":"{kind}","text":"{text}","spawn_weights":[{{"tag":"helmet_basilisk","weight":500}}],"stats":[]}}"#
            )
        };
        let mods = [
            entry("Aura1", "ChaosAura", 85, r"Enemies within 6 metres have -9% to Chaos Resistance\n-9% to Chaos Resistance"),
            entry("Int1", "Intelligence", 68, "(6-8)% increased Intelligence"),
            entry("Int2", "Intelligence", 75, "(9-10)% increased Intelligence"),
            entry("Igniting", "SingleConflux", 80, "You have Igniting Conflux for 3 seconds every 8 seconds"),
            entry("Chilling", "SingleConflux", 80, "You have Chilling Conflux for 3 seconds every 8 seconds"),
            entry("Shocking", "SingleConflux", 80, "You have Shocking Conflux for 3 seconds every 8 seconds"),
        ];
        let t = ModTable::from_repoe(Game::Poe1, bases, &format!("{{{}}}", mods.join(",")), &[]).unwrap();
        let mut helmet = t.for_base("Hubris Circlet", Some(85), &["helmet_basilisk"]).unwrap();
        let confluxes: Vec<usize> = helmet.suffixes.iter().filter(|f| f.mod_type == "SingleConflux").map(|f| f.tiers.len()).collect();
        assert_eq!(confluxes, [1, 1, 1]);
        let hunt = |text: &str| line(text, Some("of the Hunt"), Some(Affix::Suffix));
        let hits = helmet.mark_existing(&[
            hunt("You have Shocking Conflux for 3 seconds every 8 seconds"),
            hunt("7% increased Intelligence"),
            // Rolled when the numbers were others, so either of the two.
            hunt("12% increased Intelligence"),
            hunt("Something nobody can roll"),
        ]);
        assert_eq!(helmet.suffixes[hits[0].unwrap().family].tiers[hits[0].unwrap().tier.unwrap()].mod_id, "Shocking");
        assert_eq!(helmet.suffixes[hits[1].unwrap().family].tiers[hits[1].unwrap().tier.unwrap()].mod_id, "Int1");
        assert_eq!((hits[2].unwrap().family, hits[2].unwrap().tier), (hits[1].unwrap().family, None));
        assert!(hits[3].is_none(), "{:?}", hits[3]);
        assert_eq!(helmet.suffixes.iter().filter(|f| f.present).count(), 2);
    }

    /// Tiers that are worded otherwise than the best one are found as well.
    #[test]
    fn an_additional_arrow_is_a_tier_of_two_additional_arrows() {
        let bases = r#"{"B":{"name":"Spine Bow","domain":"item","item_class":"Bow","tags":["bow","default"],"drop_level":64,"release_state":"released"}}"#;
        let mods = r#"{
            "Arrow1":{"domain":"item","generation_type":"suffix","groups":["AdditionalArrows"],"name":"of Splintering","required_level":70,"type":"AdditionalArrows","text":"Bow Attacks fire an additional Arrow","spawn_weights":[{"tag":"bow","weight":1000}],"stats":[]},
            "Arrow2":{"domain":"item","generation_type":"suffix","groups":["AdditionalArrows"],"name":"of Many","required_level":86,"type":"AdditionalArrows","text":"Bow Attacks fire 2 additional Arrows","spawn_weights":[{"tag":"bow","weight":100}],"stats":[]}
        }"#;
        let t = ModTable::from_repoe(Game::Poe1, bases, mods, &[]).unwrap();
        for (text, name, id) in [("Bow Attacks fire an additional Arrow", "of Splintering", "Arrow1"), ("Bow Attacks fire 2 additional Arrows", "of Many", "Arrow2")] {
            for line in [line(text, None, None), line(text, Some(name), Some(Affix::Suffix))] {
                let mut bow = t.for_base("Spine Bow", Some(86), &[]).unwrap();
                assert_eq!(bow.suffixes.len(), 1);
                let hit = bow.mark_existing(std::slice::from_ref(&line))[0].unwrap();
                assert_eq!(bow.suffixes[0].tiers[hit.tier.unwrap()].mod_id, id, "{line:?}");
            }
        }
    }

    /// A copy without details: what its numbers leave open is said, not guessed.
    #[test]
    fn a_tier_is_told_only_where_one_fits() {
        let bases = fixture("poe1_base_items.json");
        let entry = |id: &str, level: u32, range: &str| {
            format!(r#""{id}":{{"domain":"item","generation_type":"suffix","groups":["Strength"],"name":"{id}","required_level":{level},"type":"Strength","text":"+({range}) to Strength","spawn_weights":[{{"tag":"ring","weight":1000}}],"stats":[]}}"#)
        };
        let mods = format!("{{{},{},{}}}", entry("of the Lion", 55, "38-42"), entry("of the Goliath", 44, "33-39"), entry("of the Bear", 22, "23-27"));
        let t = ModTable::from_repoe(Game::Poe1, &bases, &mods, &[]).unwrap();
        let ring = || t.for_base("Paua Ring", Some(84), &[]).unwrap();
        let mut plain = ring();
        let hit = plain.mark_existing(&[line("+38 to Strength", None, None)])[0].unwrap();
        assert_eq!((hit.tier, hit.between), (None, Some((0, 1))));
        assert_eq!((plain.suffixes[0].present_tier, plain.suffixes[0].present_between), (None, Some((0, 1))));
        assert_eq!(ring().mark_existing(&[line("+40 to Strength", None, None)])[0].unwrap().tier, Some(0));
        // The name tells them apart.
        assert_eq!(ring().mark_existing(&[line("+38 to Strength", Some("of the Goliath"), Some(Affix::Suffix))])[0].unwrap().tier, Some(1));
        // A catalyst raised 27 to 32, and 33 would be 40: the numbers on the item are not those of the tiers.
        let raised = ItemModLine { raised: true, ..line("+40 to Strength", None, None) };
        let hit = ring().mark_existing(&[raised])[0].unwrap();
        assert_eq!((hit.tier, hit.between), (None, None));
        let api = |what: &str| fixture(&format!("../api/trade_data_{what}.json"));
        let data = crate::GameData::from_json(Game::Poe1, &api("stats"), &api("items"), &api("static")).unwrap();
        let catalysed = "Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nQuality (Attribute Modifiers): +20% (augmented)\n--------\nItem Level: 84\n--------\n+40 to Strength";
        assert!(item_mod_lines(&crate::parse_item(catalysed, Game::Poe1, &data).unwrap())[0].raised);
        assert!(!item_mod_lines(&crate::parse_item(&catalysed.replace(" (Attribute Modifiers)", ""), Game::Poe1, &data).unwrap())[0].raised);
    }

    /// Runes that open a pool of modifiers: the item says so in a line of its own.
    #[test]
    fn runes_open_pools() {
        let api = |what: &str| fixture(&format!("../api/trade2_data_{what}.json"));
        let data = crate::GameData::from_json(Game::Poe2, &api("stats"), &api("items"), &api("static")).unwrap();
        let gloves = "Item Class: Gloves\nRarity: Rare\nDoom Grip\nStitched Gloves\n--------\nItem Level: 80\n--------\nCan roll Marksman modifiers (rune)\n--------\n\
                      { Prefix Modifier \"Kolr's\" (Tier: 1) — Damage }\n25(21-30)% increased Projectile Damage";
        let item = crate::parse_item(gloves, Game::Poe2, &data).unwrap();
        assert_eq!(rune_tags(&item), ["marksman"]);
        let bases = r#"{"G":{"name":"Stitched Gloves","domain":"item","item_class":"Gloves","tags":["int_armour","gloves","armour","default"],"drop_level":16,"release_state":"released"}}"#;
        let mods = r#"{"M2":{"domain":"item","generation_type":"prefix","groups":["ProjectileDamage"],"name":"Kolr's","required_level":65,"type":"ProjectileDamage","text":"(21-30)% increased [Projectile] Damage",
            "spawn_weights":[{"tag":"marksman","weight":1},{"tag":"default","weight":0}],"stats":[]}}"#;
        let t = ModTable::from_repoe(Game::Poe2, bases, mods, &[]).unwrap();
        assert!(t.for_base("Stitched Gloves", Some(80), &[]).unwrap().prefixes.is_empty());
        let mut opened = t.for_base("Stitched Gloves", Some(80), &["marksman"]).unwrap();
        assert_eq!(opened.mark_item(&item), ItemMarks { prefixes: 1, suffixes: 0, others: Vec::new() });
        assert_eq!(opened.prefixes[0].present_tier, Some(0));
    }

    #[test]
    fn filters_non_affix_mods() {
        let t = table(Game::Poe1);
        // The fixture holds one of each: unique, corrupted implicit, bench craft, essence-only, zero weight.
        for id in ["StrengthUniqueRing2", "MovementVelocityCorrupted", "LifeCrafted1__", "StrengthEssence7_", "IncreasedLifeEssence1_"] {
            assert!(fixture("poe1_mods.json").contains(&format!("\"{id}\"")), "{id} missing from fixture");
            assert!(!t.mods().iter().any(|m| m.id == id), "{id} must be filtered");
        }
        assert!(t.mods().iter().all(|m| m.domain == "area" || m.spawn_weights.iter().any(|(_, w)| *w > 0)));
        assert!(t.mods().iter().any(|m| m.domain == "area" && m.spawn_weights.is_empty()));
        assert_eq!(t.coverage().mods, t.mods().len());
        assert_eq!(t.coverage().upstream, t.mods().len());
        assert!(t.base("Exalted Orb").is_none());
        // PoE Royale's event mods carry weights but never roll in a league.
        let mut mods: serde_json::Value = serde_json::from_str(&fixture("poe1_mods.json")).unwrap();
        let kept = t.mods().iter().find(|m| m.domain == "item").unwrap().id.clone();
        let copy = mods[&kept].clone();
        mods[format!("{kept}Royale")] = copy;
        let royale = ModTable::from_repoe(Game::Poe1, &fixture("poe1_base_items.json"), &mods.to_string(), &[&fixture("poe1_stat_translations.json")]).unwrap();
        assert!(!royale.mods().iter().any(|m| m.id.contains("Royale")));
    }

    #[test]
    fn item_level_gating() {
        let t = table(Game::Poe1);
        let mods = t.for_base("Vaal Regalia", Some(70), &[]).unwrap();
        let life = family(&mods.prefixes, "IncreasedLife");
        assert!(life.tiers.iter().all(|t| t.allowed == (t.required_level <= 70)));
        assert!(life.tiers.iter().any(|t| !t.allowed) && life.tiers.iter().any(|t| t.allowed));
        // Numbering does not change with the item level.
        let all = t.for_base("Vaal Regalia", None, &[]).unwrap();
        let life_all = family(&all.prefixes, "IncreasedLife");
        assert!(life_all.tiers.iter().all(|t| t.allowed));
        assert_eq!(life.tiers.iter().map(|t| t.tier).collect::<Vec<_>>(), life_all.tiers.iter().map(|t| t.tier).collect::<Vec<_>>());
        let best = life.best_allowed().unwrap();
        assert!(best.required_level <= 70 && best.tier > 1);
        assert!(mods.total_weight(Affix::Prefix) < all.total_weight(Affix::Prefix));
        assert!(life.allowed_weight() < life_all.allowed_weight());
    }

    #[test]
    fn ring_and_influence_tags() {
        let t = table(Game::Poe1);
        let ring = t.for_base("Two-Stone Ring", Some(84), &[]).unwrap();
        assert_eq!(ring.item_class, "Ring");
        assert!(ring.suffixes.iter().any(|f| f.template == "#% to fire resistance"));
        // Rings do not roll local defences.
        assert!(!ring.prefixes.iter().any(|f| f.template.contains("increased energy shield\n")));
        let life = family(&ring.prefixes, "IncreasedLife");
        let body = t.for_base("Vaal Regalia", None, &[]).unwrap();
        // The top life tiers are body armour / shield only, so T1 on a ring is a lower mod.
        assert!(life.tiers[0].required_level < family(&body.prefixes, "IncreasedLife").tiers[0].required_level);
        assert_eq!(life.tiers[0].tier, 1);
        // Influence mods appear only with the influence tag.
        let tags = influence_tags("Ring", &[Influence::Shaper, Influence::SearingExarch]);
        assert_eq!(tags, ["ring_shaper"]);
        let shaped = t.for_base("Two-Stone Ring", Some(84), &["ring_shaper"]).unwrap();
        let count = |m: &BaseMods| m.prefixes.len() + m.suffixes.len();
        assert!(count(&shaped) > count(&ring));
        assert_eq!(shaped.tags[0], "ring_shaper");
        assert_eq!(influence_tags("Two Hand Sword", &[Influence::Warlord, Influence::Hunter]), ["2h_sword_adjudicator", "2h_sword_basilisk"]);
        assert_eq!(influence_tags("Body Armour", &[Influence::Redeemer]), ["body_armour_eyrie"]);
    }

    /// The three Two-Toned Boots share a name; the item's defences tell which it is.
    #[test]
    fn same_named_bases_are_told_apart_by_their_defences() {
        let mut bases: serde_json::Value = serde_json::from_str(&fixture("poe1_base_items.json")).unwrap();
        let (key, boots) = bases.as_object().unwrap().iter().find(|(_, b)| b["item_class"] == "Body Armour").map(|(k, b)| (k.clone(), b.clone())).unwrap();
        for (i, tag) in ["dex_int_armour", "str_dex_armour", "str_int_armour"].into_iter().enumerate() {
            let mut b = boots.clone();
            b["name"] = "Two-Toned Boots".into();
            b["tags"] = serde_json::json!([tag, "body_armour", "armour", "default"]);
            bases[format!("{key}TwoToned{i}")] = b;
        }
        let t = ModTable::from_repoe(Game::Poe1, &bases.to_string(), &fixture("poe1_mods.json"), &[&fixture("poe1_stat_translations.json")]).unwrap();
        let defences = crate::item::Defences { armour: Some(120.0), evasion: Some(110.0), ..Default::default() };
        let tag = defence_tag(&defences);
        assert_eq!(tag.as_deref(), Some("str_dex_armour"));
        assert_eq!(t.base_tagged("two-toned boots", tag.as_deref()).unwrap().tags[0], "str_dex_armour");
        assert_eq!(t.base_tagged("Two-Toned Boots", None).unwrap().tags[0], "dex_int_armour");
        assert_eq!(t.for_base_tagged("Two-Toned Boots", Some("str_int_armour"), Some(80), &[]).unwrap().tags[0], "str_int_armour");
        assert_eq!(defence_tag(&crate::item::Defences::default()), None);
    }

    #[test]
    fn marks_existing_mods() {
        let t = table(Game::Poe1);
        let mut mods = t.for_base("Vaal Regalia", Some(86), &[]).unwrap();
        let hits = mods.mark_existing(&[
            // Advanced copy: name and affix known.
            line("+151 to maximum Life", Some("Vigorous"), Some(Affix::Prefix)),
            // Hybrid modifier, simple text only.
            line("35% increased Energy Shield\n14% increased Stun and Block Recovery", None, None),
            // Plain text, tier found from the value.
            line("+46% to Fire Resistance", None, None),
            // Cannot roll on a body armour.
            line("Adds 5 to 11 Fire Damage to Attacks", None, None),
        ]);
        let life = hits[0].unwrap();
        assert!(life.by_name && life.affix == Affix::Prefix);
        let fam = &mods.prefixes[life.family];
        assert_eq!(fam.mod_type, "IncreasedLife");
        assert!(fam.present);
        assert_eq!(fam.tiers[fam.present_tier.unwrap()].mod_id, "IncreasedLife10");

        let hybrid = hits[1].unwrap();
        assert!(!hybrid.by_name);
        let fam = &mods.prefixes[hybrid.family];
        assert_eq!(fam.mod_type, "LocalEnergyShieldAndStunRecoveryPercent");
        assert_eq!(fam.tiers[hybrid.tier.unwrap()].name, "Djinn's");

        let res = hits[2].unwrap();
        assert_eq!(res.affix, Affix::Suffix);
        let fam = &mods.suffixes[res.family];
        assert_eq!(fam.template, "#% to fire resistance");
        let tier = &fam.tiers[res.tier.unwrap()];
        assert!(text_ranges(&tier.text)[0].0 <= 46.0 && text_ranges(&tier.text)[0].1 >= 46.0);

        assert!(hits[3].is_none());
        assert_eq!(mods.prefixes.iter().chain(&mods.suffixes).filter(|f| f.present).count(), 3);
        // The single-line energy shield family is not confused with the hybrid one.
        assert!(!family(&mods.prefixes, "LocalEnergyShieldPercent").present);

        // A plain copy puts a hybrid modifier's lines apart; they are taken together again.
        let mut split = t.for_base("Vaal Regalia", Some(86), &[]).unwrap();
        let hits = split.mark_existing(&[line("35% increased Energy Shield", None, None), line("14% increased Stun and Block Recovery", None, None), line("+46% to Fire Resistance", None, None)]);
        assert_eq!(hits[0], hits[1]);
        assert_eq!(split.prefixes[hits[0].unwrap().family].mod_type, "LocalEnergyShieldAndStunRecoveryPercent");
        assert!(split.suffixes.iter().filter(|f| f.present).all(|f| f.template == "#% to fire resistance"), "no stun recovery suffix");

        // A bench craft takes the family's place at none of its tiers.
        let mut crafted = t.for_base("Vaal Regalia", Some(86), &[]).unwrap();
        let hit = crafted.mark_existing(&[ItemModLine { crafted: true, ..line("+60 to maximum Life", Some("Upgraded"), Some(Affix::Prefix)) }])[0].unwrap();
        let fam = &crafted.prefixes[hit.family];
        assert_eq!((fam.mod_type.as_str(), fam.present, fam.present_tier, hit.tier), ("IncreasedLife", true, None, None));
    }

    #[test]
    fn compact_round_trip() {
        for game in Game::ALL {
            let t = table(game).of_version(Some("3.30.0.6".into()));
            let json = t.to_compact_json();
            assert_eq!(ModTable::from_compact_json(&json).unwrap(), t);
            let raw = fixture(&format!("{}_mods.json", game.short())).len();
            assert!(json.len() < raw, "{game:?}: compact {} >= raw {raw}", json.len());
        }
        let other = table(Game::Poe1).to_compact_json().replacen(&format!("\"version\":{COMPACT_VERSION}"), "\"version\":0", 1);
        assert!(ModTable::from_compact_json(&other).is_err());
        assert!(ModTable::from_compact_json("{").is_err());
        // The form before crafting: no recipes, and marked as such.
        let mut old: serde_json::Value = serde_json::from_str(&table(Game::Poe1).to_compact_json()).unwrap();
        old["version"] = 2.into();
        old.as_object_mut().unwrap().remove("recipes");
        let old = ModTable::from_compact_json(&old.to_string()).unwrap();
        assert!(old.is_outdated() && !table(Game::Poe1).is_outdated());
        assert_eq!(old.for_base("Vaal Regalia", Some(86), &[]), table(Game::Poe1).for_base("Vaal Regalia", Some(86), &[]));
    }

    #[test]
    fn bases_keep_what_local_modifiers_raise() {
        let t = table(Game::Poe1);
        assert_eq!(t.base("Vaal Regalia").unwrap().props, BaseProps { energy_shield: Some((171, 197)), ..BaseProps::default() });
        assert_eq!(t.base("Imbued Wand").unwrap().props, BaseProps { physical: Some((27, 50)), attack_time: Some(625), crit: Some(800), ..BaseProps::default() });
        assert_eq!(table(Game::Poe2).base("Feathered Raiment").unwrap().props, BaseProps { energy_shield: Some((153, 153)), ..BaseProps::default() });
    }

    #[test]
    fn poe2_base() {
        let t = table(Game::Poe2);
        assert_eq!(t.game(), Game::Poe2);
        let mods = t.for_base("Feathered Raiment", Some(60), &[]).unwrap();
        assert_eq!(mods.item_class, "Body Armour");
        let life = family(&mods.prefixes, "IncreasedLife");
        // Markup is stripped from PoE2 text.
        assert!(mods.prefixes.iter().chain(&mods.suffixes).flat_map(|f| &f.tiers).all(|t| !t.text.contains('[') && !t.text.is_empty()));
        let fecund = life.tiers.iter().find(|t| t.name == "Fecund").unwrap();
        assert_eq!((fecund.text.as_str(), fecund.required_level, fecund.allowed), ("+(150-174) to maximum Life", 65, false));
        assert!(life.tiers.windows(2).all(|w| w[0].required_level >= w[1].required_level));
        // PoE2 numbers tiers upwards in game: rank 1 is the worst tier.
        let worst = life.tiers.last().unwrap();
        assert_eq!((worst.rank, worst.tier as usize), (1, life.tiers.len()));
        // The export carries no real weights for PoE2.
        assert!(life.tiers.iter().all(|t| t.weight == 1));
        // Jewels live in the `misc` domain there.
        let jewel = t.for_base("Sapphire", None, &[]).unwrap();
        assert_eq!(jewel.domain, "misc");
        assert!(!jewel.prefixes.is_empty() && !jewel.suffixes.is_empty());
        let ring = t.for_base("Sapphire Ring", None, &[]).unwrap();
        let mut ring = ring;
        let hit = ring.mark_existing(&[line("Adds 7 to 12 Fire damage to Attacks", None, None)])[0].unwrap();
        assert_eq!(ring.prefixes[hit.family].tiers[hit.tier.unwrap()].name, "Smoking");
    }

    /// Items copied from the game, parsed by the real parser, against the reference table.
    #[test]
    fn marks_mods_of_real_parsed_items() {
        let api = |prefix: &str, what: &str| fixture(&format!("../api/{prefix}_data_{what}.json"));
        let item = |game: Game, prefix: &str, file: &str| {
            let data = crate::GameData::from_json(game, &api(prefix, "stats"), &api(prefix, "items"), &api(prefix, "static")).unwrap();
            crate::parse_item(&fixture(&format!("../items/{file}")), game, &data).unwrap()
        };
        // PoE1, advanced copy: every explicit modifier is found by name, with its tier.
        let ring = item(Game::Poe1, "trade", "poe1/accessory_victory_eye.txt");
        let lines = item_mod_lines(&ring);
        assert_eq!(lines.iter().map(|l| l.name.as_deref().unwrap_or("")).collect::<Vec<_>>(), ["Annealed", "Arcing", "of Talent", "of the Walrus"]);
        let mut mods = table(Game::Poe1).for_base(&ring.base_type, ring.item_level, &[]).unwrap();
        assert_eq!(mods.base, "Paua Ring");
        let hits = mods.mark_existing(&lines);
        assert!(hits.iter().all(|h| h.is_some_and(|h| h.by_name && h.tier.is_some())), "{hits:?}");
        let present: Vec<(&str, &str)> = mods
            .prefixes
            .iter()
            .chain(&mods.suffixes)
            .filter(|f| f.present)
            .map(|f| (f.tiers[f.present_tier.unwrap()].name.as_str(), f.template.as_str()))
            .collect();
        assert_eq!(
            present,
            [
                ("Annealed", "adds # to # physical damage to attacks"),
                ("Arcing", "adds # to # lightning damage to attacks"),
                ("of Talent", "#% increased cast speed"),
                ("of the Walrus", "#% to cold resistance"),
            ]
        );
        // The rolled values sit inside the range of the tier found.
        let walrus = mods.suffixes.iter().find(|f| f.present && f.template == "#% to cold resistance").unwrap();
        assert_eq!(walrus.tiers[walrus.present_tier.unwrap()].text, "+(30-35)% to Cold Resistance");
        assert_eq!(mods.mark_item(&ring), ItemMarks { prefixes: 2, suffixes: 2, others: Vec::new() });

        // PoE1, simple copy: no names, matched by text; the veiled line matches nothing.
        let plain = item(Game::Poe1, "trade", "poe1/synthetic_synthesised_ring.txt");
        let mut mods = table(Game::Poe1).for_base("Two-Stone Ring", plain.item_level, &[]).unwrap();
        let lines = item_mod_lines(&plain);
        let hits = mods.mark_existing(&lines);
        let found: Vec<&str> = lines.iter().zip(&hits).filter(|(_, h)| h.is_some()).map(|(l, _)| l.text.as_str()).collect();
        assert_eq!(found, ["+64 to maximum Life", "+38 to Intelligence", "+31% to Lightning Resistance", "+14% to Chaos Resistance"]);
        assert!(hits.iter().flatten().all(|h| !h.by_name && h.tier.is_some()));

        // PoE2, advanced copy with a desecrated and a crafted modifier among the regular ones.
        let belt = item(Game::Poe2, "trade2", "poe2/accessory_gloom_lash.txt");
        let mut mods = table(Game::Poe2).for_base(&belt.base_type, belt.item_level, &[]).unwrap();
        let lines = item_mod_lines(&belt);
        let hits = mods.mark_existing(&lines);
        let named: Vec<&str> = lines.iter().zip(&hits).filter(|(_, h)| h.is_some_and(|h| h.by_name)).filter_map(|(l, _)| l.name.as_deref()).collect();
        assert_eq!(named, ["Jagged", "of the Maelstrom", "of the Furnace", "of Eviction"]);
        // All six count, and those this base does not roll by itself are named.
        let marks = mods.mark_item(&belt);
        assert_eq!((marks.prefixes, marks.suffixes), (3, 3));
        assert_eq!(
            marks.others.iter().map(|o| (o.text.as_str(), o.affix, o.origin)).collect::<Vec<_>>(),
            [("Gain 9% of Maximum Mana as Armour", Some(Affix::Prefix), Some("desecrated")), ("22% increased Explicit Resistance Modifier magnitudes", Some(Affix::Prefix), Some("crafted"))]
        );

        // PoE1 map, simple copy: the three lines of "Unstoppable" are one modifier, and the
        // reward lines the copy does not show are no reason to miss one.
        let map = item(Game::Poe1, "trade", "poe1/map_cruel_stone.txt");
        let mut mods = table(Game::Poe1).for_base("Strand Map", map.item_level, &["top_tier_map"]).unwrap();
        let lines = item_mod_lines(&map);
        let hits = mods.mark_existing(&lines);
        let at = |text: &str| hits[lines.iter().position(|l| l.text.starts_with(text)).unwrap()];
        let taunt = at("Monsters cannot be Taunted").expect("the three lines of one modifier");
        assert_eq!(Some(taunt), at("Monsters' Action Speed"));
        assert_eq!(mods.families(taunt.affix)[taunt.family].template.lines().filter(|l| l.contains("monsters")).count(), 3);
        assert!(mods.reward_lines().contains("#% increased pack size"));
        // Before, no line of it was found.
        let found = hits.iter().flatten().count();
        assert!(found >= 5, "{found} of {} lines found: {hits:?}", lines.len());
    }

    /// A named map's first base may be of another tier than the item: the item's tier decides.
    #[test]
    fn a_named_map_rolls_only_its_own_tiers_modifiers() {
        let t = table(Game::Poe1);
        assert!(t.base("Arena Map").unwrap().tags.iter().any(|g| g == "low_tier_map"), "the fixture's first Arena Map is low tier");
        let ids = |tier: &str| -> Vec<String> {
            let mods = t.for_base_tagged("Arena Map", None, Some(83), &[tier]).unwrap();
            assert!(!mods.tags.iter().any(|g| is_map_tier_tag(g) && g != tier), "{:?}", mods.tags);
            mods.prefixes.iter().chain(&mods.suffixes).flat_map(|f| f.tiers.iter().map(|t| t.mod_id.clone())).collect()
        };
        let low_only = "MapBurningGround1MapWorlds_";
        assert!(ids("low_tier_map").iter().any(|i| i == low_only));
        assert!(!ids("mid_tier_map").iter().any(|i| i == low_only));
    }

    /// Runs against the full RePoE documents when `SEXTANT_REPOE_DIR` points at a directory
    /// holding `{poe1,poe2}/{base_items,mods}.min.json` and the translation files; prints
    /// coverage numbers. `cargo test -p sextant-core modref -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the full RePoE documents"]
    fn full_data_coverage() {
        let dir = std::env::var("SEXTANT_REPOE_DIR").expect("SEXTANT_REPOE_DIR");
        for (game, translation_files) in
            [(Game::Poe1, vec!["stat_translations.min.json"]), (Game::Poe2, vec!["stat_descriptions.min.json", "map_stat_descriptions.min.json"])]
        {
            let read = |f: &str| std::fs::read_to_string(format!("{dir}/{}/{f}", game.short())).unwrap();
            let (bases, mods) = (read("base_items.min.json"), read("mods.min.json"));
            let translations: Vec<String> = translation_files.iter().map(|f| read(f)).collect();
            let refs: Vec<&str> = translations.iter().map(String::as_str).collect();
            let t = ModTable::from_repoe(game, &bases, &mods, &refs).unwrap();
            let compact = t.to_compact_json();
            println!("{game:?}: bases {} mods {} coverage {:?} compact {} bytes", t.bases().len(), t.mods().len(), t.coverage(), compact.len());
            assert_eq!(ModTable::from_compact_json(&compact).unwrap(), t);

            // Agreement of this module's translator with the text RePoE rendered.
            let mut tr = StatTranslations::new();
            for json in &refs {
                tr.add_json(json, |_| true).unwrap();
            }
            // "partial": some stat has no entry in the loaded documents (the game hides it, or
            // describes it in a context-specific file), so the lines cannot all be compared.
            let (mut exact, mut reordered, mut different, mut partial, mut unsupported) = (0, 0, 0, 0, 0);
            let mut examples = Vec::new();
            for m in t.mods().iter().filter(|m| m.text_source == TextSource::Upstream) {
                let mine = tr.translate(&m.stats);
                if !mine.unsupported.is_empty() {
                    unsupported += 1;
                } else if mine.text == m.text {
                    exact += 1;
                } else if same_lines(&mine.text, &m.text) {
                    reordered += 1;
                } else if !mine.missing.is_empty() {
                    partial += 1;
                } else {
                    different += 1;
                    if examples.len() < 14 {
                        examples.push(format!("{}: {:?} vs upstream {:?}", m.id, mine.text, m.text));
                    }
                }
            }
            println!("  own translator vs upstream: exact {exact}, same lines other order {reordered}, different {different}, partial {partial}, unsupported handler {unsupported}");
            for e in examples {
                println!("    {e}");
            }
            let mut families = 0;
            for base in t.bases() {
                let mods = t.for_base(&base.name, Some(86), &[]).unwrap();
                families += mods.prefixes.len() + mods.suffixes.len();
            }
            println!("  families over all bases: {families}");
        }
    }
}
