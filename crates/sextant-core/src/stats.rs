//! Matching of modifier lines to trade stat ids.

use serde::{Deserialize, Serialize};

use crate::data::{GameData, fuzzy_key, template_key};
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
    /// Value to search for: the single roll, or the average of two (`Adds # to #`).
    /// Already negated when `inverted` is set.
    pub value: Option<f64>,
    /// Every placeholder value in order (negated when `inverted`).
    pub values: Vec<f64>,
    /// The item says `reduced`/`less` where the trade stat says `increased`/`more` (or vice versa).
    pub inverted: bool,
    /// Option id for option-type stats.
    pub option: Option<i64>,
    /// The chosen stat is a `(Local)` variant.
    pub local: bool,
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

fn build_key(segs: &[Seg], mask: u32) -> (String, Vec<f64>) {
    let mut out = String::new();
    let mut values = Vec::new();
    let mut n = 0;
    for seg in segs {
        match seg {
            Seg::Text(t) => out.push_str(t),
            Seg::Num { raw, value } => {
                if mask & (1 << n) != 0 {
                    out.push('#');
                    values.push(*value);
                } else {
                    out.push_str(raw);
                }
                n += 1;
            }
        }
    }
    (template_key(&out), values)
}

fn masks(count: usize) -> Vec<u32> {
    if count == 0 {
        return vec![0];
    }
    if count > 6 {
        return vec![(1u32 << count.min(31)) - 1, 0];
    }
    let mut all: Vec<u32> = (0..(1u32 << count)).collect();
    all.sort_by_key(|m| std::cmp::Reverse(m.count_ones()));
    all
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

fn choose(data: &GameData, candidates: &[u32], values: Vec<f64>, ctx: &MatchContext, inverted: bool) -> Option<StatMatch> {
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
    let best = candidates.iter().map(|&i| rank(&data.stats[i as usize].group)).min()?;
    let mut pool: Vec<&crate::data::StatEntry> =
        candidates.iter().map(|&i| &data.stats[i as usize]).filter(|s| rank(&s.group) == best).collect();
    // When several groups tie at the fallback rank keep only the first group seen.
    let first_group = pool[0].group.clone();
    pool.retain(|s| s.group == first_group);
    if pool.iter().any(|s| s.local) && pool.iter().any(|s| !s.local) {
        let local_stat = pool.iter().find(|s| s.local).map(|s| is_defence_local(&s.text)).unwrap_or(false);
        let want_local = if local_stat { ctx.armour } else { ctx.weapon };
        pool.retain(|s| s.local == want_local);
    }
    // Scoped variants: `(Charm)`, `(Shields)`, `(Legacy)`...
    let scope_score = |s: &crate::data::StatEntry| -> i32 {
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
    let first = pool[0];
    let mut ids: Vec<String> = Vec::new();
    for s in &pool {
        if s.option == first.option && !ids.contains(&s.id) {
            ids.push(s.id.clone());
        }
    }
    let values: Vec<f64> = values.into_iter().map(|v| if inverted { -v } else { v }).collect();
    let value = match values.len() {
        0 => None,
        2 => Some((values[0] + values[1]) / 2.0),
        _ => Some(values[0]),
    };
    Some(StatMatch { ids, text: first.text.clone(), group: first.group.clone(), value, values, inverted, option: first.option, local: first.local })
}

fn match_direct(data: &GameData, text: &str, ctx: &MatchContext, inverted: bool) -> Option<StatMatch> {
    let segs = tokenize(text);
    let count = segs.iter().filter(|s| matches!(s, Seg::Num { .. })).count();
    let masks = masks(count);
    for &mask in &masks {
        let (key, values) = build_key(&segs, mask);
        let found = data.stats_by_template(&key);
        if !found.is_empty() {
            return choose(data, found, values, ctx, inverted);
        }
    }
    for &mask in &masks {
        let (key, values) = build_key(&segs, mask);
        let found = data.stats_by_fuzzy(&fuzzy_key(&key));
        if !found.is_empty() {
            return choose(data, found, values, ctx, inverted);
        }
    }
    None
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
    if let Some(m) = match_direct(data, text, ctx, false) {
        return Some(m);
    }
    // Map modifiers at 100% drop the chance: `Monsters Blind on Hit` vs `Monsters have #% chance to Blind on Hit`.
    if let Some(rest) = text.strip_prefix("Monsters ")
        && !text.contains('\n')
        && let Some(m) = match_direct(data, &format!("Monsters have 100% chance to {rest}"), ctx, false)
        && m.values.len() == 1
    {
        return Some(m);
    }
    for (from, to) in ANTONYMS {
        if let Some(swapped) = swap_word(text, from, to)
            && let Some(m) = match_direct(data, &swapped, ctx, true)
            && !m.values.is_empty()
        {
            return Some(m);
        }
    }
    None
}

/// Matches consecutive lines of one modifier group, joining lines when the trade stat is multi-line.
/// Returns, per resulting stat, the range of consumed lines and the match.
pub(crate) fn match_lines(data: &GameData, lines: &[String], ctx: &MatchContext) -> Vec<(std::ops::Range<usize>, Option<StatMatch>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let mut taken = None;
        for len in (2..=(lines.len() - i).min(4)).rev() {
            let joined = lines[i..i + len].join("\n");
            if let Some(m) = match_stat(data, &joined, ctx) {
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
                out.push((i..i + 1, match_stat(data, &lines[i], ctx)));
                i += 1;
            }
        }
    }
    out
}
