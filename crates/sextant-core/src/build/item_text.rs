//! The item text of Path of Building, read by the same rules as its `Classes/Item.lua` and
//! `Modules/ItemTools.lua`: which lines belong to the version and variants the author chose, and
//! what every roll comes to once catalysts and the like are counted.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use regex::Regex;

use super::{BuildItem, split_camel_case, title_case_rarity};

/// The `Key: value` lines of both games' item texts. Any other line with a colon is a modifier.
const KEYS: &[&str] = &[
    "Item Class",
    "Requirements",
    "Level",
    "Str",
    "Dex",
    "Int",
    "Version",
    "Selected Version",
    "Variant",
    "Selected Variant",
    "Selected Variant Group",
    "Base Variant",
    "Selected Base Variant",
    "Allow Duplicate Variants",
    "Unique ID",
    "Item Level",
    "LevelReq",
    "Requires Level",
    "Implicits",
    "Sockets",
    "Base ID",
    "Base Type Id",
    "League",
    "Source",
    "Upgrade",
    "Unreleased",
    "Requires",
    "Crafted",
    "Prefix",
    "Suffix",
    "Quality",
    "Catalyst",
    "CatalystQuality",
    "Talisman Tier",
    "Memory Strands",
    "Intangibility",
    "Cluster Jewel Skill",
    "Cluster Jewel Node Count",
    "Radius",
    "Limited to",
    "Armour",
    "ArmourBasePercentile",
    "Evasion",
    "Evasion Rating",
    "EvasionBasePercentile",
    "Energy Shield",
    "EnergyShieldBasePercentile",
    "Ward",
    "WardBasePercentile",
    "Runic Ward",
    "Spirit",
    "SpiritBasePercentile",
    "Rune",
    "Charm Slots",
    "Foil Type",
    "Has Alt Variant",
    "Has Alt Variant Two",
    "Has Alt Variant Three",
    "Has Alt Variant Four",
    "Has Alt Variant Five",
    "Selected Alt Variant",
    "Selected Alt Variant Two",
    "Selected Alt Variant Three",
    "Selected Alt Variant Four",
    "Selected Alt Variant Five",
];

/// Influence and state markers Path of Building writes as bare lines.
const FLAGS: &[&str] = &[
    "Shaper Item",
    "Elder Item",
    "Crusader Item",
    "Redeemer Item",
    "Hunter Item",
    "Warlord Item",
    "Searing Exarch Item",
    "Eater of Worlds Item",
    "Synthesised Item",
    "Fractured Item",
    "Veiled Prefix",
    "Veiled Suffix",
];

/// What to write behind a modifier with one of these tags; the first that fits names it. An
/// enchantment also carries `{crafted}`.
pub(super) const MARKS: &[&str] = &["disabled", "enchant", "rune", "fractured", "desecrated", "crafted", "mutated", "scourge", "crucible", "vestigial"];

/// The modifier tags each catalyst raises, of both games (`catalystList` and `catalystTags`).
const CATALYSTS: &[(&str, &[&str])] = &[
    ("Abrasive", &["attack"]),
    ("Accelerating", &["speed"]),
    ("Dextral", &["suffix"]),
    ("Fertile", &["life", "mana", "resource"]),
    ("Imbued", &["caster"]),
    ("Intrinsic", &["jewellery_attribute", "attribute"]),
    ("Noxious", &["physical_damage", "chaos_damage"]),
    ("Prismatic", &["jewellery_resistance", "resistance"]),
    ("Sinistral", &["prefix"]),
    ("Tempering", &["jewellery_defense", "defences", "armour", "evasion", "energyshield"]),
    ("Turbulent", &["jewellery_elemental", "elemental_damage"]),
    ("Unstable", &["critical"]),
    ("Flesh", &["life"]),
    ("Neural", &["mana"]),
    ("Carapace", &["defences", "armour", "evasion", "energyshield"]),
    ("Uul-Netol's", &["physical"]),
    ("Xoph's", &["fire"]),
    ("Tul's", &["cold"]),
    ("Esh's", &["lightning"]),
    ("Chayula's", &["chaos"]),
    ("Reaver", &["attack"]),
    ("Sibilant", &["caster"]),
    ("Skittering", &["speed"]),
    ("Adaptive", &["attribute"]),
    ("Necrotic", &["minion"]),
];

/// `Some((key, value))` when the line is a bookkeeping `Key: value` line.
fn header(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    KEYS.contains(&key.trim_end()).then_some((key.trim_end(), value.trim()))
}

/// Whether a modifier comes with the item's base, was rolled, or was put on it later. What
/// raises "explicit" or "implicit" modifiers goes by this.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Enchant,
    Implicit,
    Explicit,
    /// Runes and the like, whose numbers are written as they are.
    Other,
}

/// A line without the `{tag}` blocks in front of it, and what they say.
#[derive(Default)]
struct Line<'a> {
    text: &'a str,
    /// What must be chosen for the line to count: `{version:1,2}`, `{variant:}`, `{group:}`, `{base:}`.
    versions: Option<Vec<u32>>,
    variants: Option<Vec<u32>>,
    groups: Option<Vec<u32>>,
    bases: Option<Vec<u32>>,
    /// `{tags:life,resource}`, the plain flags (`{crafted}`, `{prefix}`) among them.
    tags: Vec<&'a str>,
    range: Option<f64>,
    /// How much a corruption changed the roll.
    corrupted: Option<f64>,
}

impl<'a> Line<'a> {
    fn read(line: &'a str) -> Self {
        let mut out = Line::default();
        let mut rest = line;
        let ids = |value: &str| Some(value.split(',').filter_map(|v| v.trim().parse().ok()).collect::<Vec<u32>>());
        let number = |value: &str| value.trim().parse::<f64>().ok().filter(|r| r.is_finite());
        while let Some(inner) = rest.strip_prefix('{') {
            let Some(end) = inner.find('}') else { break };
            let tag = &inner[..end];
            let (key, value) = tag.split_once(':').unwrap_or((tag, ""));
            match key.trim() {
                "version" => out.versions = ids(value),
                "variant" => out.variants = ids(value),
                "group" => out.groups = ids(value).map(|g| g.into_iter().filter(|g| *g > 0).collect()),
                "base" => out.bases = ids(value),
                "range" => out.range = number(value),
                "corruptedRange" => out.corrupted = number(value),
                "tags" => out.tags.extend(value.split(',').map(str::trim)),
                flag => out.tags.push(flag),
            }
            rest = &inner[end + 1..];
        }
        rest = rest.trim();
        // Text copied from the game has the flag behind the line, and a note on what never scales.
        if let Some(text) = rest.strip_suffix(" - Unscalable Value") {
            rest = text;
            out.tags.push("unscalable");
        }
        while let Some((text, flag)) = rest.strip_suffix(')').and_then(|t| t.rsplit_once(" (")).filter(|(_, f)| *f == "implicit" || MARKS.contains(f)) {
            rest = text;
            out.tags.push(flag);
        }
        out.text = rest;
        out
    }

    fn is(&self, tag: &str) -> bool {
        self.tags.contains(&tag)
    }

    /// Whether the line belongs to some choice rather than to the item as such.
    fn is_choice(&self) -> bool {
        self.versions.is_some() || self.variants.is_some() || self.groups.is_some() || self.bases.is_some()
    }

    /// `(a-b)` in the text: the line has a roll.
    fn has_range(&self) -> bool {
        self.text.contains('(') && NUMBERS.captures_iter(self.text).any(|c| c.get(2).is_some())
    }

    /// The line as the item shows it, its numbers raised by `scale`; `None` when it comes to
    /// nothing. A range nothing gives a roll for stays as it is written.
    fn rolled(&self, scale: f64) -> Option<String> {
        match (self.range, self.has_range()) {
            (None, true) => Some(self.text.to_string()),
            (None, false) if scale == 1.0 && self.corrupted.is_none() && !self.text.contains('.') => Some(self.text.to_string()),
            (range, _) => roll(self.text, range.unwrap_or(0.5), self.corrupted.unwrap_or(1.0), scale),
        }
    }
}

/// What the author chose among the versions, variants and bases of an item.
struct Choice {
    /// Newer uniques count versions and variants apart; without versions this is `None`.
    version: Option<u32>,
    /// The variant, and the "alt" ones of items that combine several (Forbidden Shako).
    variants: Vec<u32>,
    /// The variant of each group, on uniques with several independent choices (Doryani's Invitation).
    groups: BTreeMap<u32, u32>,
    base: Option<u32>,
    /// The same variant may be taken twice (Mageblood).
    duplicates: bool,
}

impl Choice {
    fn read(lines: &[&str]) -> Self {
        let all = |key: &'static str| lines.iter().filter_map(move |l| header(l).filter(|(k, _)| *k == key).map(|(_, v)| v));
        let number = |key: &'static str| all(key).next().and_then(|v| v.parse::<u32>().ok());
        let on = |key: &'static str| all(key).next().is_some_and(|v| v.eq_ignore_ascii_case("true"));
        // Path of Building falls back to the newest (last) version and variant.
        let chosen = |count: usize, key: &'static str| {
            let count = count as u32;
            let given = number(key);
            if count == 0 { given } else { Some(given.unwrap_or(count).clamp(1, count)) }
        };
        let version_count = all("Version").count();
        let version = (version_count > 0).then(|| chosen(version_count, "Selected Version")).flatten();
        let variant_count = all("Variant").count();
        let mut variants: Vec<u32> = chosen(variant_count, "Selected Variant").into_iter().collect();
        for (has, selected) in [
            ("Has Alt Variant", "Selected Alt Variant"),
            ("Has Alt Variant Two", "Selected Alt Variant Two"),
            ("Has Alt Variant Three", "Selected Alt Variant Three"),
            ("Has Alt Variant Four", "Selected Alt Variant Four"),
            ("Has Alt Variant Five", "Selected Alt Variant Five"),
        ] {
            if on(has) {
                variants.extend(chosen(variant_count, selected));
            }
        }
        let mut given: BTreeMap<u32, u32> = BTreeMap::new();
        for value in all("Selected Variant Group") {
            if let Some((group, variant)) = value.split_once('=').and_then(|(g, v)| Some((g.trim().parse().ok()?, v.trim().parse().ok()?))) {
                given.insert(group, variant);
            }
        }
        // The variants each group offers in this version, in order.
        let mut offers: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for line in lines.iter().filter(|l| l.contains("{group:")).map(|l| Line::read(l)) {
            if line.versions.as_ref().is_some_and(|v| version.is_none_or(|chosen| !v.contains(&chosen))) {
                continue;
            }
            for group in line.groups.iter().flatten() {
                offers.entry(*group).or_default().extend(line.variants.iter().flatten().copied().filter(|v| *v as usize <= variant_count));
            }
        }
        // A choice counts when the group offers it and no group before took it; the groups left
        // over take the first variant nobody has.
        let mut groups: BTreeMap<u32, u32> = BTreeMap::new();
        for (group, offered) in &offers {
            if let Some(variant) = given.get(group).filter(|v| offered.contains(v) && !groups.values().any(|taken| taken == *v)) {
                groups.insert(*group, *variant);
            }
        }
        for (group, offered) in &offers {
            if !groups.contains_key(group)
                && let Some(variant) = offered.iter().filter(|v| !groups.values().any(|taken| taken == *v)).min()
            {
                groups.insert(*group, *variant);
            }
        }
        let base_count = all("Base Variant").count();
        let base = if base_count > 0 { Some(number("Selected Base Variant").unwrap_or(1)) } else { None };
        Choice { version, variants, groups, base, duplicates: on("Allow Duplicate Variants") }
    }

    /// How often the item has the line: not at all when it belongs to another version or variant.
    fn count(&self, line: &Line<'_>) -> usize {
        let has = |ids: &Option<Vec<u32>>, chosen: Option<u32>| ids.as_ref().is_none_or(|ids| chosen.is_some_and(|id| ids.contains(&id)));
        if !has(&line.versions, self.version) || !has(&line.bases, self.base) {
            return 0;
        }
        let Some(variants) = &line.variants else { return usize::from(line.groups.is_none()) };
        if let Some(groups) = &line.groups {
            return usize::from(groups.iter().any(|g| self.groups.get(g).is_some_and(|v| variants.contains(v))));
        }
        let times = self.variants.iter().filter(|v| variants.contains(v)).count();
        if self.duplicates { times } else { times.min(1) }
    }
}

/// An increase of other modifiers of the same item: "25% increased Prefix Modifier magnitudes".
struct Magnitude {
    /// Only modifiers of this kind.
    kind: Option<Kind>,
    /// Tags a modifier must have, all of them.
    tags: Vec<String>,
    /// And at least one of these, when there are any.
    any: &'static [&'static str],
    percent: f64,
    doubles: bool,
}

impl Magnitude {
    fn read(line: &str) -> Option<Self> {
        static INCREASED: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(\d+)% (increased|reduced) ?([a-z\s]*) modifier magnitudes").ok());
        static EFFECT: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(\d+)% (increased|reduced) effect of (prefix|suffix)es").ok());
        static DOUBLED: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"([a-z\s]*) modifier magnitudes are doubled").ok());
        let lower = line.to_lowercase();
        if !lower.contains("modifier magnitudes") && !lower.contains("effect of ") {
            return None;
        }
        let increased = INCREASED.as_ref()?.captures(&lower).or_else(|| EFFECT.as_ref()?.captures(&lower));
        let (percent, words, doubles) = match &increased {
            Some(c) => {
                let percent: f64 = c[1].parse().ok()?;
                (if &c[2] == "increased" { percent } else { -percent }, c.get(3)?.as_str(), false)
            }
            None => (100.0, DOUBLED.as_ref()?.captures(&lower)?.get(1)?.as_str(), true),
        };
        let mut out = Magnitude { kind: None, tags: Vec::new(), any: &[], percent, doubles };
        if words.trim() == "explicit physical and chaos damage" {
            out.kind = Some(Kind::Explicit);
            out.tags.push("damage".into());
            out.any = &["physical", "chaos"];
            return Some(out);
        }
        for word in words.split_whitespace() {
            match word {
                "explicit" => out.kind = Some(Kind::Explicit),
                "implicit" => out.kind = Some(Kind::Implicit),
                "enchant" | "enchantment" => out.kind = Some(Kind::Enchant),
                "defence" => out.tags.push("defences".into()),
                word => out.tags.push(word.to_string()),
            }
        }
        Some(out)
    }

    fn raises(&self, kind: Kind, line: &Line<'_>) -> bool {
        kind != Kind::Other && self.kind.is_none_or(|k| k == kind) && self.tags.iter().all(|t| line.is(t)) && (self.any.is_empty() || self.any.iter().any(|t| line.is(t)))
    }
}

/// How the game keeps and prints one number of a modifier.
#[derive(Clone, Copy)]
struct Rule {
    /// A value, not a number that is part of the wording.
    value: bool,
    /// Catalysts and the like raise it.
    scales: bool,
    /// It is kept as a whole number of these per unit (60 for "per second" regeneration).
    steps: f64,
    digits: usize,
    /// All the decimals are printed, zeros too.
    always: bool,
}

/// The modifiers with numbers that are not plain whole numbers, by their text with `#` for every
/// number. Written by `tools/gen_roll_rules.py`, which explains the codes.
static RULES: LazyLock<HashMap<&'static str, Vec<Rule>>> = LazyLock::new(|| {
    let rule = |code: &str| {
        if code == "." {
            return Rule { value: false, scales: false, steps: 1.0, digits: 0, always: false };
        }
        let (scales, code) = match code.strip_prefix('=') {
            Some(rest) => (false, rest),
            None => (true, code),
        };
        let (code, always) = match code.strip_suffix('!') {
            Some(rest) => (rest, true),
            None => (code, false),
        };
        let (steps, digits) = code.split_once(':').and_then(|(s, d)| Some((s.parse().ok()?, d.parse().ok()?))).unwrap_or((1.0, 0));
        Rule { value: true, scales, steps, digits, always }
    };
    include_str!("roll_rules.tsv").lines().filter_map(|line| line.split_once('\t')).map(|(text, codes)| (text, codes.split(' ').map(rule).collect())).collect()
});

/// A range with the sign in front of it, or a plain number.
static NUMBERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([+-]?)\((-?\d+(?:\.\d+)?)-(-?\d+(?:\.\d+)?)\)|\+?-?\d+(?:\.\d+)?").expect("a fixed pattern"));

/// Rounds half away from zero, as the game does.
fn round(value: f64, digits: usize) -> f64 {
    let factor = 10f64.powi(digits as i32);
    (value * factor).round() / factor
}

/// A modifier line with each `(a-b)` replaced by the value at `range` (0 is the first end, 1 the
/// second), changed by a corruption (`corrupted`) and raised by what increases the modifier
/// (`scale`). `None` when the line comes to nothing: the game does not show a modifier of 0.
fn roll(line: &str, range: f64, corrupted: f64, scale: f64) -> Option<String> {
    let decimals = |s: &str| s.split_once('.').map_or(0, |(_, d)| d.len().min(6));
    struct Number {
        at: std::ops::Range<usize>,
        value: f64,
        plus: bool,
        ranged: bool,
        decimals: usize,
    }
    let mut numbers: Vec<Number> = Vec::new();
    let mut key = String::with_capacity(line.len());
    let mut end = 0;
    for c in NUMBERS.captures_iter(line) {
        let whole = c.get(0)?;
        let number = match (c.get(2), c.get(3)) {
            (Some(a), Some(b)) => {
                let (min, max): (f64, f64) = (a.as_str().parse().ok()?, b.as_str().parse().ok()?);
                let value = min + (max - min) * range;
                let sign = c.get(1).map_or("", |s| s.as_str());
                Number { at: whole.range(), value: if sign == "-" { -value } else { value }, plus: sign == "+", ranged: true, decimals: decimals(a.as_str()).max(decimals(b.as_str())) }
            }
            _ => Number { at: whole.range(), value: whole.as_str().trim_start_matches('+').parse().ok()?, plus: whole.as_str().starts_with('+'), ranged: false, decimals: decimals(whole.as_str()) },
        };
        key.push_str(&line[end..number.at.start]);
        key.push('#');
        end = number.at.end;
        numbers.push(number);
    }
    key.push_str(&line[end..]);
    let rules = RULES.get(key.as_str()).filter(|r| r.len() == numbers.len());
    // Nothing raises the level of a skill an item grants.
    let scale = if key.contains("evel # ") && !key.contains("to Level of") { 1.0 } else { scale };
    let any_range = numbers.iter().any(|n| n.ranged);
    let changes = |i: usize, number: &Number| match rules {
        Some(rules) => rules[i].value,
        // Without a rule the rolls are the values; without a roll the first number is, and both of "5 to 10".
        None => number.ranged || (!any_range && i == 0) || (i > 0 && (i == 1 || numbers[i - 1].ranged) && &line[numbers[i - 1].at.end..number.at.start] == " to "),
    };
    let mut out = String::with_capacity(line.len());
    let mut end = 0;
    let mut swap: Option<&str> = None;
    for (i, number) in numbers.iter().enumerate() {
        let mut between = &line[end..number.at.start];
        if let Some(word) = swap.take() {
            between = opposite(between, word, &mut out);
        }
        out.push_str(between);
        end = number.at.end;
        let mut rule = rules.map_or(Rule { value: true, scales: true, steps: 1.0, digits: 0, always: false }, |r| r[i]);
        let raised = (scale != 1.0 || corrupted != 1.0) && rule.scales && changes(i, number);
        if !number.ranged && !raised && (number.decimals == 0 || rule.steps == 1.0) {
            out.push_str(&line[number.at.clone()]);
            continue;
        }
        if rule.steps == 1.0 && number.decimals > 0 {
            rule.steps = 10f64.powi(number.decimals as i32);
            rule.digits = number.decimals;
        }
        let mut value = (number.value * rule.steps).round();
        if raised {
            if corrupted != 1.0 {
                value = (value * corrupted + 0.5).trunc();
            }
            // The hair on top keeps 1.2 times 35 from falling just short of 42.
            value = (value * scale + value.signum() * 1e-6).trunc();
        }
        value = round(value / rule.steps, rule.digits);
        // "-5% increased" is written "5% reduced".
        let next = line[end..].strip_prefix("% ").and_then(|rest| rest.split(|c: char| !c.is_ascii_alphabetic()).next()).unwrap_or_default();
        if value < 0.0 && OPPOSITES.iter().any(|(a, _)| *a == next) {
            swap = Some(next);
            value = -value;
        } else if value > 0.0 && number.plus {
            out.push('+');
        }
        // Not "-0".
        let text = format!("{:.*}", rule.digits, if value == 0.0 { 0.0 } else { value });
        out.push_str(if rule.always || !text.contains('.') { &text } else { text.trim_end_matches('0').trim_end_matches('.') });
    }
    let mut rest = &line[end..];
    if let Some(word) = swap {
        rest = opposite(rest, word, &mut out);
    }
    out.push_str(rest);
    (!comes_to_nothing(&out)).then_some(out)
}

/// A line with each `(a-b)` it still has settled at its middle, where Path of Building puts a
/// roll nothing chose; the line as it is without one. `None` when it comes to nothing.
pub(crate) fn settle(line: &str) -> Option<String> {
    if NUMBERS.captures_iter(line).any(|c| c.get(2).is_some()) { roll(line, 0.5, 1.0, 1.0) } else { Some(line.to_string()) }
}

const OPPOSITES: [(&str, &str); 4] = [("increased", "reduced"), ("reduced", "increased"), ("more", "less"), ("less", "more")];

/// Writes "% reduced" for a text that starts with "% increased", and returns what is left of it.
fn opposite<'a>(text: &'a str, word: &str, out: &mut String) -> &'a str {
    let other = OPPOSITES.iter().find(|(a, _)| *a == word).map_or(word, |(_, b)| b);
    out.push_str("% ");
    out.push_str(other);
    &text[(2 + word.len()).min(text.len())..]
}

/// A line such as "+0% to Fire Resistance" (`itemLib.isZeroValueLine`).
fn comes_to_nothing(line: &str) -> bool {
    let start = line.strip_prefix('+').unwrap_or(line);
    if start.starts_with("0 ") || start.starts_with("0% ") {
        return true;
    }
    let zero = [" 0 ", " +0 ", " 0% ", " +0% "].iter().any(|z| line.contains(z));
    let into = line.split_once("0 to ").is_some_and(|(_, after)| after.starts_with(|c: char| ('1'..='9').contains(&c))) || line.split_once("0% to ").is_some_and(|(_, after)| after.starts_with(|c: char| c.is_ascii_digit()));
    (zero && !into) || line.contains(" 0 to 0 ")
}

/// Parses the text block of a Path of Building `<Item>`. `ranges` are its `<ModRange>` elements,
/// `(number, roll)`, which older versions wrote instead of `{range:}` tags.
pub(super) fn parse(text: &str, ranges: &[(usize, f64)]) -> Option<BuildItem> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && *l != "--------").collect();
    let mut pos = usize::from(lines.first().is_some_and(|l| l.starts_with("Item Class:")));
    let mut item = BuildItem::default();
    if let Some(rarity) = lines.get(pos).and_then(|l| l.strip_prefix("Rarity:")) {
        item.rarity = title_case_rarity(rarity);
        pos += 1;
    }
    item.unique = matches!(item.rarity.as_str(), "Unique" | "Relic");
    item.name = (*lines.get(pos)?).to_string();
    pos += 1;
    let choice = Choice::read(&lines);

    // Rare and unique items have a separate base line; a unique with several bases tags each with a variant.
    if matches!(item.rarity.as_str(), "Rare" | "Unique" | "Relic" | "") {
        let mut found = false;
        while let Some(line) = lines.get(pos) {
            if header(line).is_some() || FLAGS.contains(line) {
                break;
            }
            let line = Line::read(line);
            if !line.is_choice() {
                if !found && line.tags.is_empty() {
                    item.base = line.text.to_string();
                    pos += 1;
                }
                break;
            }
            if choice.count(&line) > 0 && !found {
                item.base = line.text.to_string();
                found = true;
            }
            pos += 1;
        }
    } else {
        item.base = item.name.clone();
    }

    let implicits_at = lines.iter().position(|l| header(l).is_some_and(|(k, _)| k == "Implicits"));
    let mut implicits_left = 0usize;
    // A roll written on the item itself is the plain one; without any the numbers already hold
    // whatever increases them (items copied from the game or the trade site).
    let mut plain_rolls = false;
    let mut catalyst: Option<(&[&str], f64)> = None;
    let mut mods: Vec<Mod<'_>> = Vec::new();
    for (at, raw) in lines.iter().enumerate().skip(pos) {
        if let Some((key, value)) = header(raw) {
            match key {
                "Implicits" => implicits_left = value.parse().unwrap_or(0),
                "Item Level" => item.item_level = value.parse().ok().filter(|l| *l > 0),
                "LevelReq" | "Requires Level" | "Level" => item.level_req = value.parse().ok().filter(|l| *l > 0),
                "Quality" => item.quality = value.trim_start_matches('+').trim_end_matches('%').parse().ok(),
                // Path of Exile 2 lists rune and jewel sockets on lines of their own.
                "Sockets" if !value.is_empty() => {
                    item.sockets = Some(match item.sockets.take() {
                        Some(before) => format!("{before} {value}"),
                        None => value.to_string(),
                    });
                }
                "Rune" if !value.is_empty() && value != "None" => item.runes.push(value.to_string()),
                "Crafted" => plain_rolls = true,
                "Radius" | "Limited to" | "Catalyst" | "Talisman Tier" | "Memory Strands" | "Intangibility" | "Cluster Jewel Skill" | "Cluster Jewel Node Count" | "Charm Slots" | "League" | "Source" | "Upgrade" | "Foil Type"
                    if !value.is_empty() =>
                {
                    if key == "Catalyst" {
                        catalyst = CATALYSTS.iter().find(|(name, _)| *name == value).map(|(_, tags)| (*tags, 20.0));
                    }
                    let label = match key {
                        "Cluster Jewel Skill" => "Cluster skill",
                        "Cluster Jewel Node Count" => "Cluster passives",
                        "Source" => "Drops from",
                        "Upgrade" => "Upgrades with",
                        "Foil Type" => "Foil",
                        other => other,
                    };
                    let value = if key == "Cluster Jewel Skill" { split_camel_case(value.trim_start_matches("affliction_")).replace('_', " ") } else { value.to_string() };
                    item.facts.push((label.to_string(), value));
                }
                "CatalystQuality" if !value.is_empty() => {
                    if let (Some((_, percent)), Ok(given)) = (&mut catalyst, value.parse::<f64>()) {
                        *percent = given;
                    }
                    if let Some(c) = item.facts.iter_mut().find(|(l, _)| l == "Catalyst") {
                        c.1.push_str(&format!(" {value}%"));
                    }
                }
                _ => {}
            }
            continue;
        }
        match *raw {
            "Corrupted" => {
                item.corrupted = true;
                continue;
            }
            "Twice Corrupted" => {
                item.corrupted = true;
                item.influences.push("Twice corrupted".to_string());
                continue;
            }
            "Mirrored" | "Split" | "Unidentified" | "Sanctified" | "Desecrated" => {
                item.influences.push((*raw).to_string());
                continue;
            }
            _ => {}
        }
        if FLAGS.contains(raw) {
            let name = raw.trim_end_matches(" Item");
            if !name.starts_with("Veiled") && !item.influences.iter().any(|i| i == name) {
                item.influences.push(name.to_string());
            }
            continue;
        }
        if let Some(foil) = raw.strip_prefix("Foil Unique") {
            item.facts.push(("Foil".to_string(), Some(foil.trim().trim_matches(['(', ')'])).filter(|f| !f.is_empty()).unwrap_or("Rainbow").to_string()));
            continue;
        }
        let line = Line::read(raw);
        // Path of Building writes a class restriction without a colon; it is not a modifier.
        if let Some(class) = line.text.strip_prefix("Requires Class ").map(str::trim).filter(|c| !c.is_empty()) {
            let fact = ("Class".to_string(), class.to_string());
            if choice.count(&line) > 0 && !item.facts.contains(&fact) {
                item.facts.push(fact);
            }
            continue;
        }
        // What each variant has for a base is listed before the modifiers.
        if line.is_choice() && implicits_at.is_some_and(|i| at < i) {
            if choice.count(&line) > 0 {
                item.base = line.text.to_string();
            }
            continue;
        }
        let counted = implicits_left > 0;
        implicits_left = implicits_left.saturating_sub(1);
        plain_rolls |= line.range.is_some() || line.has_range();
        let kind = if line.is("rune") || line.is("scourge") || line.is("crucible") {
            Kind::Other
        } else if line.is("enchant") || (line.is("crafted") && counted) {
            Kind::Enchant
        } else if line.is("implicit") || counted {
            Kind::Implicit
        } else {
            Kind::Explicit
        };
        let times = choice.count(&line);
        mods.push(Mod { line, kind, counted, times });
    }

    // `<ModRange>` numbers every modifier line from 1, those of other variants too, after the
    // buffs of a flask's base, which the text leaves out.
    let before = if ["Flask", "Tincture", "Charm"].iter().any(|word| item.base.contains(word)) { ranges.first().map_or(0, |(first, _)| first.saturating_sub(1)) } else { 0 };
    for (i, m) in mods.iter_mut().enumerate() {
        if m.line.range.is_none() {
            m.line.range = ranges.iter().find(|(number, _)| *number == before + i + 1).map(|(_, r)| *r);
        }
    }
    // Only the first line of a modifier with several has its tags.
    for i in 1..mods.len() {
        if let [.., first, next] = &mut mods[..=i]
            && next.line.range.is_none()
            && next.line.tags.is_empty()
            && first.line.range.is_some()
            && next.line.has_range()
        {
            next.line.range = first.line.range;
            next.line.corrupted = first.line.corrupted;
            next.line.tags = first.line.tags.clone();
            next.kind = first.kind;
        }
    }
    mods.retain(|m| m.times > 0 && !m.line.text.is_empty());
    let catalysed = |line: &Line<'_>| match catalyst {
        Some((tags, percent)) if !line.is("unscalable") && tags.iter().any(|t| line.is(t)) => (100.0 + percent) / 100.0,
        _ => 1.0,
    };
    let magnitudes: Vec<Magnitude> = if plain_rolls { mods.iter().filter(|m| !m.line.is("disabled")).filter_map(|m| Magnitude::read(&m.line.rolled(catalysed(&m.line))?)).collect() } else { Vec::new() };
    for m in &mods {
        let mut scale = catalysed(&m.line);
        for magnitude in magnitudes.iter().filter(|magnitude| !m.line.is("unscalable") && magnitude.raises(m.kind, &m.line)) {
            scale = if magnitude.doubles { scale * 2.0 } else { scale + magnitude.percent / 100.0 };
        }
        let Some(mut text) = m.line.rolled(scale) else { continue };
        // An enchantment was `{crafted}` too before it had a tag of its own.
        let mark = if m.kind == Kind::Enchant && !m.line.is("disabled") { Some(&"enchant") } else { MARKS.iter().find(|mark| m.line.is(mark)) };
        if let Some(mark) = mark {
            text.push_str(&format!(" ({mark})"));
        }
        if (m.counted || m.line.is("implicit")) && item.implicit_count == item.mods.len() {
            item.implicit_count += m.times;
        }
        item.mods.extend(std::iter::repeat_n(text, m.times));
    }
    // Path of Building tells bases of the same name apart: "Two-Stone Ring (Fire/Cold)".
    if item.base != item.name
        && let Some((base, _)) = item.base.strip_suffix(')').and_then(|b| b.rsplit_once(" ("))
    {
        item.base = base.to_string();
    }
    Some(item)
}

/// A modifier line of an item.
struct Mod<'a> {
    line: Line<'a>,
    kind: Kind,
    /// One of the lines `Implicits: N` speaks of.
    counted: bool,
    /// How often the item has it.
    times: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(text: &str) -> Vec<String> {
        parse(text, &[]).unwrap().mods
    }

    /// What one modifier of a ring comes to.
    fn shown(line: &str) -> String {
        mods(&format!("Rarity: RARE\nDoom Coil\nRuby Ring\nImplicits: 0\n{line}")).join(" | ")
    }

    // What the tests expect is what Path of Building 2.69.1 and Path of Building 2 0.26.0 show.

    #[test]
    fn rolls_follow_the_number_the_game_keeps() {
        // Whole numbers are rounded, half away from zero.
        assert_eq!(shown("{range:0.5}+(10-15) to Strength"), "+13 to Strength");
        assert_eq!(shown("{range:0.417}Adds (0-5) to (6-18) Physical Damage to Attacks"), "Adds 2 to 11 Physical Damage to Attacks");
        // Others keep more decimals than their range is written with.
        assert_eq!(shown("{range:0.555}Leeches (8-10)% of Physical Damage as Life"), "Leeches 9.11% of Physical Damage as Life");
        assert_eq!(shown("{range:0.35}Regenerate (2-4) Life per second"), "Regenerate 2.7 Life per second");
        assert_eq!(shown("{range:0.16}+(1-2)% to Critical Strike Chance"), "+1.16% to Critical Strike Chance");
        assert_eq!(shown("{range:0.5}+(-1-0) seconds to Avian's Flight Duration"), "-0.50 seconds to Avian's Flight Duration");
        // A distance is written without a zero behind the point.
        assert_eq!(shown("{range:1}+(0.2-1) metres to Weapon Range"), "+1 metres to Weapon Range");
        // Nothing says what it rolled: the range stays.
        assert_eq!(shown("+(25-30)% to Cold Resistance"), "+(25-30)% to Cold Resistance");
    }

    #[test]
    fn the_rounding_rules_are_whole() {
        let mut texts = std::collections::HashSet::new();
        for line in include_str!("roll_rules.tsv").lines() {
            let (text, codes) = line.split_once('\t').expect(line);
            assert!(texts.insert(text), "{text} is there twice");
            assert_eq!(text.matches('#').count(), codes.split(' ').count(), "{line}");
            for code in codes.split(' ').filter(|c| !matches!(*c, "." | "-" | "=")) {
                let (steps, digits) = code.trim_start_matches('=').trim_end_matches('!').split_once(':').expect(line);
                assert!(steps.parse::<f64>().is_ok_and(|s| s >= 1.0) && digits.parse::<usize>().is_ok_and(|d| d < 5), "{line}");
            }
        }
        assert_eq!(RULES.len(), texts.len());
        // One of two texts the two games count differently: Path of Exile's rule is the one used.
        assert_eq!(shown("{range:0.35}Lose (1-3) Life per second"), "Lose 1.7 Life per second");
    }

    #[test]
    fn rolls_below_zero_read_the_right_way_round() {
        assert_eq!(shown("{range:0}+(-25-50)% to Fire Resistance"), "-25% to Fire Resistance");
        assert_eq!(shown("{range:0.3}+(-25-50)% to Fire Resistance"), "-3% to Fire Resistance");
        assert_eq!(shown("{range:0}(-20-20)% increased Mana Burn rate"), "20% reduced Mana Burn rate");
        assert_eq!(shown("{range:0.48}(-25-25)% reduced Rarity of Items found"), "1% increased Rarity of Items found");
        assert_eq!(shown("{range:0.1}(30--30)% more Damage"), "24% more Damage");
        assert_eq!(shown("{range:0.7}Enemies you Curse have -(8-5)% to Chaos Resistance"), "Enemies you Curse have -6% to Chaos Resistance");
        // The game does not show a modifier that came to nothing.
        assert_eq!(shown("{range:0.5}+(-40-40)% to Cold Resistance"), "");
        assert_eq!(shown("{range:0.5}Adds 0 to (10-20) Cold Damage"), "Adds 0 to 15 Cold Damage");
    }

    #[test]
    fn catalysts_raise_the_modifiers_they_name() {
        let xoph = |quality: &str| {
            mods(&format!(
                "Rarity: UNIQUE\nXoph's Blood\nAmber Amulet\nCatalyst: Prismatic\n{quality}LevelReq: 64\nImplicits: 1\n{{tags:attribute}}{{range:0.43}}+(20-30) to Strength\n\
                 {{tags:resource}}10% increased maximum Life\n{{tags:resistance}}{{range:0.768}}+(20-40)% to Fire Resistance\nCover Enemies in Ash when they Hit you"
            ))
        };
        assert_eq!(xoph("CatalystQuality: 20\n"), ["+24 to Strength", "10% increased maximum Life", "+42% to Fire Resistance", "Cover Enemies in Ash when they Hit you"]);
        assert_eq!(xoph("")[2], "+42% to Fire Resistance", "a catalyst without a number is at 20%");
        assert_eq!(xoph("CatalystQuality: 10\n")[2], "+38% to Fire Resistance");
        let ring = |line: &str| mods(&format!("Rarity: RARE\nDoom Coil\nRuby Ring\nCatalyst: Xoph's\nCatalystQuality: 15\nImplicits: 0\n{line}")).join(" | ");
        // Exactly 115, not a hair below it.
        assert_eq!(ring("{tags:fire}Take 100 Fire Damage when you Ignite an Enemy"), "Take 115 Fire Damage when you Ignite an Enemy");
        assert_eq!(ring("{tags:fire}Adds 10 to 20 Fire Damage"), "Adds 11 to 23 Fire Damage");
        assert_eq!(ring("{tags:fire}{unscalable}100% increased Fire Damage"), "100% increased Fire Damage");
        assert_eq!(ring("{tags:fire}100% increased Fire Damage - Unscalable Value"), "100% increased Fire Damage");
        assert_eq!(ring("{tags:fire}Grants Level 20 Anger Skill"), "Grants Level 20 Anger Skill");
        // Copied from the game or the trade site: the numbers are the final ones.
        assert_eq!(ring("+46% to Fire Resistance"), "+46% to Fire Resistance");
    }

    #[test]
    fn modifiers_that_raise_others_are_counted() {
        // A real one: 109 and 66 are what the modifiers rolled.
        let text = "Rarity: RARE\nCorpse Loop\nGeodesic Ring\nElder Item\nCrafted: true\nPrefix: {range:0.518}IncreasedEnergyShield10\nLevelReq: 54\nImplicits: 4\n+1 Prefix Modifier allowed\n\
                    -1 Suffix Modifier allowed\nImplicit Modifiers Cannot Be Changed\n25% increased Prefix Modifier magnitudes\n{tags:attack}{suffix}{fractured}10% increased Global Accuracy Rating\n\
                    {tags:defences,evasion}{prefix}{crafted}+109 to Evasion Rating\n{tags:defences,energy_shield}{prefix}+66 to maximum Energy Shield\nFractured Item";
        let ring = parse(text, &[]).unwrap();
        assert_eq!((ring.implicit_count, ring.influences), (4, vec!["Elder".to_string(), "Fractured".to_string()]));
        assert_eq!(ring.mods[4..], ["10% increased Global Accuracy Rating (fractured)", "+136 to Evasion Rating (crafted)", "+82 to maximum Energy Shield"]);
        // Only those of the variant the item has.
        let spire = |variant: u32| {
            mods(&format!(
                "Rarity: UNIQUE\nThe Grey Spire\nJudgement Staff\nVariant: Pre 3.29.0\nVariant: Current\nSelected Variant: {variant}\nImplicits: 2\n{{variant:1}}+18% Chance to Block Attack Damage\n\
                 {{variant:2}}+25% Chance to Block Attack Damage\n{{range:0.692}}(20-30)% increased Attack Speed\n{{variant:2}}Implicit Modifier magnitudes are doubled"
            ))
        };
        assert_eq!(spire(2), ["+50% Chance to Block Attack Damage", "27% increased Attack Speed", "Implicit Modifier magnitudes are doubled"]);
        assert_eq!(spire(1), ["+18% Chance to Block Attack Damage", "27% increased Attack Speed"]);
    }

    #[test]
    fn versions_and_groups_choose_the_lines() {
        let text = "Rarity: UNIQUE\nDoryani's Invitation\nHeavy Belt\nCatalyst: Turbulent\nCatalystQuality: 18\nVersion: Pre 3.11.0\nVersion: Pre 3.30.0\nVersion: Current\nSelected Version: 3\n\
                    Variant: Physical Damage\nVariant: Fire Damage\nVariant: Fire Resistance\nVariant: Armour\nVariant: Physical Leech\nVariant: Granite Flask Effect\nVariant: Topaz Flask Effect\n\
                    Selected Variant Group: 1=1\nSelected Variant Group: 2=3\nSelected Variant Group: 3=5\nSelected Variant Group: 4=6\nLevelReq: 68\nImplicits: 1\n\
                    {tags:attribute}{range:0.953}+(25-35) to Strength\n\
                    {variant:1}{group:1}{tags:physical_damage}{range:0.175}(15-60)% increased Global Physical Damage\n\
                    {variant:2}{group:1}{tags:elemental_damage}{range:0.34}(15-60)% increased Fire Damage\n\
                    {version:1,2}{variant:2}{group:1}{tags:defences}{range:0.303}+(250-1000) to Armour\n\
                    {version:3}{variant:4}{group:2}{tags:defences}{range:0.704}+(250-1000) to Armour\n\
                    {version:1,2}{variant:1}{group:1}{tags:resistance}{range:0.274}+(25-100)% to Fire Resistance\n\
                    {version:3}{variant:3}{group:2}{tags:resistance}{range:0.909}+(25-100)% to Fire Resistance\n\
                    {version:1}{variant:1}{group:1}{tags:resource}0.2% of Physical Damage Leeched as Life\n\
                    {version:2}{variant:1}{group:1}{tags:resource}0.6% of Physical Damage Leeched as Life\n\
                    {version:3}{variant:5}{group:3}{tags:resource}0.6% of Physical Damage Leeched as Life\n\
                    {version:3}{variant:6}{group:4}{tags:defences}{range:0.087}Granite Flasks applied to you have (20-80)% increased Effect\n\
                    {version:3}{variant:7}{group:4}{tags:resistance}{range:0.088}Topaz Flasks applied to you have (20-80)% increased Effect\nCorrupted";
        let belt = parse(text, &[]).unwrap();
        let expected = ["+35 to Strength", "23% increased Global Physical Damage", "+93% to Fire Resistance", "0.6% of Physical Damage Leeched as Life", "Granite Flasks applied to you have 25% increased Effect"];
        assert_eq!((belt.mods.as_slice(), belt.implicit_count, belt.corrupted), (expected.map(String::from).as_slice(), 1, true));
        assert_eq!(belt.facts, [("Catalyst".to_string(), "Turbulent 18%".to_string())]);
        // A group without a valid choice takes the first variant no other group has.
        let unchosen: Vec<&str> = text.lines().filter(|l| !l.contains("Selected Variant Group: 4")).collect();
        assert_eq!(mods(&unchosen.join("\n"))[4], expected[4]);

        // Versions alone, from Path of Exile 2, with the header lines only that game has.
        let text = |version: &str| {
            format!(
                "Rarity: UNIQUE\nWulfsbane\nPainted Tower Shield\nBase Type Id: Metadata/Items/Armours/Shields/FourShieldStr2\nArmour: 33\nRunic Ward: 22\nVersion: Pre 0.3.0\nVersion: Current\n{version}\
                 Quality: 0\nSockets: S S\nRune: None\nSockets: J\nLevelReq: 6\nImplicits: 1\nGrants Skill: Raise Shield\n{{range:0.245}}+(10-15) to Strength\n{{version:2}}Intimidate Enemies on Block for 8 seconds\n\
                 {{version:1}}Permanently Intimidate enemies on Block\nTwice Corrupted"
            )
        };
        let shield = parse(&text("Selected Version: 2\n"), &[]).unwrap();
        assert_eq!(shield.mods, ["Grants Skill: Raise Shield", "+11 to Strength", "Intimidate Enemies on Block for 8 seconds"]);
        assert_eq!((shield.base.as_str(), shield.sockets.as_deref(), shield.implicit_count, shield.corrupted), ("Painted Tower Shield", Some("S S J"), 1, true));
        assert_eq!(mods(&text("")).last().map(String::as_str), Some("Intimidate Enemies on Block for 8 seconds"), "the newest version when none is chosen");
        assert_eq!(mods(&text("Selected Version: 1\n")).last().map(String::as_str), Some("Permanently Intimidate enemies on Block"));
    }

    #[test]
    fn a_variant_taken_twice_is_listed_twice() {
        let text = |duplicates: &str| {
            format!(
                "Rarity: UNIQUE\nMageblood\nUtility Belt\nCharm Slots: 3\nVariant: Legacy of Amethyst\nVariant: Legacy of Basalt\nSelected Variant: 2\nHas Alt Variant: true\nSelected Alt Variant: 2\n{duplicates}\
                 LevelReq: 55\nImplicits: 1\n{{range:0.841}}Has (1-3) Charm Slot\n{{variant:1}}Legacy of Amethyst\n{{variant:2}}Legacy of Basalt"
            )
        };
        assert_eq!(mods(&text("Allow Duplicate Variants: true\n")), ["Has 3 Charm Slot", "Legacy of Basalt", "Legacy of Basalt"]);
        assert_eq!(mods(&text("")), ["Has 3 Charm Slot", "Legacy of Basalt"]);
        // Nothing says which variant: none of their lines.
        assert_eq!(mods("Rarity: RARE\nDoom Locket\nLament Amulet\nImplicits: 3\n-1 Prefix Modifier allowed\n{variant:1}Grants Skill: Level 11 Ghost Dance\n{variant:2}Grants Skill: Level 11 Barkskin\n+20 to Strength"), ["-1 Prefix Modifier allowed", "+20 to Strength"]);
    }

    #[test]
    fn bases_and_classes_of_other_variants_are_not_modifiers() {
        let mace = "Rarity: UNIQUE\nSeeing Stars\nMarching Mace\nVariant: Pre 0.4.0\nVariant: Current\nSelected Variant: 2\n{variant:1}Plated Mace\n{variant:2}Marching Mace\nQuality: 0\nLevelReq: 54\nImplicits: 0\n\
                    Energy Generation is doubled";
        let mace = parse(mace, &[]).unwrap();
        assert_eq!((mace.base.as_str(), mace.mods.as_slice()), ("Marching Mace", ["Energy Generation is doubled".to_string()].as_slice()));
        let flame = "Rarity: UNIQUE\nForbidden Flame\nCrimson Jewel\nItem Level: 83\nVariant: (Duelist) Bane of Legends\nVariant: (Marauder) Arohongui\nSelected Variant: 1\nLimited to: 1\nRequires Class Duelist\nImplicits: 0\n\
                     {variant:1}Requires Class Duelist\n{variant:2}Requires Class Marauder\n{variant:1}Allocates Bane of Legends if you have the matching modifier on Forbidden Flesh\n\
                     {variant:2}Allocates Arohongui if you have the matching modifier on Forbidden Flesh\nCorrupted\nFoil Unique (Sunset)";
        let flame = parse(flame, &[]).unwrap();
        assert_eq!(flame.mods, ["Allocates Bane of Legends if you have the matching modifier on Forbidden Flesh"]);
        assert_eq!(flame.facts, [("Limited to", "1"), ("Class", "Duelist"), ("Foil", "Sunset")].map(|(a, b)| (a.to_string(), b.to_string())));
        // Path of Building's way to tell two bases of one name apart is not part of the name.
        assert_eq!(parse("Rarity: RARE\nDoom Coil\nTwo-Stone Ring (Fire/Cold)\nImplicits: 0", &[]).unwrap().base, "Two-Stone Ring");
    }

    #[test]
    fn marks_say_where_a_modifier_comes_from() {
        assert_eq!(shown("{enchant}{crafted}Allocates Heart of Ice"), "Allocates Heart of Ice (enchant)");
        assert_eq!(shown("{crafted}+10 to Strength"), "+10 to Strength (crafted)");
        assert_eq!(shown("{rune}12% increased Attack Speed"), "12% increased Attack Speed (rune)");
        assert_eq!(shown("{prefix}{desecrated}+40 to Spirit"), "+40 to Spirit (desecrated)");
        assert_eq!(shown("{mutated}{range:1}(5-10)% increased Cast Speed"), "10% increased Cast Speed (mutated)");
        assert_eq!(shown("+25% to Fire Resistance (implicit)"), "+25% to Fire Resistance");
        // Before enchantments had a tag of their own they were `{crafted}`, among the implicits.
        assert_eq!(mods("Rarity: RARE\nDread Crown\nRoyal Burgonet\nImplicits: 1\n{crafted}10% increased Movement Speed\n+92 to maximum Life"), ["10% increased Movement Speed (enchant)", "+92 to maximum Life"]);
    }

    #[test]
    fn numbered_rolls_and_modifiers_of_several_lines() {
        // Older versions wrote the rolls beside the text. A flask's own buffs are numbered first.
        let flask = "Rarity: UNIQUE\nStormblood\nSapphire Flask\nLeague: Allflame\nQuality: 8\nLevelReq: 36\nImplicits: 0\n(20-40)% chance to gain a Flask Charge when you deal a Critical Strike\n\
                     All Damage from Critical Strikes can apply Cold Ailments during effect\n50% reduced Duration";
        assert_eq!(parse(flask, &[(3, 0.272), (4, 0.5), (5, 0.5)]).unwrap().mods[0], "25% chance to gain a Flask Charge when you deal a Critical Strike");
        // Lines of other variants count, what is no modifier does not.
        let boots = "Rarity: UNIQUE\nWindscream\nReinforced Greaves\nVariant: Old\nVariant: New\nSelected Variant: 2\nImplicits: 0\n{variant:1}Requires Class Witch\n{variant:1}10% increased Movement Speed\n\
                     {variant:2}(10-20)% increased Elemental Damage";
        assert_eq!(parse(boots, &[(1, 0.5), (2, 1.0)]).unwrap().mods, ["20% increased Elemental Damage"]);
        // The second line of a modifier has no tags of its own.
        assert_eq!(
            shown("{range:0.5}Increases and Reductions to Lightning Damage also apply to Effect of\nAuras from Lightning Skills at (10-15)% of their value, up to a maximum of 150%"),
            "Increases and Reductions to Lightning Damage also apply to Effect of | Auras from Lightning Skills at 13% of their value, up to a maximum of 150%"
        );
    }

    #[test]
    fn alt_variants_keep_their_lines() {
        let shako = |has_alt: &str| {
            let text = format!(
                "Rarity: UNIQUE\nForbidden Shako\nGreat Crown\nVariant: Added Fire\nVariant: Attributes\nVariant: Faster Attacks\nSelected Variant: 1\n{has_alt}Selected Alt Variant: 3\nImplicits: 0\n\
                 {{variant:1}}Socketed Gems are Supported by Level 20 Added Fire Damage\n{{variant:2}}+30 to all Attributes\n\
                 {{variant:3}}Socketed Gems are Supported by Level 20 Faster Attacks\n+25 to all Attributes"
            );
            mods(&text)
        };
        assert_eq!(shako("Has Alt Variant: true\n"), ["Socketed Gems are Supported by Level 20 Added Fire Damage", "Socketed Gems are Supported by Level 20 Faster Attacks", "+25 to all Attributes"]);
        // An alt variant counts only when the item says it has one.
        assert_eq!(shako(""), ["Socketed Gems are Supported by Level 20 Added Fire Damage", "+25 to all Attributes"]);
    }

    #[test]
    fn a_class_restriction_is_not_a_modifier() {
        let text = "Rarity: RARE\nDoom Coil\nTwo-Stone Ring\nRequires Class Witch\nImplicits: 0\n{range:0.5}+(10-20) to maximum Life";
        let item = parse(text, &[(1, 1.0)]).unwrap();
        assert_eq!(item.mods, ["+15 to maximum Life"], "the range numbering skips the class line");
        assert!(item.facts.contains(&("Class".to_string(), "Witch".to_string())), "{:?}", item.facts);
    }
}
