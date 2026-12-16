//! Map / waystone modifier search expression builder.
//!
//! The player ticks the map modifiers they refuse to run (and optionally the ones they
//! want) and gets a short expression for the in-game stash or map device search box.
//!
//! Search syntax relied on, the same in both games: terms separated by spaces must all
//! match; a term is a regular expression matched without regard to case, so `a|b` matches
//! either; `"..."` keeps a term containing spaces together; a leading `!` (inside the
//! quotes when quoted) negates the term. An expression produced here looks like
//! `"!f el|gen|o al" "vuln|temp"`: none of the first group and at least one of the second.
//!
//! The modifier list comes from the same RePoE data as [`crate::modref`]: mods of the
//! `area` domain that spawn on map tiers (PoE1) or waystone tiers (PoE2).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item::Affix;
use crate::map_danger::{DangerRule, RuleSet, Severity};
use crate::modref::{ModEntry, ModTable, text_template};

/// Length every known client version accepts in a search box.
pub const CONSERVATIVE_SEARCH_LIMIT: usize = 50;

/// Length the current clients are reported to accept (see [`search_limit`]).
pub const EXTENDED_SEARCH_LIMIT: usize = 250;

/// Longest search expression the game's search box holds.
///
/// Both games started at 50 characters. The poe.re generator (PoE1 and its PoE2 waystone
/// page share one result box) checks against 250 for both games as of December 2026, and
/// guides written in mid 2026 disagree on whether PoE2 was still at 50. This has not been
/// checked in a game client: pass [`CONSERVATIVE_SEARCH_LIMIT`] to stay safe everywhere.
pub fn search_limit(game: Game) -> usize {
    match game {
        Game::Poe1 | Game::Poe2 => EXTENDED_SEARCH_LIMIT,
    }
}

/// Tag sets of the maps of PoE1, one per tier band (tier 17 last, with the tags that let
/// it roll the ordinary modifiers at reduced weight). A modifier is rollable when the
/// game's spawn rule gives it a positive weight on one of them.
pub const POE1_MAP_TAGS: &[&[&str]] = &[
    &["low_tier_map", "map", "default"],
    &["mid_tier_map", "map", "default"],
    &["top_tier_map", "map", "default"],
    // The trailing space is in the game data.
    &["uber_tier_map", "has_uber_map_prefix", "has_uber_map_prefix ", "has_uber_map_suffix", "map", "default"],
];

/// Tag sets of the waystones of PoE2, one per tier band.
pub const POE2_MAP_TAGS: &[&[&str]] = &[
    &["map_key_low", "map", "default"],
    &["map_key_medium", "map", "default"],
    &["map_key_high", "map", "default"],
    &["map_key_highest", "map", "default"],
];

/// A line counts as a shared reward line ("increased Pack size", "more Waystones found in
/// Area") when modifiers of at least this many different mod groups carry it. In the
/// December 2026 data the lines of real effects are shared by at most 3 groups (the
/// tier 17 versions of ordinary modifiers) and reward lines by 5 or more.
pub(crate) const REWARD_LINE_MIN_GROUPS: usize = 4;

/// Shortest and longest term tried. Four letters keep chance hits on text the builder
/// cannot know (the random names of rare maps) rare; poe.re goes down to two.
const MIN_TERM_LEN: usize = 4;
const MAX_TERM_LEN: usize = 28;

/// Text a map or waystone shows besides its rolled modifiers; no term may match any of
/// it, otherwise the term would hit maps that do not have the modifier. Taken from the
/// clipboard texts in `testdata/items` (`map_*.txt`, `waystone_*.txt`), lower case.
const BACKGROUND_TEXT: &[&str] = &[
    // Both games
    "rarity: normal",
    "rarity: magic",
    "rarity: rare",
    "rarity: unique",
    "item level: 83",
    "item rarity: +111% (augmented)",
    "monster pack size: +57% (augmented)",
    "corrupted",
    "unidentified",
    "mirrored",
    "quality: +20% (augmented)",
    // PoE1 maps
    "item class: maps",
    "map (tier 16)",
    "nightmare map",
    "item quantity: +110% (augmented)",
    "more maps: +35% (augmented)",
    "more scarabs: +35% (augmented)",
    "more currency: +47% (augmented)",
    "more threads: +35% (augmented)",
    "more divination cards: +35% (augmented)",
    "monster level: 83",
    "area level: 83",
    "atlas drops: +19% (augmented)",
    "pack size: +10% (augmented)",
    "scarab: 35% (augmented)",
    "map area: tropical island",
    "area is influenced by the originator's memories (implicit)",
    "travel to a map by using this in a personal map device. maps can only be used once.",
    "modifiable only with chaos orbs, vaal orbs, delirium orbs and chisels",
    // Blighted and Blight-ravaged maps
    "area is infested with fungal growths (implicit)",
    "map's item quantity modifiers also affect blight chest count at 25% value (implicit)",
    "can be anointed up to 3 times (implicit)",
    "natural inhabitants of this area have been removed (implicit)",
    "travel to a map of this tier or lower by using this in a personal map device. maps can only be used once.",
    // Valdo maps
    "reward: foil the dancing dervish",
    "chance for dropped maps to convert to:",
    "travel to this map by using it in a personal map device. maps can only be used once. defeat 90% of all monsters in this map, including all rare and unique enemies to obtain the reward. the area created is not affected by your atlas passive tree, and cannot be augmented via the map device.",
    "unmodifiable",
    "foil (celestial amethyst)",
    // Delirious and influenced maps
    "players in area are 20% delirious (enchant)",
    "delirium reward type: currency items (enchant)",
    "area is influenced by the shaper (implicit)",
    "area is influenced by the elder (implicit)",
    "map is occupied by the enslaver (implicit)",
    "area is influenced by al-hezmin, the hunter (implicit)",
    "area is influenced by the searing exarch (implicit)",
    "area is influenced by the eater of worlds (implicit)",
    // PoE2 waystones
    "item class: waystones",
    "waystone (tier 13)",
    "waystone tier: 13",
    "revives available: 1 (augmented)",
    "magic monsters: +33% (augmented)",
    "rare monsters: +25% (augmented)",
    "waystone drop chance: +70% (augmented)",
    "monster rarity: +103% (augmented)",
    "monster effectiveness: +16% (augmented)",
    "can be used in a map device, allowing you to enter a map. waystones can only be used once.",
];

/// Modifier lines seen on real PoE2 waystones (`testdata/items/poe2/waystone_*.txt`) that
/// the RePoE export had no text for; [`map_background`] adds those the table still lacks.
const POE2_UNLISTED_LINES: &[&str] = &["33% increased number of Magic Monsters", "Monsters are Armoured"];

/// Danger of a map modifier according to a [`DangerRule`] list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapDanger {
    /// Severity of the most severe matching rule.
    pub severity: Severity,
    /// Label of that rule, e.g. `Reflect`.
    pub label: String,
}

/// One rollable map or waystone modifier (all tiers of it merged).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapMod {
    /// Mod id of the strongest tier, e.g. `MapMonsterPhysicalReflectionMapWorlds`.
    pub id: String,
    /// Affix name, e.g. `Punishing` or `of Elemental Reflection`.
    pub name: String,
    /// What the modifier does, with roll ranges, one line per stat line.
    pub text: String,
    /// Reward lines shared with many other modifiers (pack size, item rarity, more
    /// waystones...); kept apart because they cannot identify the modifier.
    pub reward_text: String,
    /// Prefix or suffix.
    pub kind: Affix,
    /// True when maps or waystones can currently roll it. The others (retired modifiers,
    /// ones only applied by other means) can still be on a map in a stash; they are listed
    /// after the rollable ones so that no term collides with their text, and can be
    /// selected like any other.
    pub rollable: bool,
    /// Danger (info or worse) according to the built-in rules
    /// ([`crate::map_danger::default_danger_rules`]); see [`dangerous_mods`] and
    /// [`wanted_mods`] for the player's own rules.
    pub danger: Option<MapDanger>,
}

static NUMBER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\(\s*-?\d+(?:\.\d+)?\s*-\s*-?\d+(?:\.\d+)?\s*\)|\d+(?:\.\d+)?").ok());

/// Lower case with every number or `(min-max)` range replaced by `#`: the form terms are
/// searched in, so that a term never depends on a rolled value.
fn searchable(text: &str) -> String {
    let lower = text.to_lowercase();
    match NUMBER.as_ref() {
        Some(re) => re.replace_all(&lower, "#").into_owned(),
        None => lower.chars().map(|c| if c.is_ascii_digit() { '#' } else { c }).collect(),
    }
}

/// A term as typed in the search box: `#` stands for "some number".
fn emit(term: &str) -> String {
    term.replace('#', "\\d+")
}

fn emitted_len(term: &str) -> usize {
    term.len() + 2 * term.matches('#').count()
}

static RANGE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\(\s*-?\d+(?:\.\d+)?\s*-\s*(-?\d+(?:\.\d+)?)\s*\)").ok());

impl MapMod {
    /// `text` as it could read on an item: every `(min-max)` range replaced by its
    /// second bound, so that rules written for item text (`reflect \d+% of`) match.
    pub fn sample_text(&self) -> String {
        match RANGE.as_ref() {
            Some(re) => re.replace_all(&self.text, "$1").into_owned(),
            None => self.text.clone(),
        }
    }

    /// [`MapMod::sample_text`] followed by the reward lines, ranges resolved the same way:
    /// everything the search may see of this modifier on an item.
    pub fn sample_full_text(&self) -> String {
        let full = self.full_text();
        match RANGE.as_ref() {
            Some(re) => re.replace_all(&full, "$1").into_owned(),
            None => full,
        }
    }

    /// `text` and `reward_text` together, with roll ranges.
    pub fn full_text(&self) -> String {
        if self.reward_text.is_empty() { self.text.clone() } else { format!("{}\n{}", self.text, self.reward_text) }
    }

    /// The rule that rates this modifier, by its [`MapMod::sample_text`].
    fn rated_by<'a>(&self, rules: &'a RuleSet) -> Option<&'a DangerRule> {
        rules.classify(&self.sample_text()).map(|(_, rule)| rule)
    }
}

/// `text` as it could read on an item: every `(min-max)` roll range replaced by its second
/// bound (`Monsters reflect (13-18)% of ...` becomes `Monsters reflect 18% of ...`).
pub fn resolve_ranges(text: &str) -> String {
    match RANGE.as_ref() {
        Some(re) => re.replace_all(text, "$1").into_owned(),
        None => text.to_string(),
    }
}

/// The map (PoE1) or waystone (PoE2) modifiers of a table, one entry per modifier with
/// its tiers merged: the rollable ones first, in game data order, then the others (see
/// [`MapMod::rollable`]).
pub fn map_mods(table: &ModTable) -> Vec<MapMod> {
    let tag_sets: Vec<HashSet<&str>> = match table.game() {
        Game::Poe1 => POE1_MAP_TAGS,
        Game::Poe2 => POE2_MAP_TAGS,
    }
    .iter()
    .map(|tags| tags.iter().copied().collect())
    .collect();
    // "DNT" marks developer text that was never meant to be shown.
    let entries: Vec<&ModEntry> = table.mods().iter().filter(|m| m.domain == "area" && !m.text.trim().is_empty() && !m.text.contains("DNT")).collect();

    // Lines carried by many different modifiers are rewards, not the modifier itself.
    let mut line_groups: HashMap<String, HashSet<&[String]>> = HashMap::new();
    for m in &entries {
        for line in text_template(&m.text).lines() {
            line_groups.entry(line.to_string()).or_default().insert(m.groups.as_slice());
        }
    }
    let is_reward = |template: &str| line_groups.get(template).is_some_and(|groups| groups.len() >= REWARD_LINE_MIN_GROUPS);

    let mut out: Vec<(MapMod, f64)> = Vec::new();
    let mut index: HashMap<(Affix, String), usize> = HashMap::new();
    for m in entries {
        let lines: Vec<&str> = m.text.lines().filter(|l| !l.trim().is_empty()).collect();
        let (mut reward, mut effect): (Vec<&str>, Vec<&str>) = lines.iter().partition(|l| is_reward(&text_template(l)));
        if effect.is_empty() {
            effect = std::mem::take(&mut reward);
        }
        let text = effect.join("\n");
        let strength: f64 = m.stats.iter().map(|s| s.min.abs() + s.max.abs()).sum::<f64>() + f64::from(m.required_level);
        let rollable = tag_sets.iter().any(|tags| m.weight_for(tags) > 0);
        let entry = MapMod { id: m.id.clone(), name: m.name.clone(), text, reward_text: reward.join("\n"), kind: m.affix, rollable, danger: None };
        let mut key_lines: Vec<String> = text_template(&entry.text).lines().map(str::to_string).collect();
        key_lines.sort();
        let key = (m.affix, key_lines.join("\n"));
        match index.get(&key) {
            // Same modifier at another tier: show the strongest version.
            Some(&i) => {
                let any_rollable = rollable || out[i].0.rollable;
                // A rollable version is preferred over a stronger one that is not.
                if (rollable, strength) > (out[i].0.rollable, out[i].1) {
                    out[i] = (entry, strength);
                }
                out[i].0.rollable = any_rollable;
            }
            None => {
                index.insert(key, out.len());
                out.push((entry, strength));
            }
        }
    }
    let rules = RuleSet::defaults(table.game());
    out.sort_by_key(|(m, _)| !m.rollable);
    out.into_iter()
        .map(|(mut m, _)| {
            m.danger = m.rated_by(&rules).filter(|r| r.severity.is_danger()).map(|r| MapDanger { severity: r.severity, label: r.label.clone() });
            m
        })
        .collect()
}

/// Indices of the modifiers that the player's rules rate as a danger (info or worse), to
/// preselect them as "avoid" in the UI. Disabled and broken rules never match; modifiers
/// rated [`Severity::Good`] are returned by [`wanted_mods`] instead.
pub fn dangerous_mods(mods: &[MapMod], rules: &[DangerRule]) -> Vec<usize> {
    dangerous_mods_at_least(mods, rules, Severity::Info)
}

/// Like [`dangerous_mods`] but only ratings of at least `min` count.
pub fn dangerous_mods_at_least(mods: &[MapMod], rules: &[DangerRule], min: Severity) -> Vec<usize> {
    let rules = RuleSet::lenient(rules.to_vec()).0;
    mods.iter().enumerate().filter(|(_, m)| m.rated_by(&rules).is_some_and(|r| r.severity >= min)).map(|(i, _)| i).collect()
}

/// The rating each modifier gets from `rules`, in order; `None` for those no rule rates.
/// One pass for what [`dangerous_mods_at_least`] and [`wanted_mods`] each work out.
pub fn mod_ratings(mods: &[MapMod], rules: &[DangerRule]) -> Vec<Option<Severity>> {
    let rules = RuleSet::lenient(rules.to_vec()).0;
    mods.iter().map(|m| m.rated_by(&rules).map(|r| r.severity)).collect()
}

/// Indices of the modifiers that the player's rules rate [`Severity::Good`], to preselect
/// them as "want" in the UI.
pub fn wanted_mods(mods: &[MapMod], rules: &[DangerRule]) -> Vec<usize> {
    let rules = RuleSet::lenient(rules.to_vec()).0;
    mods.iter().enumerate().filter(|(_, m)| m.rated_by(&rules).is_some_and(|r| r.severity == Severity::Good)).map(|(i, _)| i).collect()
}

/// Result of [`build_regex`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegexResult {
    /// Expression to paste into the search box; empty when nothing is selected or nothing fits.
    pub text: String,
    /// Length of `text` in characters.
    pub len: usize,
    /// True when `text` is within the limit. Modifier terms are dropped until it is (check
    /// `uncovered` to know what had to be left out); only the required terms of
    /// [`build_regex_full`], which are never dropped, can leave it over.
    pub fits: bool,
    /// Indices of selected modifiers the expression does not cover, ascending: no term
    /// tells them apart from unselected modifiers, or their terms were dropped to respect
    /// the limit.
    pub uncovered: Vec<usize>,
    /// Indices of modifiers that were not selected for a group but that its terms match
    /// all the same, ascending, because they contain a selected modifier whole: avoiding
    /// "Players are Cursed with Vulnerability" also avoids the tier 17 modifier that
    /// curses with Vulnerability, Temporal Chains and Elemental Weakness. The search has
    /// no way to tell those apart, so the UI should show them.
    pub also_matches: Vec<usize>,
}

/// One group of the expression: the terms chosen (in [`searchable`] form) and which
/// selected mods each covers.
struct Group {
    terms: Vec<(String, Vec<usize>)>,
}

impl Group {
    /// Every modifier of the list one of the terms matches.
    fn matched(&self, effect: &[String]) -> BTreeSet<usize> {
        (0..effect.len()).filter(|&i| self.terms.iter().any(|(term, _)| effect[i].lines().any(|l| l.contains(term.as_str())))).collect()
    }

    fn render(&self, negate: bool) -> String {
        if self.terms.is_empty() {
            return String::new();
        }
        let body = self.terms.iter().map(|(t, _)| emit(t)).collect::<Vec<_>>().join("|");
        let term = if negate { format!("!{body}") } else { body };
        if term.contains(' ') { format!("\"{term}\"") } else { term }
    }
}

fn render(avoid: &Group, want: &Group) -> String {
    [avoid.render(true), want.render(false)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Builds the search expression.
///
/// `avoid` and `want` are indices into `all` (out of range and duplicate indices are
/// ignored; a modifier in both lists counts as avoided). The expression matches a map
/// when it has none of the avoided modifiers and, if any are wanted, at least one of them.
///
/// For every selected modifier a short piece of its text is chosen that occurs in no
/// unselected modifier and in none of the other text a map shows; one piece may serve
/// several selected modifiers. Pieces are made of letters and spaces; rolled values never
/// appear, and where a piece has to span a number it uses `\d+` (`e \d+% increased area`). Terms are never
/// approximated: a modifier that cannot be told apart, or whose term had to be dropped to
/// stay within `limit` characters (wanted modifiers go first, longest term first), is
/// listed in [`RegexResult::uncovered`] instead.
///
/// The one thing the search cannot do is separate a modifier from a stronger one that
/// repeats all of its lines; those are matched too and listed in
/// [`RegexResult::also_matches`]. A wanted modifier that an avoided one drags along this
/// way ends up in `uncovered`.
///
/// Only the built-in list of fixed map texts is protected from accidental hits; use
/// [`build_regex_with`] and [`map_background`] to protect the map names too.
pub fn build_regex(all: &[MapMod], avoid: &[usize], want: &[usize], limit: usize) -> RegexResult {
    build_regex_with(all, avoid, want, limit, &[])
}

/// Other text found on maps that no term may match: the map base names of the table
/// (`Shaper Guardian Map`, `Waystone (Tier 13)`) and, for PoE2, a few modifier lines the
/// export does not know, for [`build_regex_with`]. The fixed
/// lines of a map (`Item Quantity`, `Monster Pack Size`...) are always protected.
pub fn map_background(table: &ModTable) -> Vec<String> {
    let names: BTreeSet<String> = table.bases().iter().filter(|b| b.domain == "area").map(|b| b.name.clone()).collect();
    let unlisted: &[&str] = match table.game() {
        Game::Poe1 => &[],
        Game::Poe2 => POE2_UNLISTED_LINES,
    };
    // A line the export has since learned is a modifier to search for, not background.
    let known: HashSet<String> = if unlisted.is_empty() {
        HashSet::new()
    } else {
        map_mods(table).iter().flat_map(|m| m.text.lines().map(|l| searchable(&resolve_ranges(l))).collect::<Vec<_>>()).collect()
    };
    names.into_iter().chain(unlisted.iter().filter(|line| !known.contains(&searchable(line))).map(|line| line.to_string())).collect()
}

/// A number a map or waystone shows above its modifiers (`Atlas Drops: +52%`) that a
/// search can ask a minimum of; see [`at_least_term`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapNumber {
    /// Stable key, for settings: `atlas-drops`, `rarity`, `pack-size`...
    pub id: &'static str,
    /// The line's name as the map shows it.
    pub label: &'static str,
    /// The end of that name, as the term spells it: unique to the line on every map.
    term: &'static str,
    /// Only maps made before the game renamed the line carry it, such as those of Standard
    /// stashes: a minimum finds no map of the current version.
    pub old: bool,
}

const fn number(id: &'static str, label: &'static str, term: &'static str) -> MapNumber {
    MapNumber { id, label, term, old: false }
}

/// PoE1 3.30 shows `Atlas Drops` where maps had `Item Quantity`: no modifier of its maps
/// gives quantity any more.
const POE1_NUMBERS: &[MapNumber] = &[
    number("atlas-drops", "Atlas Drops", "atlas drops"),
    number("rarity", "Item Rarity", "item rarity"),
    number("pack-size", "Monster Pack Size", "pack size"),
    number("currency", "More Currency", "more currency"),
    number("maps", "More Maps", "more maps"),
    number("threads", "More Threads", "more threads"),
    number("cards", "More Divination Cards", "divination cards"),
    MapNumber { old: true, ..number("quantity", "Item Quantity", "quantity") },
];

/// PoE2 1.0 shows `Monster Rarity` and `Monster Effectiveness` where waystones had
/// `Rare Monsters` and `Magic Monsters` (the trade site's filters changed names the same
/// way). `Pack Size` was `Monster Pack Size`; the term fits both.
const POE2_NUMBERS: &[MapNumber] = &[
    number("rarity", "Item Rarity", "item rarity"),
    number("pack-size", "Pack Size", "pack size"),
    number("monster-rarity", "Monster Rarity", "monster rarity"),
    number("effectiveness", "Monster Effectiveness", "monster effectiveness"),
    number("waystones", "Waystone Drop Chance", "drop chance"),
    MapNumber { old: true, ..number("rare-monsters", "Rare Monsters", "rare monsters") },
    MapNumber { old: true, ..number("magic-monsters", "Magic Monsters", "magic monsters") },
];

/// The numbers of `game`'s maps or waystones a search can ask a minimum of: those seen on
/// maps copied from the game (`testdata/items`), the ones only old maps carry last.
pub fn map_numbers(game: Game) -> &'static [MapNumber] {
    match game {
        Game::Poe1 => POE1_NUMBERS,
        Game::Poe2 => POE2_NUMBERS,
    }
}

/// A pattern matching a whole decimal number of at least `min` (without leading zeros),
/// made of the regular expression forms map searches use: digits, `[a-b]`, `\d`, `+` and
/// `(...|...)`.
fn at_least_pattern(min: u32) -> String {
    let digits: Vec<u32> = min.to_string().chars().filter_map(|c| c.to_digit(10)).collect();
    let k = digits.len();
    let class = |lo: u32| match lo {
        0 => "\\d".to_owned(),
        9 => "9".to_owned(),
        lo => format!("[{lo}-9]"),
    };
    // Trailing zeros ask nothing of their digits: 80 is "[8-9]\d", not "9\d|8\d".
    let significant = k - digits.iter().rev().take_while(|d| **d == 0).count().min(k - 1);
    let mut alternatives: Vec<String> = Vec::new();
    for i in 0..significant {
        let lo = if i + 1 == significant { digits[i] } else { digits[i] + 1 };
        if lo > 9 {
            continue;
        }
        let prefix: String = digits[..i].iter().map(u32::to_string).collect();
        alternatives.push(format!("{prefix}{}{}", class(lo), "\\d".repeat(k - i - 1)));
    }
    // Any number with more digits.
    alternatives.push(format!("{}\\d+", "[1-9]".to_owned() + &"\\d".repeat(k - 1)));
    format!("({})", alternatives.join("|"))
}

/// The search term asking for `number` to be at least `min` percent:
/// `"atlas drops: \+([8-9]\d|[1-9]\d\d+)%"`. `None` for a minimum of 0, which every map meets.
/// A map without the line (a white map has no atlas drops) does not match.
pub fn at_least_term(number: &MapNumber, min: u32) -> Option<String> {
    (min > 0).then(|| format!("\"{}: \\+{}%\"", number.term, at_least_pattern(min)))
}

/// [`build_regex`] with extra `background` lines no term may match (see
/// [`map_background`]); a caller can add anything else it knows to sit next to maps.
pub fn build_regex_with(all: &[MapMod], avoid: &[usize], want: &[usize], limit: usize, background: &[String]) -> RegexResult {
    build_regex_full(all, avoid, want, limit, background, &[])
}

/// [`build_regex_with`] that also requires every term of `required` (from
/// [`at_least_term`]). Those are kept whole: modifier terms make way for them when the
/// expression would not fit in `limit`.
pub fn build_regex_full(all: &[MapMod], avoid: &[usize], want: &[usize], limit: usize, background: &[String], required: &[String]) -> RegexResult {
    let background: Vec<String> = BACKGROUND_TEXT.iter().map(|line| searchable(line)).chain(background.iter().map(|line| searchable(line))).collect();
    let avoid: BTreeSet<usize> = avoid.iter().copied().filter(|&i| i < all.len()).collect();
    let want: BTreeSet<usize> = want.iter().copied().filter(|&i| i < all.len() && !avoid.contains(&i)).collect();
    let effect: Vec<String> = all.iter().map(|m| searchable(&m.text)).collect();
    // The name of a magic map holds the affix names of its modifiers ("Punishing ... of
    // Stasis"), so the names of the other modifiers are text a term must not hit either.
    let full: Vec<String> = all.iter().map(|m| searchable(&format!("{}\n{}", m.full_text(), m.name))).collect();

    let lines: Vec<BTreeSet<String>> = all.iter().map(|m| text_template(&m.text).lines().map(str::to_string).collect()).collect();

    let mut avoid_group = choose_terms(&effect, &full, &lines, &background, &avoid);
    // A wanted modifier that the avoid terms hit can never be delivered.
    let dragged = avoid_group.matched(&effect);
    let reachable: BTreeSet<usize> = want.iter().copied().filter(|i| !dragged.contains(i)).collect();
    let mut want_group = choose_terms(&effect, &full, &lines, &background, &reachable);

    let whole = |avoid: &Group, want: &Group| {
        [render(avoid, want)].into_iter().chain(required.iter().cloned()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
    };
    let mut text = whole(&avoid_group, &want_group);
    while text.chars().count() > limit {
        let group = if want_group.terms.is_empty() { &mut avoid_group } else { &mut want_group };
        // Longest term first; among equals the one covering the fewest modifiers.
        let Some(drop) = (0..group.terms.len()).max_by_key(|&i| (emitted_len(&group.terms[i].0), usize::MAX - group.terms[i].1.len())) else {
            break;
        };
        group.terms.remove(drop);
        text = whole(&avoid_group, &want_group);
    }

    let (avoided, wanted) = (avoid_group.matched(&effect), want_group.matched(&effect));
    let uncovered: Vec<usize> = avoid
        .iter()
        .copied()
        .filter(|i| !avoided.contains(i))
        .chain(want.iter().copied().filter(|i| !wanted.contains(i) || avoided.contains(i)))
        .collect::<BTreeSet<usize>>()
        .into_iter()
        .collect();
    let also_matches: Vec<usize> = avoided
        .iter()
        .copied()
        .filter(|i| !avoid.contains(i))
        .chain(wanted.iter().copied().filter(|i| !want.contains(i) && !avoid.contains(i)))
        .collect::<BTreeSet<usize>>()
        .into_iter()
        .collect();
    let len = text.chars().count();
    RegexResult { fits: len <= limit, len, text, uncovered, also_matches }
}

/// Text no term may match, with one lazily built set of substrings per length so that a
/// membership test does not scan every line.
#[derive(Default)]
struct Forbidden<'a> {
    lines: Vec<&'a str>,
    by_len: HashMap<usize, HashSet<&'a [u8]>>,
}

impl Forbidden<'_> {
    fn contains(&mut self, term: &str) -> bool {
        let lines = &self.lines;
        self.by_len.entry(term.len()).or_insert_with(|| lines.iter().flat_map(|l| l.as_bytes().windows(term.len())).collect()).contains(term.as_bytes())
    }
}

/// Greedy weighted set cover over the shortest distinguishing substrings.
///
/// `lines` holds the line templates of every modifier. An unselected modifier that has
/// every line of a selected one is not forbidden: no text tells the two apart.
fn choose_terms(effect: &[String], full: &[String], lines: &[BTreeSet<String>], background: &[String], selected: &BTreeSet<usize>) -> Group {
    if selected.is_empty() {
        return Group { terms: Vec::new() };
    }
    let implied = |i: usize| selected.iter().any(|&s| !lines[s].is_empty() && lines[s].is_subset(&lines[i]));
    let mut forbidden = Forbidden::default();
    for (i, text) in full.iter().enumerate() {
        if !selected.contains(&i) && !implied(i) {
            forbidden.lines.extend(text.lines());
        }
    }
    forbidden.lines.extend(background.iter().flat_map(|text| text.lines()));

    // Candidate terms: for every start position, the shortest substring absent from the
    // forbidden text. Longer ones starting there match a subset of what it matches.
    let mut candidates: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for &i in selected {
        for line in effect[i].lines() {
            let bytes = line.as_bytes();
            for start in 0..bytes.len() {
                // Letters, spaces, `%` and the number placeholder; anything else (signs,
                // brackets, dots, apostrophes) would need escaping and ends the piece.
                let allowed = |b: u8| b.is_ascii_lowercase() || matches!(b, b' ' | b'#' | b'%');
                if !bytes[start].is_ascii_lowercase() {
                    continue;
                }
                for end in start + 1..=bytes.len().min(start + MAX_TERM_LEN) {
                    let last = bytes[end - 1];
                    if !allowed(last) {
                        break;
                    }
                    if end - start < MIN_TERM_LEN {
                        continue;
                    }
                    if !last.is_ascii_lowercase() {
                        continue;
                    }
                    let term = &line[start..end];
                    if !forbidden.contains(term) {
                        candidates.entry(term.to_string()).or_default();
                        break;
                    }
                }
            }
        }
    }
    for (term, mods) in &mut candidates {
        mods.extend(selected.iter().copied().filter(|&i| effect[i].lines().any(|l| l.contains(term.as_str()))));
    }

    let mut remaining: BTreeSet<usize> = selected.clone();
    let mut terms: Vec<(String, Vec<usize>)> = Vec::new();
    loop {
        // Most newly covered modifiers per character (the `|` separator counts).
        let mut best: Option<(&String, &Vec<usize>, usize)> = None;
        for (term, mods) in &candidates {
            let gain = mods.iter().filter(|i| remaining.contains(i)).count();
            if gain == 0 {
                continue;
            }
            let better = match best {
                None => true,
                Some((b, _, b_gain)) => {
                    let (len, b_len) = (emitted_len(term), emitted_len(b));
                    let (lhs, rhs) = (gain * (b_len + 1), b_gain * (len + 1));
                    lhs > rhs || (lhs == rhs && len < b_len)
                }
            };
            if better {
                best = Some((term, mods, gain));
            }
        }
        let Some((term, mods, _)) = best else { break };
        for i in mods {
            remaining.remove(i);
        }
        terms.push((term.clone(), mods.clone()));
    }

    // A later pick can make an earlier one redundant.
    let mut order: Vec<usize> = (0..terms.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(emitted_len(&terms[i].0)));
    let mut keep = vec![true; terms.len()];
    for i in order {
        let redundant = terms[i].1.iter().all(|m| terms.iter().enumerate().any(|(j, (_, mods))| j != i && keep[j] && mods.contains(m)));
        if redundant {
            keep[i] = false;
        }
    }
    let mut terms: Vec<(String, Vec<usize>)> = terms.into_iter().zip(keep).filter(|(_, k)| *k).map(|(t, _)| t).collect();
    terms.sort();
    Group { terms }
}

/// A search expression parsed once, to test many items: see [`search_matches`].
#[derive(Debug, Clone)]
pub struct SearchExpr {
    terms: Vec<(bool, SearchTerm)>,
}

#[derive(Debug, Clone)]
enum SearchTerm {
    Pattern(Regex),
    /// Not a valid regular expression: plain alternatives.
    Plain(Vec<String>),
}

impl SearchExpr {
    /// Parses an expression; never fails (a term that is not a valid regular expression
    /// is matched as plain text).
    pub fn parse(expression: &str) -> Self {
        let terms = search_terms(expression)
            .into_iter()
            .filter_map(|term| {
                let (negate, pattern) = match term.strip_prefix('!') {
                    Some(rest) => (true, rest),
                    None => (false, term.as_str()),
                };
                if pattern.is_empty() {
                    return None;
                }
                let compiled = match RegexBuilder::new(pattern).case_insensitive(true).build() {
                    Ok(re) => SearchTerm::Pattern(re),
                    Err(_) => SearchTerm::Plain(pattern.to_lowercase().split('|').filter(|a| !a.is_empty()).map(str::to_string).collect()),
                };
                Some((negate, compiled))
            })
            .collect();
        Self { terms }
    }

    /// True when the item text passes every term.
    pub fn matches(&self, item_text: &str) -> bool {
        let lower = item_text.to_lowercase();
        self.terms.iter().all(|(negate, term)| {
            let found = match term {
                SearchTerm::Pattern(re) => item_text.lines().any(|line| re.is_match(line)),
                SearchTerm::Plain(alternatives) => alternatives.iter().any(|alt| lower.lines().any(|line| line.contains(alt.as_str()))),
            };
            found != *negate
        })
    }
}

/// Evaluates a search expression against the text of one item the way the game does:
/// every space-separated term must match, `"..."` groups a term with spaces, `!` negates,
/// each term is a case-insensitive regular expression tried on every line. An empty
/// expression matches everything. Useful to preview a hand-edited expression; use
/// [`SearchExpr`] to test many items against one expression.
pub fn search_matches(expression: &str, item_text: &str) -> bool {
    SearchExpr::parse(expression).matches(item_text)
}

/// Splits an expression into its terms, honouring quotes.
fn search_terms(expression: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in expression.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    terms.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        terms.push(current);
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../testdata/reference/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn at_least_matches_exactly_the_numbers_from_its_minimum() {
        for min in (1..=1200).chain([1999, 2000, 9999]) {
            let pattern = at_least_pattern(min);
            let re = Regex::new(&format!("^{pattern}$")).unwrap();
            for v in 0..=2500u32 {
                assert_eq!(re.is_match(&v.to_string()), v >= min, "{min}: {pattern} on {v}");
            }
            assert!(re.is_match(&(min as u64 * 10).to_string()), "{min}: {pattern}");
        }
        assert_eq!(at_least_pattern(80), r"([8-9]\d|[1-9]\d\d+)");
        assert_eq!(at_least_pattern(85), r"(9\d|8[5-9]|[1-9]\d\d+)");
        assert_eq!(at_least_pattern(100), r"([1-9]\d\d|[1-9]\d\d\d+)");
    }

    fn table(game: Game) -> ModTable {
        let g = game.short();
        ModTable::from_repoe(game, &fixture(&format!("{g}_base_items.json")), &fixture(&format!("{g}_mods.json")), &[]).unwrap()
    }

    fn mods(game: Game) -> Vec<MapMod> {
        map_mods(&table(game))
    }

    fn simple(texts: &[&str]) -> Vec<MapMod> {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| MapMod { id: format!("m{i}"), name: String::new(), text: t.to_string(), reward_text: String::new(), kind: Affix::Prefix, rollable: true, danger: None })
            .collect()
    }

    fn find(mods: &[MapMod], needle: &str) -> usize {
        mods.iter().position(|m| m.text.contains(needle)).unwrap_or_else(|| panic!("no mod with {needle:?}"))
    }

    fn template_lines(m: &MapMod) -> BTreeSet<String> {
        text_template(&m.text).lines().map(str::to_string).collect()
    }

    /// Modifiers that hold every line of one of `selected`, `selected` included.
    fn closure(lines: &[BTreeSet<String>], selected: &[usize]) -> HashSet<usize> {
        (0..lines.len()).filter(|&i| selected.iter().any(|&s| lines[s].is_subset(&lines[i]))).collect()
    }

    /// The expression must behave exactly as the result says on every modifier of the
    /// list, and the result may only deviate from the selection in the documented ways.
    fn assert_exact(all: &[MapMod], avoid: &[usize], want: &[usize], result: &RegexResult) {
        let uncovered: HashSet<usize> = result.uncovered.iter().copied().collect();
        let also: HashSet<usize> = result.also_matches.iter().copied().collect();
        let want: Vec<usize> = want.iter().copied().filter(|i| !avoid.contains(i)).collect();
        assert!(uncovered.iter().all(|i| avoid.contains(i) || want.contains(i)), "{result:?}");
        // Extra matches are only ever modifiers that contain a selected one whole.
        let lines: Vec<BTreeSet<String>> = all.iter().map(template_lines).collect();
        let (avoid_closure, want_closure) = (closure(&lines, avoid), closure(&lines, &want));
        assert!(also.iter().all(|i| !avoid.contains(i) && (avoid_closure.contains(i) || want_closure.contains(i))), "{result:?}");

        let groups = search_terms(&result.text);
        assert!(groups.len() <= 2);
        let avoid_expr = groups.iter().find(|g| g.starts_with('!')).map(|g| SearchExpr::parse(&format!("\"{}\"", &g[1..])));
        let want_expr = groups.iter().find(|g| !g.starts_with('!')).map(|g| SearchExpr::parse(&format!("\"{g}\"")));
        let whole = SearchExpr::parse(&result.text);
        for (i, m) in all.iter().enumerate() {
            for text in [m.sample_text(), m.sample_full_text()] {
                let hit_avoid = avoid_expr.as_ref().is_some_and(|e| e.matches(&text));
                let hit_want = want_expr.as_ref().is_some_and(|e| e.matches(&text));
                assert!(!hit_avoid || avoid_closure.contains(&i), "avoid group hits {:?}: {:?}", m.text, result.text);
                assert!(!hit_want || want_closure.contains(&i), "want group hits {:?}: {:?}", m.text, result.text);
                if avoid.contains(&i) {
                    assert_eq!(hit_avoid, !uncovered.contains(&i), "avoided {:?}: {result:?}", m.text);
                } else if want.contains(&i) {
                    assert_eq!(hit_want && !hit_avoid, !uncovered.contains(&i), "wanted {:?}: {result:?}", m.text);
                } else {
                    assert_eq!(hit_avoid || hit_want, also.contains(&i), "unselected {:?}: {result:?}", m.text);
                }
                let expected = !hit_avoid && (want_expr.is_none() || hit_want);
                assert_eq!(whole.matches(&text), expected, "{:?} with {:?}", m.text, result.text);
            }
        }
        for line in BACKGROUND_TEXT {
            assert_eq!(whole.matches(line), want_expr.is_none(), "background {line:?} with {:?}", result.text);
        }
        assert_eq!(result.len, result.text.chars().count());
    }

    #[test]
    fn lists_map_mods_of_both_games() {
        let poe1 = mods(Game::Poe1);
        assert!(poe1.len() > 60, "{}", poe1.len());
        let regen = &poe1[find(&poe1, "cannot Regenerate")];
        assert_eq!(regen.text, "Players cannot Regenerate Life, Mana or Energy Shield");
        assert_eq!((regen.name.as_str(), regen.kind), ("of Stasis", Affix::Suffix));
        assert!(regen.reward_text.contains("Pack size") && regen.reward_text.contains("Atlas Drops"));
        assert!(!regen.reward_text.contains('['));
        assert_eq!(regen.danger, Some(MapDanger { severity: Severity::Deadly, label: "No regen".into() }));
        // Tier 17 modifiers are part of the list.
        assert!(poe1.iter().any(|m| m.text == "Area contains Drowning Orbs"));
        assert!(poe1.iter().any(|m| m.kind == Affix::Prefix) && poe1.iter().any(|m| m.kind == Affix::Suffix));
        // Tiers are merged: no two entries share an effect template and affix kind.
        let mut seen = HashSet::new();
        assert!(poe1.iter().all(|m| seen.insert((m.kind, template_lines(m)))));
        assert!(poe1.iter().all(|m| !m.text.is_empty()));

        let poe2 = mods(Game::Poe2);
        assert!(poe2.len() > 15, "{}", poe2.len());
        let fire = &poe2[find(&poe2, "Extra Fire")];
        assert_eq!(fire.name, "Infernal");
        assert!(fire.reward_text.contains("Waystones found in Area"));
        // The strongest tier is the one shown.
        let top = text_template(&fire.text);
        assert_eq!(top, "monsters deal #% of damage as extra fire");
        assert!(crate::modref::text_ranges(&fire.text)[0].1 > 14.0, "{}", fire.text);
    }

    #[test]
    fn preselects_dangerous_mods() {
        let all = mods(Game::Poe1);
        let rules = crate::map_danger::default_danger_rules(Game::Poe1);
        let picked = dangerous_mods(&all, &rules);
        assert!(picked.contains(&find(&all, "cannot Regenerate")));
        assert!(picked.contains(&find(&all, "Hexproof")));
        assert!(picked.contains(&find(&all, "Burning Ground")));
        // Harmless lines and wanted ones are not dangers.
        assert!(!picked.contains(&find(&all, "inhabited by Skeletons")));
        let wanted = wanted_mods(&all, &rules);
        let ratings = mod_ratings(&all, &rules);
        assert_eq!(wanted, (0..all.len()).filter(|i| ratings[*i] == Some(Severity::Good)).collect::<Vec<_>>());
        assert_eq!(picked, (0..all.len()).filter(|i| ratings[*i].is_some_and(|s| s >= Severity::Info)).collect::<Vec<_>>());
        assert!(wanted.contains(&find(&all, "Beyond")) && wanted.iter().all(|i| !picked.contains(i) && all[*i].danger.is_none()));
        assert!(picked.iter().all(|&i| all[i].danger.is_some()));
        assert_eq!(picked.len(), all.iter().filter(|m| m.danger.is_some()).count());
        let deadly = dangerous_mods_at_least(&all, &rules, Severity::Deadly);
        assert!(!deadly.is_empty() && deadly.len() < picked.len());
        // The player's own list decides, not the built-in one.
        let own = [DangerRule::substring("temporal chains", Severity::Warning, "TC")];
        let own_picked = dangerous_mods(&all, &own);
        let expected: Vec<usize> = (0..all.len()).filter(|&i| all[i].text.contains("Temporal Chains")).collect();
        assert!(!expected.is_empty());
        assert_eq!(own_picked, expected);
        let mut disabled = own.clone();
        disabled[0].enabled = false;
        assert!(dangerous_mods(&all, &disabled).is_empty());
    }

    #[test]
    fn sample_text_resolves_ranges() {
        let m = &simple(&["Monsters reflect (13-18)% of Elemental Damage\nPlayers have (60-50)% reduced Recovery"])[0];
        assert_eq!(m.sample_text(), "Monsters reflect 18% of Elemental Damage\nPlayers have 50% reduced Recovery");
    }

    #[test]
    fn empty_selection() {
        let all = mods(Game::Poe1);
        let r = build_regex(&all, &[], &[], 50);
        assert_eq!(r, RegexResult { text: String::new(), len: 0, fits: true, uncovered: vec![], also_matches: vec![] });
        assert!(search_matches(&r.text, "anything"));
        // Out of range indices are ignored.
        assert_eq!(build_regex(&all, &[9999], &[9999], 50).text, "");
        assert_eq!(build_regex(&[], &[0], &[], 50).text, "");
    }

    #[test]
    fn quoting_and_grouping() {
        let all = simple(&[
            "Monsters reflect 18% of Physical Damage",
            "Monsters reflect 18% of Elemental Damage",
            "Players are Cursed with Vulnerability",
            "Players are Cursed with Temporal Chains",
            "Area has patches of Burning Ground",
        ]);
        // One word tells it apart: no quotes needed.
        let r = build_regex(&all, &[2], &[], 50);
        assert!(r.text.starts_with('!') && !r.text.contains('"') && !r.text.contains(' '), "{}", r.text);
        assert_exact(&all, &[2], &[], &r);
        // Both reflect mods share one term.
        let r = build_regex(&all, &[0, 1], &[], 50);
        assert!(r.len <= 8 && !r.text.contains('|'), "{}", r.text);
        assert_exact(&all, &[0, 1], &[], &r);
        // A term with a space is quoted, with the `!` inside the quotes.
        let spaced = simple(&["of fire and ice", "fire of ice and", "ice and fire of"]);
        let r = build_regex(&spaced, &[0], &[], 50);
        assert!(r.text.starts_with("\"!") && r.text.ends_with('"') && r.text.contains(' '), "{}", r.text);
        assert_exact(&spaced, &[0], &[], &r);
        let r = build_regex(&spaced, &[], &[1], 50);
        assert!(r.text.starts_with('"') && !r.text.contains('!'), "{}", r.text);
        assert_exact(&spaced, &[], &[1], &r);
        // Avoid and want form two groups; a mod in both lists is avoided.
        let r = build_regex(&all, &[0, 1, 2], &[4, 2], 50);
        let groups = search_terms(&r.text);
        assert_eq!(groups.len(), 2, "{}", r.text);
        assert!(groups[0].starts_with('!') && !groups[1].starts_with('!'));
        assert_eq!(groups[0].matches('|').count(), 1);
        assert_exact(&all, &[0, 1, 2], &[4], &r);
        assert!(r.uncovered.is_empty());
    }

    #[test]
    fn never_uses_digits_or_shared_text() {
        let all = simple(&["Monsters have 30% more Life", "Monsters have 60% more Life", "Area contains 2 additional Bosses"]);
        // The two life mods differ only by a number: they cannot be told apart, and the result says so.
        let r = build_regex(&all, &[0], &[], 50);
        assert_eq!((r.uncovered.as_slice(), r.also_matches.as_slice()), (&[][..], &[1][..]));
        assert!(!r.text.chars().any(|c| c.is_ascii_digit()), "{}", r.text);
        assert_exact(&all, &[0], &[], &r);
        let r = build_regex(&all, &[0, 1], &[], 50);
        assert!(r.uncovered.is_empty() && !r.text.chars().any(|c| c.is_ascii_digit()), "{}", r.text);
        assert_exact(&all, &[0, 1], &[], &r);
        // A reward line is visible to the search but never used as a term.
        let mut with_reward = simple(&["Monsters fire 2 additional Projectiles", "Unique Boss has 30% increased Life"]);
        with_reward[0].reward_text = "20% increased Pack size".into();
        with_reward[1].reward_text = "20% increased Pack size\n5% more Maps found in Area".into();
        let r = build_regex(&with_reward, &[0], &[], 50);
        assert_exact(&with_reward, &[0], &[], &r);
        // Text every map shows cannot be a term either.
        let generic = simple(&["Nightmare Map", "Rare Monsters", "Deadly"]);
        let r = build_regex(&generic, &[0, 1, 2], &[], 50);
        assert_eq!(r.uncovered, vec![0, 1]);
        assert!(r.len == 5 && r.text.starts_with('!'), "{}", r.text);
    }

    /// Modifiers that can be isolated on their own. A few cannot: all their text also
    /// appears in a stronger modifier (the single curse inside the triple curse of tier 17).
    fn isolable(all: &[MapMod]) -> Vec<usize> {
        (0..all.len())
            .filter(|&i| {
                let r = build_regex(all, &[i], &[], usize::MAX);
                r.uncovered.is_empty() && r.also_matches.is_empty()
            })
            .collect()
    }

    #[test]
    fn contained_modifiers_are_reported() {
        let all = simple(&[
            "Players are Cursed with Vulnerability",
            "Players are Cursed with Vulnerability\nPlayers are Cursed with Temporal Chains",
            "Players are Cursed with Temporal Chains\nMonsters have 20% more Life",
            "Area has patches of Burning Ground",
        ]);
        // Avoiding the single curse cannot spare the double curse: say so.
        let r = build_regex(&all, &[0], &[], 50);
        assert!(r.uncovered.is_empty() && !r.text.is_empty());
        assert_eq!(r.also_matches, vec![1]);
        assert_exact(&all, &[0], &[], &r);
        // The other way round the double curse has a line of its own... shared with mod 2,
        // which does not contain it whole, so only the pair of lines could tell: uncovered.
        let r = build_regex(&all, &[1], &[], 50);
        assert_eq!((r.text.as_str(), r.uncovered.as_slice()), ("", &[1][..]));
        // Wanting something an avoided modifier drags along is reported as impossible.
        let r = build_regex(&all, &[0], &[1, 3], 50);
        assert_eq!((r.uncovered.as_slice(), r.also_matches.as_slice()), (&[1][..], &[1][..]));
        assert_exact(&all, &[0], &[1, 3], &r);
        // The real list: single curses sit inside the tier 17 triple curse.
        let poe1 = mods(Game::Poe1);
        let single = poe1.iter().position(|m| m.text == "Players are Cursed with Vulnerability").unwrap();
        let triple = poe1.iter().position(|m| m.text.lines().count() == 3 && m.text.contains("Cursed with Vulnerability")).unwrap();
        let r = build_regex(&poe1, &[single], &[], 50);
        assert_eq!((r.uncovered.as_slice(), r.also_matches.as_slice()), (&[][..], &[triple][..]));
        assert_exact(&poe1, &[single], &[], &r);
    }

    #[test]
    fn limit_handling() {
        let all = mods(Game::Poe1);
        let ok = isolable(&all);
        let avoid: Vec<usize> = ok.iter().copied().step_by(2).collect();
        let want: Vec<usize> = ok.iter().copied().skip(1).step_by(6).collect();
        let free = build_regex(&all, &avoid, &want, usize::MAX);
        assert!(free.uncovered.is_empty(), "{:?}", free.uncovered);
        assert!(free.len > 120, "{}", free.text);
        assert_exact(&all, &avoid, &want, &free);
        let mut last = usize::MAX;
        for limit in [250, 120, 50, 20, 6, 0] {
            let r = build_regex(&all, &avoid, &want, limit);
            assert!(r.fits && r.len <= limit, "{limit}: {}", r.text);
            assert_eq!(r.uncovered.is_empty(), free.len <= limit);
            assert!(r.uncovered.windows(2).all(|w| w[0] < w[1]));
            // Still exact for everything it claims to cover.
            assert_exact(&all, &avoid, &want, &r);
            assert!(r.len <= last);
            last = r.len;
        }
        assert_eq!(build_regex(&all, &avoid, &want, 0).text, "");
        // Wanted mods are given up before avoided ones.
        let both = build_regex(&all, &avoid[..3], &want[..3], usize::MAX);
        let avoid_only = build_regex(&all, &avoid[..3], &[], usize::MAX);
        let tight = build_regex(&all, &avoid[..3], &want[..3], avoid_only.len + 1);
        assert!(both.len > tight.len);
        assert_eq!(tight.text, avoid_only.text);
        assert_eq!(tight.uncovered.len(), 3);
        assert!(tight.uncovered.iter().all(|i| want.contains(i)));
    }

    #[test]
    fn exact_over_the_full_list_for_many_selections() {
        for game in Game::ALL {
            let all = mods(game);
            // Single modifiers, both ways. A modifier whose every line also belongs to some
            // other modifier, none of which holds it whole, cannot be searched for on its own.
            let mut unsearchable: BTreeSet<usize> = BTreeSet::new();
            for i in 0..all.len() {
                // Wanting is checked on every fourth modifier only, to keep the test quick.
                let selections = [(vec![i], vec![]), (vec![], vec![i])];
                for (avoid, want) in selections.iter().take(if i % 4 == 0 { 2 } else { 1 }) {
                    let r = build_regex(&all, avoid, want, usize::MAX);
                    assert!(r.text.chars().all(|c| c.is_ascii_lowercase() || matches!(c, ' ' | '|' | '!' | '"' | '%' | '\\' | '+')), "{}", r.text);
                    if !r.uncovered.is_empty() {
                        assert_eq!((r.text.as_str(), r.uncovered.as_slice()), ("", &[i][..]));
                        unsearchable.insert(i);
                    }
                    assert_exact(&all, avoid, want, &r);
                }
            }
            let rollable_unsearchable: Vec<&str> = unsearchable.iter().filter(|&&i| all[i].rollable).map(|&i| all[i].text.as_str()).collect();
            assert!(rollable_unsearchable.len() * 20 <= all.len(), "{game:?}: {rollable_unsearchable:#?}");
            assert!(unsearchable.len() * 8 <= all.len(), "{game:?}: {unsearchable:?}");
            let ok = isolable(&all);
            assert!(ok.len() * 10 >= all.len() * 8, "{game:?}: only {} of {} can be isolated", ok.len(), all.len());
            if game == Game::Poe2 {
                assert_eq!((ok.len(), unsearchable.len()), (all.len(), 0));
            }
            // Everything at once never needs a term per modifier.
            let everything: Vec<usize> = (0..all.len()).collect();
            let r = build_regex(&all, &everything, &[], usize::MAX);
            assert!(r.uncovered.is_empty() && r.also_matches.is_empty(), "{r:?}");
            assert_exact(&all, &everything, &[], &r);
            // Pseudo-random selections (fixed seed) of every density.
            let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
            let mut next = move || {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 33) as usize
            };
            for round in 0..8 {
                let density = 2 + round % 9;
                let avoid: Vec<usize> = (0..all.len()).filter(|_| next() % density == 0).collect();
                let want: Vec<usize> = (0..all.len()).filter(|_| next() % (density * 3) == 0).collect();
                let free = build_regex(&all, &avoid, &want, usize::MAX);
                assert_exact(&all, &avoid, &want, &free);
                // Without a limit only wanted modifiers dragged along by avoided ones are lost.
                assert!(
                    free.uncovered.iter().all(|i| unsearchable.contains(i) || (want.contains(i) && !avoid.contains(i))),
                    "{game:?} round {round}: {:?}",
                    free.uncovered
                );
                for limit in [250, 50] {
                    let r = build_regex(&all, &avoid, &want, limit);
                    assert!(r.fits && r.len <= limit);
                    assert!(free.uncovered.iter().all(|i| r.uncovered.contains(i)));
                    assert_exact(&all, &avoid, &want, &r);
                }
            }
        }
    }

    /// Expressions are checked against maps copied from the game, not only against the list.
    #[test]
    fn real_map_texts() {
        let item = |path: &str| fixture(&format!("../items/{path}"));
        // The advanced copy format writes rolls as `18(15-19)%`: the annotation is dropped.
        let annotation = Regex::new(r"(\d)\([^)]*\)").unwrap();
        for (game, files) in [
            (Game::Poe1, vec!["poe1/map_cruel_stone.txt", "poe1/map_malevolent_secrets.txt", "poe1/map_arcane_artifice.txt"]),
            (Game::Poe2, vec!["poe2/waystone_putrid_navigation.txt", "poe2/waystone_barren_frontier.txt"]),
        ] {
            let table = table(game);
            let all = map_mods(&table);
            let background = map_background(&table);
            assert!(background.len() >= 16 && background.iter().any(|name| name == "Strand Map" || name == "Waystone (Tier 13)"));
            // One expression refusing and one wanting each modifier, built once per game.
            let single: Vec<(RegexResult, RegexResult)> = (0..all.len())
                .map(|i| (build_regex_with(&all, &[i], &[], usize::MAX, &background), build_regex_with(&all, &[], &[i], usize::MAX, &background)))
                .collect();
            for file in files {
                let text = item(file);
                let on_map: HashSet<String> = text.lines().map(|l| text_template(&annotation.replace_all(l, "$1"))).collect();
                let text = annotation.replace_all(&text, "$1").into_owned();
                let mut present = 0;
                for (i, m) in all.iter().enumerate() {
                    let lines = template_lines(m);
                    let has_all = lines.iter().all(|l| on_map.contains(l));
                    let has_none = !lines.iter().any(|l| on_map.contains(l));
                    let (r, wanted) = &single[i];
                    if r.text.is_empty() {
                        continue;
                    }
                    present += usize::from(has_all);
                    // Refusing a modifier the map has hides the map; one it lacks keeps it.
                    if has_all {
                        assert!(!search_matches(&r.text, &text), "{file}: {:?} should hide the map ({})", m.text, r.text);
                        assert!(search_matches(&wanted.text, &text), "{file}: wanting {:?} ({})", m.text, wanted.text);
                    } else if has_none {
                        assert!(search_matches(&r.text, &text), "{file}: {:?} should keep the map ({})", m.text, r.text);
                        assert!(!search_matches(&wanted.text, &text), "{file}: not wanting {:?} ({})", m.text, wanted.text);
                    }
                }
                assert!(present >= 2, "{file}: only {present} listed modifiers recognised on the map");
            }
        }
        // The concrete case: refuse no-regen maps, within the tightest limit.
        let table = table(Game::Poe1);
        let (all, background) = (map_mods(&table), map_background(&table));
        let cruel = item("poe1/map_cruel_stone.txt");
        let r = build_regex_with(&all, &[find(&all, "cannot Regenerate")], &[], CONSERVATIVE_SEARCH_LIMIT, &background);
        assert!(r.fits && r.uncovered.is_empty() && !search_matches(&r.text, &cruel), "{r:?}");
        let avoid = [find(&all, "Burning Ground"), find(&all, "Hexproof")];
        let r = build_regex_with(&all, &avoid, &[find(&all, "Maven interferes")], CONSERVATIVE_SEARCH_LIMIT, &background);
        assert!(r.fits && r.uncovered.is_empty() && search_matches(&r.text, &cruel), "{r:?}");
        // A minimum on the numbers above the modifiers.
        let quantity = map_numbers(Game::Poe1).iter().find(|n| n.id == "quantity").unwrap();
        assert_eq!(at_least_term(quantity, 0), None);
        let term = at_least_term(quantity, 80).unwrap();
        assert_eq!(term, r#""quantity: \+([8-9]\d|[1-9]\d\d+)%""#);
        assert!(search_matches(&term, &cruel), "Item Quantity: +110%");
        assert!(search_matches(&at_least_term(quantity, 110).unwrap(), &cruel));
        assert!(!search_matches(&at_least_term(quantity, 111).unwrap(), &cruel));
        let rarity = map_numbers(Game::Poe1).iter().find(|n| n.id == "rarity").unwrap();
        assert!(search_matches(&at_least_term(rarity, 111).unwrap(), &cruel) && !search_matches(&at_least_term(rarity, 112).unwrap(), &cruel));
        // The lines of the current versions: PoE1 3.30 and PoE2 1.0 renamed some of them.
        let passes = |game: Game, id: &str, min: u32, file: &str| {
            let number = map_numbers(game).iter().find(|n| n.id == id).unwrap_or_else(|| panic!("{id}"));
            search_matches(&at_least_term(number, min).unwrap(), &item(file))
        };
        for (game, id, file, value) in [
            (Game::Poe1, "atlas-drops", "poe1/map_torture_direction.txt", 52),
            (Game::Poe1, "atlas-drops", "poe1/map_pernicious_solitude.txt", 75),
            (Game::Poe1, "rarity", "poe1/map_pernicious_solitude.txt", 45),
            (Game::Poe1, "pack-size", "poe1/map_pernicious_solitude.txt", 29),
            (Game::Poe1, "quantity", "poe1/map_malevolent_secrets.txt", 101),
            (Game::Poe1, "maps", "poe1/map_malevolent_secrets.txt", 110),
            (Game::Poe1, "threads", "poe1/map_malevolent_secrets.txt", 35),
            (Game::Poe1, "currency", "poe1/map_malevolent_secrets.txt", 45),
            (Game::Poe2, "monster-rarity", "poe2/waystone_barren_frontier.txt", 103),
            (Game::Poe2, "waystones", "poe2/waystone_barren_frontier.txt", 120),
            (Game::Poe2, "effectiveness", "poe2/waystone_barren_resolve.txt", 42),
            (Game::Poe2, "pack-size", "poe2/waystone_barren_resolve.txt", 22),
            (Game::Poe2, "rarity", "poe2/waystone_barren_resolve.txt", 26),
        ] {
            assert!(passes(game, id, value, file) && !passes(game, id, value + 1, file), "{file}: {id} {value}");
        }
        // The old names match none of those maps, and say so.
        for (game, id, file) in [
            (Game::Poe1, "quantity", "poe1/map_torture_direction.txt"),
            (Game::Poe1, "quantity", "poe1/map_pernicious_solitude.txt"),
            (Game::Poe2, "rare-monsters", "poe2/waystone_barren_frontier.txt"),
            (Game::Poe2, "magic-monsters", "poe2/waystone_barren_resolve.txt"),
        ] {
            assert!(!passes(game, id, 1, file), "{file}: {id}");
        }
        let old = |game| map_numbers(game).iter().filter(|n| n.old).map(|n| n.id).collect::<Vec<_>>();
        assert_eq!((old(Game::Poe1), old(Game::Poe2)), (vec!["quantity"], vec!["rare-monsters", "magic-monsters"]));
        // No term fits two of the lines a map shows.
        for game in Game::ALL {
            let lines: Vec<String> = map_numbers(game).iter().map(|n| format!("{}: +99% (augmented)", n.label)).collect();
            for n in map_numbers(game) {
                let term = at_least_term(n, 1).unwrap();
                assert_eq!(lines.iter().filter(|l| search_matches(&term, l)).count(), 1, "{term}");
            }
        }
        // A map without the line, or with another line ending the same way, does not pass.
        assert!(!search_matches(&term, "Item Rarity: +110% (augmented)\nMore Currency: +110% (augmented)"));
        // Required terms stay whole; the modifier terms make way for them.
        let r = build_regex_full(&all, &[find(&all, "cannot Regenerate")], &[], term.chars().count() + 3, &background, std::slice::from_ref(&term));
        assert_eq!((r.text.as_str(), r.uncovered.len()), (term.as_str(), 1), "{r:?}");
        let r = build_regex_full(&all, &[find(&all, "cannot Regenerate")], &[], CONSERVATIVE_SEARCH_LIMIT, &background, std::slice::from_ref(&term));
        assert!(r.fits && r.uncovered.is_empty() && r.text.ends_with(&term) && !search_matches(&r.text, &cruel), "{r:?}");
        // Required terms longer than the limit on their own are kept, and the result says it does not fit.
        let r = build_regex_full(&all, &[find(&all, "cannot Regenerate")], &[], term.chars().count() - 1, &background, std::slice::from_ref(&term));
        assert_eq!((r.text.as_str(), r.fits, r.uncovered.len()), (term.as_str(), false, 1), "{r:?}");
        // A line the export lists is searchable, not background.
        let table2 = self::table(Game::Poe2);
        let (all2, background2) = (map_mods(&table2), map_background(&table2));
        let armoured = find(&all2, "Monsters are Armoured");
        assert!(!background2.iter().any(|l| l == "Monsters are Armoured"), "{background2:?}");
        let r = build_regex_with(&all2, &[armoured], &[], usize::MAX, &background2);
        assert!(r.uncovered.is_empty() && !r.text.is_empty(), "{r:?}");
        // Map names are protected only when given as background.
        let names = simple(&["Guardians"]);
        let name = ["Shaper Guardian Map".to_string()];
        assert_eq!(build_regex(&names, &[0], &[], 50).text, "!ardi");
        assert_eq!(build_regex_with(&names, &[0], &[], 50, &name).text, "!ians");
    }

    /// Numbers over the full RePoE documents: `SEXTANT_REPOE_DIR=... cargo test -p sextant-core
    /// mapregex -- --ignored --nocapture` (same directory layout as the modref coverage test).
    #[test]
    #[ignore = "needs the full RePoE documents"]
    fn full_data_numbers() {
        let dir = std::env::var("SEXTANT_REPOE_DIR").expect("SEXTANT_REPOE_DIR");
        for game in Game::ALL {
            let read = |f: &str| std::fs::read_to_string(format!("{dir}/{}/{f}", game.short())).unwrap();
            let table = ModTable::from_repoe(game, &read("base_items.min.json"), &read("mods.min.json"), &[]).unwrap();
            let (all, background) = (map_mods(&table), map_background(&table));
            let rollable: Vec<usize> = (0..all.len()).filter(|&i| all[i].rollable).collect();
            let started = std::time::Instant::now();
            let singles: Vec<RegexResult> = (0..all.len()).map(|i| build_regex_with(&all, &[i], &[], usize::MAX, &background)).collect();
            let per_call = started.elapsed() / all.len() as u32;
            let unsearchable = rollable.iter().filter(|&&i| !singles[i].uncovered.is_empty()).count();
            let dragging = rollable.iter().filter(|&&i| !singles[i].also_matches.is_empty()).count();
            let dangerous: Vec<usize> = dangerous_mods(&all, &crate::map_danger::default_danger_rules(game)).into_iter().filter(|i| all[*i].rollable).collect();
            let danger = build_regex_with(&all, &dangerous, &[], usize::MAX, &background);
            let everything = build_regex_with(&all, &rollable, &[], usize::MAX, &background);
            println!(
                "{game:?}: {} map mods ({} rollable), {} background names, {per_call:?} per single build; rollable: {unsearchable} unsearchable alone, {dragging} drag a stronger mod along",
                all.len(),
                rollable.len(),
                background.len()
            );
            println!("  all {} default-dangerous rollable mods: {} chars, uncovered {:?}: {}", dangerous.len(), danger.len, danger.uncovered, danger.text);
            println!("  every rollable mod: {} chars, {} uncovered", everything.len, everything.uncovered.len());
            for i in rollable.iter().filter(|&&i| !singles[i].uncovered.is_empty()) {
                println!("  unsearchable alone: {:?}", all[*i].text);
            }
            assert_exact(&all, &dangerous, &[], &danger);
        }
    }

    #[test]
    fn evaluator_follows_game_syntax() {
        let item = "Rarity: Rare\nMonsters reflect 18% of Physical Damage\nPlayers are Cursed with Vulnerability";
        assert!(search_matches("", item));
        assert!(search_matches("reflect", item));
        assert!(search_matches("REFLECT vuln", item));
        assert!(!search_matches("reflect chains", item));
        assert!(search_matches("chains|vuln", item));
        assert!(!search_matches("!chains|vuln", item));
        assert!(search_matches("!chains|burning", item));
        assert!(search_matches("\"of phys\"", item));
        assert!(!search_matches("\"!of phys|temporal\"", item));
        assert!(search_matches("\"!of ele|temporal\" \"d with v\"", item));
        // Terms are regular expressions, matched line by line.
        assert!(search_matches("reflect.*phys", item));
        assert!(!search_matches("reflect.*vuln", item));
        assert_eq!(search_terms("\"!a b|c\"  d \"e f\""), ["!a b|c", "d", "e f"]);
    }

    #[test]
    fn default_limits() {
        assert_eq!(CONSERVATIVE_SEARCH_LIMIT, 50);
        assert!(Game::ALL.iter().all(|g| search_limit(*g) >= CONSERVATIVE_SEARCH_LIMIT));
    }
}
