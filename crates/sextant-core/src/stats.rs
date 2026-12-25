//! Matching of modifier lines to trade stat ids.
//!
//! The trade site lists one text for a modifier. The game has several for many of them and picks
//! one by the value: `10% chance to Maim on Hit`, and `Maim on Hit` at 100%. The others are in
//! `stats/wording_poe1.tsv` and `stats/wording_poe2.tsv` (`tools/gen_stat_wording.py` makes them).

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::data::{GameData, StatEntry, fuzzy_key, template_key};
use crate::item::ModKind;

/// Result of matching one modifier to the stats document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatMatch {
    /// Matching trade stat ids. The first is the preferred one; more than one means the same text
    /// exists under several ids of the same group and a search should accept any of them.
    pub ids: Vec<String>,
    /// Trade text of the preferred stat, with `#` placeholders.
    pub text: String,
    /// Stat group of the preferred id (`explicit`, `implicit`, `crafted`...).
    pub group: String,
    /// Value to search for: the first number, or the middle of two (`Adds # to #`).
    /// Already negated when `inverted` is set.
    pub value: Option<f64>,
    /// Every placeholder value in order (negated when `inverted`).
    pub values: Vec<f64>,
    /// Which number of the modifier's text each of `values` is, counted from 0. Empty when the
    /// text does not show the value (`Maim on Hit` is 100%).
    #[serde(default)]
    pub places: Vec<usize>,
    /// The item says `reduced`/`less` where the trade stat says `increased`/`more` (or vice versa).
    pub inverted: bool,
    /// Option id for option-type stats.
    pub option: Option<i64>,
    /// The chosen stat is a `(Local)` variant.
    pub local: bool,
    /// The site lists this stat for other kinds of modifiers only, such as a rune's line it knows
    /// as an explicit modifier. It counts in the totals; a search for it finds other items.
    #[serde(default)]
    pub foreign: bool,
}

impl StatMatch {
    /// The value is the middle of two (`Adds # to #`). Otherwise a second number is a condition,
    /// as in `#% chance to Trigger a Socketed Spell when you Spend at least # Mana`.
    pub(crate) fn is_range(&self) -> bool {
        self.values.len() > 1 && self.text.split_once('#').is_some_and(|(_, rest)| rest.starts_with(" to #"))
    }
}

/// What the matcher needs to know about the item a modifier sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchContext<'a> {
    /// Kind of the modifier, used to pick the stat group.
    pub kind: ModKind,
    /// The item is a weapon: weapon-local stats are preferred.
    pub weapon: bool,
    /// The item is an armour piece: defence-local stats are preferred.
    pub armour: bool,
    /// Stat group to try before the kind's own groups (e.g. `sanctum` for relics).
    pub group_hint: Option<&'a str>,
    /// `Item Class:` of the item, used to pick between scoped stats such as `(Charm)` / `(Shields)`.
    pub item_class: &'a str,
}

impl MatchContext<'_> {
    /// Context for a modifier of `kind` on an item that is neither weapon nor armour.
    pub fn new(kind: ModKind) -> Self {
        MatchContext { kind, weapon: false, armour: false, group_hint: None, item_class: "" }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Seg {
    Text(String),
    Num { raw: String, value: f64 },
}

/// Splits a line into literal text and numbers (`+12`, `-3.5`, `1,043`).
pub(crate) fn tokenize(text: &str) -> Vec<Seg> {
    let chars: Vec<char> = text.chars().collect();
    let mut segs = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        let sign = (c == '+' || c == '-')
            && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit())
            && prev.is_none_or(|p| p.is_whitespace() || p == '(' || p == ':');
        let digit = c.is_ascii_digit() && prev.is_none_or(|p| !p.is_alphanumeric() && p != '_');
        if sign || digit {
            let start = i;
            if sign {
                i += 1;
            }
            while i < chars.len() {
                let d = chars[i];
                let next_digit = chars.get(i + 1).is_some_and(|n| n.is_ascii_digit());
                let thousands = d == ',' && next_digit && chars.get(i + 3).is_some_and(|n| n.is_ascii_digit());
                if d.is_ascii_digit() || (d == '.' && next_digit) || thousands {
                    i += 1;
                } else {
                    break;
                }
            }
            let raw: String = chars[start..i].iter().collect();
            match raw.replace(',', "").parse::<f64>() {
                Ok(value) => {
                    if !buf.is_empty() {
                        segs.push(Seg::Text(std::mem::take(&mut buf)));
                    }
                    segs.push(Seg::Num { raw, value });
                }
                Err(_) => buf.push_str(&raw),
            }
        } else {
            buf.push(c);
            i += 1;
        }
    }
    if !buf.is_empty() {
        segs.push(Seg::Text(buf));
    }
    segs
}

/// A match together with the numbers of the line that stand for the stat's placeholders.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub stat: StatMatch,
    /// Bit `n` for the `n`th number.
    mask: u32,
}

impl Found {
    /// Whether number `n` of the matched text, counted from 0, is one of the stat's values. The
    /// others belong to its wording ("for 4 seconds").
    pub fn holds_place(&self, n: usize) -> bool {
        self.mask == u32::MAX || (n < 32 && self.mask & (1 << n) != 0)
    }
}

/// One way to read a line: some of its numbers are values, the others part of the wording.
struct Reading {
    mask: u32,
    /// The text with `#` for the values, see [`template_key`].
    key: String,
    values: Vec<f64>,
    /// Which number of the line each value is.
    places: Vec<usize>,
}

/// Every way to read a line, those with more values first.
fn readings(text: &str) -> Vec<Reading> {
    let segs = tokenize(text);
    let count = segs.iter().filter(|s| matches!(s, Seg::Num { .. })).count();
    masks(count).into_iter().map(|mask| read(&segs, mask)).collect()
}

fn read(segs: &[Seg], mask: u32) -> Reading {
    let mut out = String::new();
    let (mut values, mut places) = (Vec::new(), Vec::new());
    let mut n = 0;
    for seg in segs {
        match seg {
            Seg::Text(t) => out.push_str(t),
            Seg::Num { raw, value } => {
                if n < 32 && mask & (1 << n) != 0 {
                    out.push('#');
                    values.push(*value);
                    places.push(n);
                } else {
                    out.push_str(raw);
                }
                n += 1;
            }
        }
    }
    Reading { mask, key: template_key(&out), values, places }
}

fn masks(count: usize) -> Vec<u32> {
    if count == 0 {
        return vec![0];
    }
    if count > 6 {
        return vec![u32::MAX, 0];
    }
    let mut all: Vec<u32> = (0..(1u32 << count)).collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.count_ones()));
    all
}

/// How a text the site does not have tells the value the site compares.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Worth {
    /// The number at this place among the text's placeholders; with `pair` the middle of it and the next.
    Number { at: usize, pair: bool, negated: bool },
    /// A value the text does not show.
    Fixed(f64),
    /// The text does not tell.
    Unknown,
}

impl Worth {
    /// Reads the third column of the tables: `#1`, `-#1`, `#1#2`, `100` or nothing.
    fn parse(rule: &str) -> Self {
        let (negated, numbers) = rule.strip_prefix('-').filter(|r| r.starts_with('#')).map_or((false, rule), |r| (true, r));
        let mut numbers = numbers.split('#').skip(1).filter_map(|n| n.parse::<usize>().ok());
        match numbers.next() {
            Some(first) => Worth::Number { at: first.saturating_sub(1), pair: numbers.next().is_some(), negated },
            None => rule.parse().map_or(Worth::Unknown, Worth::Fixed),
        }
    }
}

/// A text of a modifier that the site lists under another one.
struct Wording {
    /// The site's id without its group.
    stat: String,
    worth: Worth,
}

/// The other texts of a game's modifiers, by [`template_key`].
fn wordings(game: Game) -> &'static HashMap<String, Vec<Wording>> {
    static TABLES: [OnceLock<HashMap<String, Vec<Wording>>>; 2] = [OnceLock::new(), OnceLock::new()];
    let (table, rows) = match game {
        Game::Poe1 => (&TABLES[0], include_str!("stats/wording_poe1.tsv")),
        Game::Poe2 => (&TABLES[1], include_str!("stats/wording_poe2.tsv")),
    };
    table.get_or_init(|| {
        let mut out: HashMap<String, Vec<Wording>> = HashMap::new();
        for row in rows.lines() {
            let mut columns = row.split('\t');
            if let (Some(text), Some(id), Some(worth)) = (columns.next(), columns.next(), columns.next()) {
                out.entry(text.replace("\\n", "\n")).or_default().push(Wording { stat: format!("stat_{id}"), worth: Worth::parse(worth) });
            }
        }
        out
    })
}

/// PROTOTYPE switch, for the benchmark to compare both ways.
pub static PREFILTER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn wording_coarse_keys(game: Game) -> std::collections::HashSet<String> {
    wordings(game).keys().map(|k| crate::data::coarse_key(&fuzzy_key(k))).collect()
}

fn group_order(kind: ModKind) -> &'static [&'static str] {
    match kind {
        ModKind::Implicit => &["implicit", "enchant", "explicit"],
        ModKind::Explicit | ModKind::Mutated => &["explicit"],
        ModKind::Crafted => &["crafted", "explicit"],
        ModKind::Fractured => &["fractured", "explicit"],
        ModKind::Enchant => &["enchant", "implicit", "explicit"],
        ModKind::Rune => &["rune", "enchant", "explicit"],
        ModKind::Desecrated => &["desecrated", "explicit"],
        ModKind::Scourge => &["scourge", "explicit"],
        ModKind::Crucible => &["crucible", "explicit"],
        ModKind::Veiled => &["veiled", "explicit"],
    }
}

fn is_defence_local(text: &str) -> bool {
    let t = text.to_lowercase();
    ["armour", "evasion", "energy shield", "ward", "block"].iter().any(|w| t.contains(w))
}

/// Groups of the site that stand for a kind of modifier. The others (`pseudo`, `skill`,
/// `ultimatum`...) hold lines the game does not mark as theirs.
const KINDS: [&str; 11] = ["explicit", "implicit", "enchant", "crafted", "fractured", "rune", "desecrated", "scourge", "crucible", "veiled", "imbued"];

/// Where to look for a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Among {
    /// The stats of the modifier's own kind.
    Own,
    /// All others.
    Others,
}

fn is_own(group: &str, ctx: &MatchContext) -> bool {
    ctx.group_hint == Some(group) || group_order(ctx.kind)[0] == group
}

/// The stats to search for out of those with a matching text, best first. All are of one group and
/// differ in nothing but their id.
fn choose<'a>(data: &'a GameData, candidates: &[u32], ctx: &MatchContext, among: Among) -> Vec<&'a StatEntry> {
    let order = group_order(ctx.kind);
    let rank = |group: &str| -> usize {
        if ctx.group_hint == Some(group) {
            0
        } else if let Some(p) = order.iter().position(|g| *g == group) {
            p + 1
        } else if group == "pseudo" {
            1000
        } else {
            100
        }
    };
    let mut pool: Vec<&StatEntry> = candidates.iter().map(|&i| &data.stats[i as usize]).filter(|s| is_own(&s.group, ctx) == (among == Among::Own)).collect();
    // When several groups tie at the fallback rank keep only the first group seen.
    let Some(group) = pool.iter().map(|s| s.group.as_str()).min_by_key(|g| rank(g)) else { return Vec::new() };
    pool.retain(|s| s.group == group);
    if pool.iter().any(|s| s.local) && pool.iter().any(|s| !s.local) {
        let local_stat = pool.iter().find(|s| s.local).map(|s| is_defence_local(&s.text)).unwrap_or(false);
        let want_local = if local_stat { ctx.armour } else { ctx.weapon };
        pool.retain(|s| s.local == want_local);
    }
    // Scoped variants: `(Charm)`, `(Shields)`, `(Legacy)`...
    let scope_score = |s: &StatEntry| -> i32 {
        match s.scope.as_deref() {
            None | Some("Global") => 1,
            Some("Legacy") => -1,
            Some(scope) => {
                if !ctx.item_class.is_empty() && ctx.item_class.contains(scope.trim_end_matches('s')) {
                    2
                } else {
                    0
                }
            }
        }
    };
    let best_scope = pool.iter().map(|s| scope_score(s)).max().unwrap_or(1);
    pool.retain(|s| scope_score(s) == best_scope);
    let option = pool[0].option;
    pool.retain(|s| s.option == option);
    pool
}

/// What a line becomes when `pool` is what its text stands for.
fn found(pool: &[&StatEntry], ctx: &MatchContext, mask: u32, values: Vec<f64>, places: Vec<usize>, inverted: bool) -> Option<Found> {
    let first = pool.first()?;
    let mut ids: Vec<String> = Vec::new();
    for s in pool {
        if !ids.contains(&s.id) {
            ids.push(s.id.clone());
        }
    }
    let values: Vec<f64> = values.into_iter().map(|v| if inverted { -v } else { v }).collect();
    let mut stat = StatMatch {
        ids,
        text: first.text.clone(),
        group: first.group.clone(),
        value: None,
        values,
        places,
        inverted,
        option: first.option,
        local: first.local,
        foreign: KINDS.contains(&first.group.as_str()) && !is_own(&first.group, ctx),
    };
    stat.value = match stat.values.as_slice() {
        [low, high, ..] if stat.is_range() => Some((low + high) / 2.0),
        values => values.first().copied(),
    };
    Some(Found { stat, mask })
}

/// A search for one line in a part of the stats document.
struct Search<'a> {
    data: &'a GameData,
    ctx: &'a MatchContext<'a>,
    among: Among,
}

impl Search<'_> {
    /// A text of the site that is the line's word for word.
    fn exact(&self, line: &[Reading], inverted: bool) -> Option<Found> {
        line.iter().find_map(|r| {
            let mut pool = choose(self.data, self.data.stats_by_template(&r.key), self.ctx, self.among);
            // Two modifiers can share a text the site has for only one of them: `Map contains 2
            // additional Strongboxes` is a tablet's and a map boss's.
            if !inverted
                && let Some(group) = pool.first().map(|s| s.group.as_str())
                && let Some(others) = wordings(self.data.game).get(&r.key)
            {
                let counts = |w: &&Wording| w.worth == Worth::Fixed(1.0) || w.worth == Worth::Number { at: 0, pair: false, negated: false };
                pool.extend(others.iter().filter(counts).filter_map(|w| self.data.stat(&format!("{group}.{}", w.stat))));
            }
            found(&pool, self.ctx, r.mask, r.values.clone(), r.places.clone(), inverted)
        })
    }

    /// Another text the game has for one of the site's modifiers.
    fn worded(&self, line: &[Reading]) -> Option<Found> {
        line.iter().find_map(|r| {
            let rows = wordings(self.data.game).get(&r.key)?;
            let entries: Vec<u32> = rows.iter().flat_map(|w| KINDS.iter().filter_map(|kind| self.data.stat_index(&format!("{kind}.{}", w.stat)))).collect();
            let pool = choose(self.data, &entries, self.ctx, self.among);
            let row = rows.iter().find(|w| pool.first().is_some_and(|s| s.id.ends_with(&w.stat)))?;
            let (values, places, negated) = match row.worth {
                Worth::Number { at, pair, negated } => {
                    let end = (at + if pair { 2 } else { 1 }).min(r.values.len());
                    let range = at.min(end)..end;
                    (r.values[range.clone()].to_vec(), r.places[range].to_vec(), negated)
                }
                Worth::Fixed(value) => (vec![value], Vec::new(), false),
                Worth::Unknown => (Vec::new(), Vec::new(), false),
            };
            found(&pool, self.ctx, r.mask, values, places, negated)
        })
    }

    /// A text of the site that differs in an article or a plural.
    fn loose(&self, line: &[Reading], inverted: bool) -> Option<Found> {
        line.iter().find_map(|r| {
            let pool = choose(self.data, self.data.stats_by_fuzzy(&fuzzy_key(&r.key)), self.ctx, self.among);
            found(&pool, self.ctx, r.mask, r.values.clone(), r.places.clone(), inverted)
        })
    }

    fn direct(&self, text: &str, inverted: bool) -> Option<Found> {
        if PREFILTER.load(std::sync::atomic::Ordering::Relaxed) && !self.data.may_match(text) {
            return None;
        }
        let line = readings(text);
        self.exact(&line, inverted).or_else(|| self.loose(&line, inverted))
    }

    /// Map modifiers at 100% drop the chance: `Monsters Blind on Hit` is `Monsters have #% chance to
    /// Blind on Hit`. For those the tables do not know yet.
    fn full_chance(&self, text: &str) -> Option<Found> {
        let rest = text.strip_prefix("Monsters ").filter(|r| !r.contains('\n'))?;
        let mut m = self.direct(&format!("Monsters have 100% chance to {rest}"), false).filter(|m| m.stat.values.len() == 1)?;
        // The only value is the one put in front.
        m.stat.places.clear();
        m.mask = 0;
        Some(m)
    }

    /// `10% reduced` for a stat the site has as `increased`.
    fn opposite(&self, text: &str) -> Option<Found> {
        ANTONYMS.iter().find_map(|(from, to)| self.direct(&swap_word(text, from, to)?, true).filter(|m| !m.stat.values.is_empty()))
    }
}

const ANTONYMS: [(&str, &str); 4] = [("reduced", "increased"), ("increased", "reduced"), ("less", "more"), ("more", "less")];

fn swap_word(text: &str, from: &str, to: &str) -> Option<String> {
    let mut changed = false;
    let out: Vec<String> = text
        .split('\n')
        .map(|line| {
            line.split(' ')
                .map(|w| {
                    if w == from {
                        changed = true;
                        to.to_string()
                    } else {
                        w.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    changed.then(|| out.join("\n"))
}

/// Matches one modifier (one or more lines joined with `\n`, numbers as written on the item)
/// to the stats document. Returns `None` when nothing fits.
pub fn match_stat(data: &GameData, text: &str, ctx: &MatchContext) -> Option<StatMatch> {
    find_stat(data, text, ctx).map(|f| f.stat)
}

fn find_stat(data: &GameData, text: &str, ctx: &MatchContext) -> Option<Found> {
    let line = if PREFILTER.load(std::sync::atomic::Ordering::Relaxed) && !data.may_match(text) { Vec::new() } else { readings(text) };
    // The modifier's own kind goes first, in whichever way it matches: another kind can have the
    // same text with a value where this one has a fixed number.
    [Among::Own, Among::Others].into_iter().find_map(|among| {
        let search = Search { data, ctx, among };
        search
            .exact(&line, false)
            .or_else(|| search.worded(&line))
            .or_else(|| search.loose(&line, false))
            .or_else(|| search.full_chance(text))
            .or_else(|| search.opposite(text))
    })
}

/// Matches consecutive lines of one modifier group, joining lines when the trade stat is multi-line.
/// Returns, per resulting stat, the range of consumed lines and the match.
pub(crate) fn match_lines(data: &GameData, lines: &[String], ctx: &MatchContext) -> Vec<(std::ops::Range<usize>, Option<Found>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut taken = None;
        for len in (2..=(lines.len() - i).min(4)).rev() {
            let joined = lines[i..i + len].join("\n");
            if let Some(m) = find_stat(data, &joined, ctx) {
                taken = Some((len, m));
                break;
            }
        }
        match taken {
            Some((len, m)) => {
                out.push((i..i + len, Some(m)));
                i += len;
            }
            None => {
                out.push((i..i + 1, find_stat(data, &lines[i], ctx)));
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_rules() {
        let number = |at, pair, negated| Worth::Number { at, pair, negated };
        for (rule, worth) in [
            ("#1", number(0, false, false)),
            ("-#1", number(0, false, true)),
            ("#2", number(1, false, false)),
            ("#1#2", number(0, true, false)),
            ("100", Worth::Fixed(100.0)),
            ("-1", Worth::Fixed(-1.0)),
            ("", Worth::Unknown),
        ] {
            assert_eq!(Worth::parse(rule), worth, "{rule}");
        }
    }

    /// Every row of the tables says what it has to, for a text with as many numbers as it asks for.
    #[test]
    fn the_tables_of_wordings_are_sound() {
        for (game, rows) in [(Game::Poe1, include_str!("stats/wording_poe1.tsv")), (Game::Poe2, include_str!("stats/wording_poe2.tsv"))] {
            let table = wordings(game);
            assert_eq!(table.values().map(Vec::len).sum::<usize>(), rows.lines().count());
            for (text, others) in table {
                assert_eq!(*text, template_key(text), "{text}");
                for w in others {
                    assert!(w.stat["stat_".len()..].parse::<u32>().is_ok(), "{text}: {}", w.stat);
                    if let Worth::Number { at, pair, .. } = w.worth {
                        assert!(at + usize::from(pair) < text.matches('#').count(), "{text}: {:?}", w.worth);
                    }
                }
            }
        }
    }
}
