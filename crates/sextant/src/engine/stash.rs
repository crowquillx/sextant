//! Sign-in and the stash tracker.
//!
//! The session cookie lives in the secret store (system keyring, or memory when there is none)
//! and in this process as a [`Secret`]. It is never written to a file, logged, or sent anywhere
//! but pathofexile.com; `sextant-net` enforces the last part.
//!
//! A reading of the stash is kept as a [`Snapshot`]: the library's [`StashSnapshot`] plus what
//! the Stash tab needs to say honestly what the number covers (which tabs and characters, what
//! could not be read and why, what has no price and why). Two readings are only charted together
//! or subtracted when they describe the same thing; when they do not, the reason is shown.

mod shelf;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sextant_core::Game;
use sextant_core::csv::csv_field;
use sextant_net::ninja::{Confidence, Unpriced};
use sextant_net::secrets::{POESESSID_KEY, Secret, SecretBackend, SecretStore};
use sextant_net::stash::{
    CHARACTER_TAB, SnapshotChange, StashClient, StashFetch, StashProgress, StashSnapshot, StashTab, TabLayout, ValuedItem, comparable_snapshots, normalize_account_name, value_items,
};
use sextant_net::{ClientConfig, NetError, PriceIndex};

use super::extra::{category_label, icon_url};
use super::listing::fmt_age;
use super::price::{Done, spawn};
use super::{Engine, Msg};
use crate::config::Config;
use crate::recover::unix_now as now;
use crate::ui::model::*;

pub use shelf::{History, LostItems};

const TELEGRAM_KEY: &str = "telegram-bot-token";
const DISCORD_KEY: &str = "discord-webhook";
/// Item rows sent to the panel at once; the filter reaches the rest.
const ITEM_ROWS: usize = 150;
/// Kinds of item offered as filters.
const KIND_CHIPS: usize = 12;
/// Items of a tab marked with what they are worth; more would be a wall of numbers.
const MARKS: usize = 60;
/// Unpriced items listed per reason.
const UNVALUED_ROWS: usize = 60;
const CHANGE_ROWS: usize = 80;
/// Readings kept per account and league.
const KEPT_PER_SERIES: usize = 400;
/// Of those, how many of the newest keep their full item lists (the rest keep totals).
const DETAILED_PER_SERIES: usize = 30;
/// The longest a refresh waits for the site's rate limit before giving up. The site allows
/// about 90 tabs per half hour, so this reads some 400 tabs in one refresh.
const MAX_WAIT: Duration = Duration::from_secs(2 * 3600);
/// A game counts as running while its log was written to this recently.
const LOG_ALIVE: Duration = Duration::from_secs(10 * 60);
/// Side of a special tab's coordinate space, in the units its layout uses. The website draws a
/// stash tab 569 pixels wide (twelve cells of 47.4); slot positions are in those pixels.
const LAYOUT_SIDE: f64 = 569.0;
const LAYOUT_CELL: f64 = LAYOUT_SIDE / 12.0;

/// What the secret store held at startup.
pub struct Opened {
    pub store: Arc<SecretStore>,
    pub session: Option<Secret>,
    pub telegram: Option<Secret>,
    pub discord: Option<Secret>,
}

pub struct SignedIn {
    pub account: String,
    pub session: Secret,
    /// Storing failed (the session then lasts until exit).
    pub store_error: Option<String>,
    /// Signed in, with something the player should know.
    pub note: Option<String>,
}

/// Why a stash read failed.
pub struct StashError {
    pub text: String,
    /// The site refused the session.
    pub expired: bool,
}

/// Everything one refresh brought back.
pub struct Reading {
    pub account: String,
    pub fetch: StashFetch,
    /// Characters whose items were added to `fetch.items`: name, `level 92 Deadeye`.
    pub characters: Vec<(String, String)>,
    /// What could not be read: name, reason.
    pub gaps: Vec<(String, String)>,
    /// Started by the timer rather than the player.
    pub auto: bool,
}

/// An item without a price, with where it is.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Unvalued {
    name: String,
    place: String,
    count: u32,
    reason: Unpriced,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct TabMeta {
    index: u32,
    name: String,
    /// `Quad`, `Currency`…; empty for readings from before tab types were kept.
    kind: String,
}

/// One reading of the stash. Values and the account name only: never the session.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub snap: StashSnapshot,
    #[serde(default)]
    unvalued: Vec<Unvalued>,
    #[serde(default)]
    missing_price_types: Vec<String>,
    /// What the reading does not cover and why.
    #[serde(default)]
    gaps: Vec<(String, String)>,
    #[serde(default)]
    tabs: Vec<TabMeta>,
    /// Characters covered: name, `level 92 Deadeye`.
    #[serde(default)]
    characters: Vec<(String, String)>,
    /// The item lists were dropped to keep the history small; totals remain.
    #[serde(default)]
    trimmed: bool,
    #[serde(default)]
    auto: bool,
    /// The number of the file that holds the item lists, when they are there and not in here
    /// (see `shelf.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    items_file: Option<u64>,
}

/// The history file's shape before readings recorded their account and coverage.
#[derive(Deserialize)]
struct LegacyTop {
    name: String,
    count: u32,
    chaos: f64,
    tab: String,
    icon: Option<String>,
}

#[derive(Deserialize)]
struct Legacy {
    taken_at: u64,
    league: String,
    chaos: f64,
    chaos_per_divine: Option<f64>,
    tabs: Vec<(String, f64)>,
    top: Vec<LegacyTop>,
    unvalued: u32,
    #[serde(default)]
    missing_tabs: u32,
}

impl From<Legacy> for Snapshot {
    fn from(old: Legacy) -> Snapshot {
        let mut tabs: Vec<TabMeta> = Vec::new();
        let top: Vec<ValuedItem> = old
            .top
            .into_iter()
            .map(|t| {
                let index = match tabs.iter().find(|m| m.name == t.tab) {
                    Some(m) => m.index,
                    None => {
                        tabs.push(TabMeta { index: tabs.len() as u32, name: t.tab.clone(), kind: String::new() });
                        tabs.len() as u32 - 1
                    }
                };
                ValuedItem { name: t.name, icon: t.icon, count: t.count, unit_chaos: if t.count > 0 { t.chaos / f64::from(t.count) } else { t.chaos }, total_chaos: t.chaos, tab_index: index, confidence: Confidence::Medium, ..ValuedItem::default() }
            })
            .collect();
        let partial = old.missing_tabs > 0;
        Snapshot {
            snap: StashSnapshot {
                taken_at: old.taken_at,
                league: old.league,
                total_chaos: old.chaos,
                total_divine: old.chaos_per_divine.filter(|r| *r > 0.0).map(|r| old.chaos / r),
                tabs: old.tabs,
                top,
                partial,
                missing_tabs: if partial { vec![format!("{} {} (names were not recorded)", old.missing_tabs, if old.missing_tabs == 1 { "tab" } else { "tabs" })] } else { Vec::new() },
                unvalued: old.unvalued as usize,
                chaos_per_divine: old.chaos_per_divine,
                ..StashSnapshot::default()
            },
            gaps: if partial { vec![(format!("{} {}", old.missing_tabs, if old.missing_tabs == 1 { "tab" } else { "tabs" }), "the site's rate limit ran out before reading finished".to_owned())] } else { Vec::new() },
            tabs,
            trimmed: true,
            ..Snapshot::default()
        }
    }
}

impl Snapshot {
    /// The reading's item entries: all of them, or the most valuable ones once trimmed.
    fn entries(&self) -> &[ValuedItem] {
        if self.snap.items.is_empty() { &self.snap.top } else { &self.snap.items }
    }

    /// Where an entry is: its tab's name, or the character wearing or carrying it.
    fn place(&self, i: &ValuedItem) -> String {
        match &i.character {
            Some(c) => format!("on {c}"),
            None => self.tabs.iter().find(|t| t.index == i.tab_index).map(|t| t.name.clone()).unwrap_or_else(|| {
                if i.tab_index == CHARACTER_TAB { "on a character".to_owned() } else { format!("Tab {}", u64::from(i.tab_index) + 1) }
            }),
        }
    }

    /// The reading's priced items as CSV, most valuable first, for a spreadsheet to sort, sum
    /// or make a list of things to sell from.
    pub fn to_csv(&self) -> String {
        // Two decimals, or three significant digits below 1, so a cheap stackable's price
        // does not export as 0 next to a total that is not.
        fn num(v: f64) -> String {
            let decimals = if v == 0.0 || v.abs() >= 1.0 { 2 } else { (2 - v.abs().log10().floor() as i64).clamp(2, 9) as usize };
            let s = format!("{v:.decimals$}");
            if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s }
        }
        let chaos_per_divine = self.snap.total_divine.filter(|d| *d > 0.0).map(|d| self.snap.total_chaos / d).filter(|r| r.is_finite() && *r > 0.0);
        let mut out = String::from("Name,Base type,Kind,Variant,Links,Count,Each (chaos),Total (chaos),Total (divine),Where,Price is a guess,Few listings\n");
        for i in self.entries() {
            let fields = [
                csv_field(&i.name),
                csv_field(&i.base_type),
                csv_field(&category_label(&i.category)),
                csv_field(i.variant.as_deref().unwrap_or("")),
                i.links.map(|l| l.to_string()).unwrap_or_default(),
                i.count.to_string(),
                num(i.unit_chaos),
                num(i.total_chaos),
                chaos_per_divine.map(|r| num(i.total_chaos / r)).unwrap_or_default(),
                csv_field(&self.place(i)),
                // A guess between variants, apart from a price that is only thinly traded.
                if i.ambiguous { "yes" } else { "" }.to_owned(),
                if !i.ambiguous && i.confidence == Confidence::Low { "yes" } else { "" }.to_owned(),
            ];
            out.push_str(&fields.join(","));
            out.push('\n');
        }
        out
    }

    /// The only thing missing is tabs the site never returns (map and unique collection tabs).
    fn only_unreadable(&self) -> bool {
        self.snap.partial && self.snap.missing_tabs.is_empty() && !self.snap.unreadable_tabs.is_empty()
    }

    /// The reading as the library compares readings. One whose only gap is tabs the site never
    /// returns is whole as far as it goes; those tabs become part of what it covers, so it is
    /// only ever compared with readings that lack the very same tabs.
    fn basis(&self, with_items: bool) -> StashSnapshot {
        let s = &self.snap;
        let mut covered = s.covered_tabs.clone();
        covered.extend(s.unreadable_tabs.iter().map(|t| format!("\u{1}unreadable: {t}")));
        StashSnapshot {
            taken_at: s.taken_at,
            league: s.league.clone(),
            total_chaos: s.total_chaos,
            total_divine: s.total_divine,
            tabs: Vec::new(),
            top: Vec::new(),
            items: if with_items { s.items.clone() } else { Vec::new() },
            account: s.account.clone(),
            partial: s.partial && !self.only_unreadable(),
            missing_tabs: s.missing_tabs.clone(),
            unreadable_tabs: s.unreadable_tabs.clone(),
            covered_tabs: covered,
            unvalued: s.unvalued,
            unvalued_by_reason: Vec::new(),
            prices_fetched_at: s.prices_fetched_at,
            chaos_per_divine: s.chaos_per_divine,
            socketed_chaos: s.socketed_chaos,
        }
    }

    /// The totals alone: the item lists are in file `items_file`, or dropped for good.
    fn without_items(&self, items_file: Option<u64>) -> Snapshot {
        let mut s = self.clone();
        s.snap.items = Vec::new();
        s.unvalued = Vec::new();
        s.trimmed = items_file.is_none();
        s.items_file = items_file;
        s
    }

    fn incomplete(&self) -> bool {
        self.snap.partial && !self.only_unreadable()
    }
}

fn list(names: &[&str]) -> String {
    let shown: Vec<&str> = names.iter().take(4).copied().collect();
    let more = names.len() - shown.len();
    format!("{}{}", shown.join(", "), if more > 0 { format!(" and {more} more") } else { String::new() })
}

/// Why `other` cannot be charted with or subtracted from `newest`; `None` when it can.
/// Agrees with [`StashSnapshot::is_comparable_with`] on [`Snapshot::basis`].
pub fn not_comparable(newest: &Snapshot, other: &Snapshot) -> Option<String> {
    let (a, b) = (&newest.snap, &other.snap);
    if a.league != b.league {
        return Some(format!("it is from another league ({})", b.league));
    }
    if a.account != b.account {
        return Some(match (&a.account, &b.account) {
            (_, None) => "it was taken before readings recorded which account and tabs they cover".to_owned(),
            (None, _) => "the newest reading does not say which account it is of".to_owned(),
            _ => "it is of another account".to_owned(),
        });
    }
    if newest.incomplete() {
        let missing: Vec<&str> = a.missing_tabs.iter().map(String::as_str).collect();
        return Some(format!("the newest reading is incomplete (not read: {})", list(&missing)));
    }
    if other.incomplete() {
        let missing: Vec<&str> = b.missing_tabs.iter().map(String::as_str).collect();
        return Some(format!("it is incomplete (not read: {})", list(&missing)));
    }
    if a.covered_tabs != b.covered_tabs || a.unreadable_tabs != b.unreadable_tabs {
        let only_new: Vec<&str> = a.covered_tabs.iter().filter(|t| !b.covered_tabs.contains(t)).map(String::as_str).collect();
        let only_old: Vec<&str> = b.covered_tabs.iter().filter(|t| !a.covered_tabs.contains(t)).map(String::as_str).collect();
        let mut parts = Vec::new();
        if !only_new.is_empty() {
            parts.push(format!("only in the newest: {}", list(&only_new)));
        }
        if !only_old.is_empty() {
            parts.push(format!("only in it: {}", list(&only_old)));
        }
        if a.unreadable_tabs != b.unreadable_tabs {
            parts.push("the tabs the site does not return differ".to_owned());
        }
        if parts.is_empty() {
            parts.push("the tabs are in another order".to_owned());
        }
        return Some(format!("it covers different tabs ({})", parts.join("; ")));
    }
    if a.socketed_gems_differ(b) {
        let gems = a.socketed_chaos.or(b.socketed_chaos).unwrap_or(0.0);
        let when = if a.socketed_chaos.is_none() { "the newest reading was" } else { "it was" };
        return Some(format!("{when} taken before gems socketed in gear were valued (they come to {})", worth_text(gems, a.chaos_per_divine)));
    }
    None
}

fn book_path() -> PathBuf {
    Config::state_dir().join("stash-tabs.json")
}

fn worth(chaos: f64, per_divine: Option<f64>) -> Money {
    match per_divine.filter(|r| *r > 0.0) {
        Some(rate) if chaos >= rate => Money { amount: chaos / rate, currency: "divine".into() },
        _ => Money { amount: chaos, currency: "chaos".into() },
    }
}

fn worth_text(chaos: f64, per_divine: Option<f64>) -> String {
    let m = worth(chaos, per_divine);
    format!("{} {}", fmt_amount(m.amount), if m.currency == "divine" { "div" } else { "c" })
}

/// As short as it can be said, for a label over one stash cell: `3.2d`, `45`.
fn short_worth(chaos: f64, per_divine: Option<f64>) -> String {
    let m = worth(chaos, per_divine);
    let amount = if m.amount >= 10.0 { format!("{:.0}", m.amount) } else { format!("{:.1}", m.amount).trim_end_matches(".0").to_owned() };
    if m.currency == "divine" { format!("{amount}d") } else { amount }
}

fn character_line(c: &sextant_net::stash::Character) -> String {
    if c.class.is_empty() { format!("level {}", c.level) } else { format!("level {} {}", c.level, c.class) }
}

const CHARACTER_PREFIX: &str = "Character: ";
/// The gap recorded when the list of characters itself could not be read.
const CHARACTERS_GAP: &str = "Characters";

/// Turns what a refresh brought back into a reading.
pub fn snapshot(league: &str, reading: &Reading, prices: &PriceIndex) -> Snapshot {
    let fetch = &reading.fetch;
    let mut snap = StashSnapshot::from_fetch(&reading.account, league, fetch, prices);
    // Characters are part of what the reading covers: one with them and one without are
    // different measurements.
    snap.covered_tabs.extend(reading.characters.iter().map(|(name, _)| format!("{CHARACTER_PREFIX}{name}")));
    let tab_gaps: Vec<&str> = fetch.missing_tabs().iter().map(|t| t.name.as_str()).chain(fetch.unreadable_tabs().iter().map(|t| t.name.as_str())).collect();
    for (name, _) in reading.gaps.iter().filter(|(name, _)| !tab_gaps.contains(&name.as_str()) && (name == CHARACTERS_GAP || name.starts_with(CHARACTER_PREFIX))) {
        // A character (or the character list) that could not be read. A tab named in the
        // settings that the league does not have is not a hole: everything there is was read.
        snap.partial = true;
        if !snap.missing_tabs.contains(name) {
            snap.missing_tabs.push(name.clone());
        }
    }
    let place = |index: u32, character: Option<&str>| match character {
        Some(c) => format!("on {c}"),
        None if index == CHARACTER_TAB => "on a character".to_owned(),
        None => fetch.tabs.iter().find(|t| t.index == index).map(|t| t.name.clone()).unwrap_or_else(|| format!("Tab {}", u64::from(index) + 1)),
    };
    // The valuation is the snapshot's own; it is run again only for the list of what has no
    // price, which the snapshot keeps as counts.
    let valuation = value_items(&fetch.items, prices);
    let unvalued = valuation
        .unvalued_items
        .iter()
        .map(|u| Unvalued { name: u.name.clone(), place: place(u.tab_index, u.character.as_deref()), count: u.count, reason: u.reason })
        .collect();
    Snapshot {
        snap,
        unvalued,
        missing_price_types: valuation.missing_price_types.clone(),
        gaps: reading.gaps.clone(),
        tabs: fetch.tabs.iter().filter(|t| fetch.fetched.contains(&t.index)).map(|t| TabMeta { index: t.index, name: t.name.clone(), kind: t.kind_label() }).collect(),
        characters: reading.characters.clone(),
        trimmed: false,
        auto: reading.auto,
        items_file: None,
    }
}

/// Keeps a history (oldest first) within bounds: each account and league keeps its newest
/// [`KEPT_PER_SERIES`] readings, the newest [`DETAILED_PER_SERIES`] of them in full.
/// Newest is what was added last, whatever the clock said.
fn cap(history: &mut Vec<Arc<Snapshot>>) {
    let mut seen: std::collections::HashMap<(Option<String>, String), usize> = std::collections::HashMap::new();
    let mut keep = vec![true; history.len()];
    for (s, keep) in history.iter_mut().zip(&mut keep).rev() {
        let n = seen.entry((s.snap.account.clone(), s.snap.league.clone())).or_default();
        *n += 1;
        *keep = *n <= KEPT_PER_SERIES;
        if *n > DETAILED_PER_SERIES && !s.trimmed {
            *s = Arc::new(s.without_items(None));
        }
    }
    let mut keep = keep.into_iter();
    history.retain(|_| keep.next().unwrap_or(true));
}

fn item_note(i: &ValuedItem) -> String {
    let mut parts = Vec::new();
    if let Some(v) = i.variant.as_deref().filter(|v| !v.is_empty()) {
        parts.push(v.to_owned());
    }
    if let Some(l) = i.links {
        parts.push(format!("{l}-link"));
    }
    if i.ambiguous {
        parts.push("price is a guess between variants".to_owned());
    } else if i.confidence == Confidence::Low {
        parts.push("few listings".to_owned());
    }
    parts.join(" · ")
}

/// What the Stash tab is asked to show.
#[derive(Clone, Debug, Default)]
pub struct ViewQuery {
    pub filter: StashFilter,
    /// The reading to compare the newest with, by its time; `None` is the previous comparable one.
    pub compare: Option<u64>,
}

/// What the list's minimum comes to in chaos.
fn minimum_chaos(index: usize, per_divine: Option<f64>) -> f64 {
    match index {
        0 => 0.0,
        1 => 1.0,
        2 => 10.0,
        _ => per_divine.unwrap_or(f64::INFINITY),
    }
}

/// `+12 div`, `−40 c`: a change with its sign.
fn signed_worth(chaos: f64, rate: Option<f64>) -> String {
    format!("{}{}", if chaos > 0.0 { "+" } else { "−" }, worth_text(chaos.abs(), rate))
}

/// The list of changes between two readings, or that they cannot be compared.
type Changes = Option<Arc<Vec<SnapshotChange>>>;

/// What changed between two readings that both have their item lists; `None` when they cannot
/// be compared.
fn changes_between(last: &Snapshot, base: &Snapshot) -> Option<Vec<SnapshotChange>> {
    last.basis(true).changes_since(&base.basis(true))
}

/// The Stash tab's view of readings that all have what they need in memory.
fn stash_view(snaps: &[&Snapshot], query: &ViewQuery, now: u64) -> StashView {
    stash_view_with(snaps, query, now, &|last, base| Some(changes_between(last, base).map(Arc::new)))
}

/// The Stash tab's view of one account's readings in one league (oldest first), of which only
/// the newest needs its item lists. `changes` says what changed between that one and an earlier
/// one (as [`changes_between`]), or `None` while that is being worked out.
fn stash_view_with(snaps: &[&Snapshot], query: &ViewQuery, now: u64, changes: &dyn Fn(&Snapshot, &Snapshot) -> Option<Changes>) -> StashView {
    let mut v = StashView { supported: true, signed_in: true, filter: query.filter.clone(), ..StashView::default() };
    let Some(last) = snaps.last().copied() else { return v };
    let s = &last.snap;
    let rate = s.chaos_per_divine;
    let total = worth(s.total_chaos, rate);
    if total.currency == "divine" {
        v.total_alt = format!("≈ {} chaos", fmt_amount(s.total_chaos));
    }
    v.total = Some(total);
    v.partial = s.partial;
    v.gaps = last.gaps.clone();
    if v.gaps.is_empty() && s.partial {
        v.gaps = s.missing_tabs.iter().map(|t| (t.clone(), "not read".to_owned())).chain(s.unreadable_tabs.iter().map(|t| (t.clone(), "the site does not return this tab's items".to_owned()))).collect();
    }
    v.updated = format!("{} ago", fmt_age(now.saturating_sub(s.taken_at) as i64));
    v.unvalued = s.unvalued as u32;
    v.missing_price_types = last.missing_price_types.clone();
    if let Some(at) = s.prices_fetched_at {
        v.prices_note = format!("Priced with poe.ninja data {} old at the time", fmt_age(s.taken_at.saturating_sub(at) as i64));
    }

    // Chart and comparison: only readings that measure the same thing.
    let bases: Vec<StashSnapshot> = snaps.iter().map(|x| x.basis(false)).collect();
    let reference = last.basis(false);
    let charted = comparable_snapshots(&bases, &reference);
    v.history = charted.iter().map(|x| x.total_chaos as f32).collect();
    let left_out: Vec<String> = snaps.iter().filter(|x| !std::ptr::eq(**x, last)).filter_map(|x| not_comparable(last, x)).collect();
    if !left_out.is_empty() {
        let mut reasons: Vec<(String, usize)> = Vec::new();
        for r in &left_out {
            match reasons.iter_mut().find(|(text, _)| text == r) {
                Some(found) => found.1 += 1,
                None => reasons.push((r.clone(), 1)),
            }
        }
        reasons.sort_by_key(|r| std::cmp::Reverse(r.1));
        let why: Vec<String> = reasons.iter().take(3).map(|(text, n)| format!("{n}× {text}")).collect();
        v.history_note = format!("{} earlier reading{} not on the chart: {}.", left_out.len(), if left_out.len() == 1 { " is" } else { "s are" }, why.join("; "));
    }

    // Newest first, the ones that can be compared and the ones that cannot (with why).
    let earlier: Vec<&Snapshot> = snaps.iter().rev().skip(1).copied().collect();
    let chosen = query.compare.and_then(|at| earlier.iter().copied().find(|x| x.snap.taken_at == at)).or_else(|| earlier.iter().copied().find(|x| not_comparable(last, x).is_none()));
    v.compare = earlier
        .iter()
        .take(12)
        .map(|x| StashCompare {
            at: x.snap.taken_at,
            label: format!("{} ago · {}", fmt_age(now.saturating_sub(x.snap.taken_at) as i64), worth_text(x.snap.total_chaos, x.snap.chaos_per_divine.or(rate))),
            selected: chosen.is_some_and(|c| std::ptr::eq(c, *x)),
            reason: not_comparable(last, x).unwrap_or_default(),
        })
        .collect();
    match chosen {
        None if earlier.is_empty() => v.changes_note = "This is the first snapshot; the next one will show what changed.".to_owned(),
        None => v.changes_note = "No earlier reading can be compared with this one (see below for why).".to_owned(),
        Some(base) => {
            let ago = fmt_age(s.taken_at.saturating_sub(base.snap.taken_at) as i64);
            match not_comparable(last, base) {
                Some(reason) => v.changes_note = format!("Not compared with the reading from {ago} earlier: {reason}."),
                None => {
                    let d = s.total_chaos - base.snap.total_chaos;
                    if d.abs() >= 0.5 {
                        v.delta = format!("{} in {ago}", signed_worth(d, rate));
                        // An hourly rate says something about an evening's play, and nothing
                        // about a minute or a week.
                        let secs = s.taken_at.saturating_sub(base.snap.taken_at);
                        if (15 * 60..12 * 3600).contains(&secs) {
                            v.delta.push_str(&format!(" ({} an hour)", signed_worth(d * 3600.0 / secs as f64, rate)));
                        }
                    }
                    v.changes_title = format!("Since {ago} earlier");
                    if last.trimmed || base.trimmed {
                        v.changes_note = format!("Only the totals of the reading from {ago} earlier were kept (the {DETAILED_PER_SERIES} newest readings keep their item lists), so the items that changed cannot be listed.");
                    } else {
                        match changes(last, base) {
                            None => v.changes_note = "Comparing the item lists…".to_owned(),
                            Some(None) => v.changes_note = "These two snapshots cannot be compared.".to_owned(),
                            Some(Some(changes)) if changes.is_empty() => v.changes_note = "Nothing changed.".to_owned(),
                            Some(Some(changes)) => {
                                let more = changes.len().saturating_sub(CHANGE_ROWS);
                                v.changes = changes
                                    .iter()
                                    .take(CHANGE_ROWS)
                                    .map(|c| StashChange {
                                        name: match c.variant.as_deref().filter(|x| !x.is_empty()) {
                                            Some(variant) => format!("{} ({variant})", c.name),
                                            None => c.name.clone(),
                                        },
                                        count: match c.count_change {
                                            0 => String::new(),
                                            n if n > 0 => format!("+{n}"),
                                            n => format!("−{}", -n),
                                        },
                                        value: format!("{}{}", if c.chaos_change >= 0.0 { "+" } else { "−" }, worth_text(c.chaos_change.abs(), rate)),
                                        up: c.chaos_change >= 0.0,
                                    })
                                    .collect();
                                if more > 0 {
                                    v.changes_note = if more == 1 {
                                        "1 smaller change is not listed.".to_owned()
                                    } else {
                                        format!("{more} smaller changes are not listed.")
                                    };
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Tabs in stash order, then characters.
    // The characters' subtotal comes last, named "Characters"; a tab the player named so stays.
    let named = |tabs: &mut dyn Iterator<Item = &str>| tabs.filter(|n| *n == "Characters").count();
    let characters_row = !last.characters.is_empty()
        && s.tabs.last().is_some_and(|t| t.0 == "Characters")
        && named(&mut s.tabs.iter().map(|t| t.0.as_str())) > named(&mut last.tabs.iter().map(|t| t.name.as_str()));
    let mut at = 0;
    for (name, chaos) in &s.tabs[..s.tabs.len() - usize::from(characters_row)] {
        // Same order as the reading's tab list; names can repeat, so walk rather than search.
        let (kind, index) = match last.tabs[at..].iter().position(|t| t.name == *name) {
            Some(p) => {
                at += p + 1;
                (last.tabs[at - 1].kind.clone(), Some(last.tabs[at - 1].index))
            }
            None => (String::new(), None),
        };
        v.tab_rows.push(StashTabRow { name: name.clone(), kind, value: worth_text(*chaos, rate), index, shown: false });
    }
    for (name, line) in &last.characters {
        let chaos: f64 = last.entries().iter().filter(|i| i.character.as_deref() == Some(name.as_str())).map(|i| i.total_chaos).sum();
        v.tab_rows.push(StashTabRow { name: name.clone(), kind: format!("Character · {line}"), value: worth_text(chaos, rate), ..StashTabRow::default() });
    }
    let mut by_value: Vec<(String, f64)> = s.tabs.iter().filter(|(_, c)| *c >= 0.5).cloned().collect();
    by_value.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.tabs = by_value.iter().take(24).map(|(name, c)| (name.clone(), worth_text(*c, rate))).collect();
    let tab_count = if last.tabs.is_empty() { s.tabs.len() } else { last.tabs.len() };
    let tabs_label = if tab_count == 1 { "1 tab".to_owned() } else { format!("{tab_count} tabs") };
    v.coverage = match last.characters.len() {
        0 => tabs_label,
        1 => format!("{tabs_label} · 1 character"),
        n => format!("{tabs_label} · {n} characters"),
    };

    // Items, narrowed by the filter.
    let needle = query.filter.text.trim().to_lowercase();
    let floor = minimum_chaos(query.filter.minimum, rate);
    let place = |i: &ValuedItem| last.place(i);
    let entries = last.entries();
    let mut kinds: Vec<(&str, f64)> = Vec::new();
    for i in entries.iter().filter(|i| !i.category.is_empty()) {
        match kinds.iter_mut().find(|(k, _)| *k == i.category) {
            Some(found) => found.1 += i.total_chaos,
            None => kinds.push((&i.category, i.total_chaos)),
        }
    }
    kinds.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.kinds = kinds.iter().filter(|(k, chaos)| *chaos >= 0.5 || *k == query.filter.kind).take(KIND_CHIPS).map(|(k, chaos)| StashKind { id: (*k).to_owned(), label: category_label(k), value: worth_text(*chaos, rate) }).collect();
    let matching: Vec<&ValuedItem> = entries
        .iter()
        .filter(|i| (query.filter.kind.is_empty() || i.category == query.filter.kind) && i.total_chaos >= floor)
        .filter(|i| needle.is_empty() || needle.split_whitespace().all(|w| i.name.to_lowercase().contains(w) || i.base_type.to_lowercase().contains(w) || i.category.to_lowercase().contains(w) || place(i).to_lowercase().contains(w)))
        .collect();
    v.items_total = matching.len();
    v.items_value = worth_text(matching.iter().map(|i| i.total_chaos).sum(), rate);
    v.items_more = matching.len().saturating_sub(ITEM_ROWS);
    v.ambiguous = entries.iter().filter(|i| i.ambiguous).count();
    v.items = matching
        .iter()
        .take(ITEM_ROWS)
        .map(|i| StashRow { name: i.name.clone(), count: i.count, total: worth(i.total_chaos, rate), tab: place(i), icon: i.icon.as_deref().and_then(icon_url).unwrap_or_default(), note: item_note(i), uncertain: i.ambiguous || i.confidence == Confidence::Low })
        .collect();

    // What has no price, and why.
    let mut groups: Vec<UnvaluedGroup> = Vec::new();
    for u in &last.unvalued {
        let reason = u.reason.label();
        let g = match groups.iter_mut().position(|g| g.reason == reason) {
            Some(i) => &mut groups[i],
            None => {
                groups.push(UnvaluedGroup { reason: reason.to_owned(), ..UnvaluedGroup::default() });
                groups.last_mut().expect("just pushed")
            }
        };
        g.count += 1;
        if g.items.len() < UNVALUED_ROWS {
            g.items.push((u.name.clone(), u.place.clone(), u.count));
        } else {
            g.more += 1;
        }
    }
    if groups.is_empty() {
        // A trimmed or older reading keeps the counts only.
        groups = s.unvalued_by_reason.iter().map(|(reason, n)| UnvaluedGroup { reason: reason.label().to_owned(), count: *n, items: Vec::new(), more: *n }).collect();
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.count));
    v.unvalued_groups = groups;
    v
}

pub(super) fn net_text(e: &NetError) -> String {
    match e {
        NetError::SessionExpired => "pathofexile.com refused the session. Check the account name (including #1234) and that the POESESSID is current.".into(),
        e => scrub(&e.to_string()),
    }
}

/// Removes anything shaped like a session id from text bound for the screen or the status
/// list. The network layer never puts one in an error; this is the second lock on that door.
pub fn scrub(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let mut j = i;
        while j < chars.len() && chars[j].is_ascii_hexdigit() {
            j += 1;
        }
        if j - i >= 32 {
            out.push_str("[hidden]");
        } else {
            out.extend(&chars[i..j]);
        }
        if j < chars.len() {
            out.push(chars[j]);
        }
        i = j + 1;
    }
    out
}

/// Checks a session before it is kept and settles the account name: the one typed, confirmed
/// against the account page, or, when none was typed, the one the page shows. The second part
/// of the answer is a note for the user when the account could not be confirmed.
fn check_sign_in(client: &StashClient, account: &str, league: &str) -> Result<(String, Option<String>), String> {
    let typed = normalize_account_name(account);
    // The account page says whether the session is good without naming a league
    // or a game, so an account that only plays Path of Exile 2 can sign in.
    match client.validate_session() {
        Err(NetError::SessionExpired) => Err("pathofexile.com refused that POESESSID. Copy it again from a browser that is logged in.".to_owned()),
        // No name typed: the account page names it, or the user has to.
        Ok(Some(name)) if typed.is_empty() => Ok((normalize_account_name(&name), None)),
        Ok(None) if typed.is_empty() => Err("The session works, but pathofexile.com did not show the account name. Enter it (Name#1234) and sign in again.".to_owned()),
        Err(e) if typed.is_empty() => Err(format!("Could not check the session ({}). Try again, or enter the account name (Name#1234) as well.", net_text(&e))),
        Ok(Some(name)) if !same_account(&name, &typed) => Err(format!("That session belongs to the account {name}, not {typed}. Enter {name} as the account name.")),
        Ok(Some(name)) => Ok((normalize_account_name(&name), None)),
        // The page loaded without a recognisable name, or could not be loaded:
        // reading one stash tab proves both the session and the account name.
        Ok(None) | Err(_) => match client.tab_page(&typed, league, 0, true) {
            Ok(_) => Ok((typed, None)),
            Err(NetError::SessionExpired) => Err(net_text(&NetError::SessionExpired)),
            Err(e) => Ok((typed, Some(format!("Signed in, but the account could not be confirmed ({}). If the stash or sales stay empty, check the account name, including #1234.", net_text(&e))))),
        },
    }
}

/// Asks, and asks again after each wait the site's rate limit wants, as long as a refresh may
/// wait: `waited` is what it has waited so far.
fn wait_out<T>(waited: &mut Duration, say: &dyn Fn(String), sleep: &dyn Fn(Duration), ask: impl Fn() -> Result<T, NetError>) -> Result<T, NetError> {
    loop {
        let answer = ask();
        let Some(wait) = answer.as_ref().err().and_then(NetError::retry_after).map(|w| w + Duration::from_secs(1)).filter(|w| *waited + *w <= MAX_WAIT) else { return answer };
        *waited += wait;
        say(format!("Rate limited by pathofexile.com: waiting {}", super::listing::fmt_span(wait.as_secs().max(1) as i64)));
        sleep(wait);
    }
}

fn same_account(a: &str, b: &str) -> bool {
    normalize_account_name(a).eq_ignore_ascii_case(&normalize_account_name(b))
}

/// Reads the stash as the settings ask: the session is checked first, then the chosen tabs (or
/// all of them) are read, waiting out the site's rate limit when it asks, then the league's
/// characters. Whatever could not be read is listed with its reason instead of being left out
/// quietly.
pub fn read_stash(client: &StashClient, account: &str, league: &str, only_tabs: &[String], characters: bool, say: &dyn Fn(String), sleep: &dyn Fn(Duration)) -> Result<Reading, StashError> {
    let fail = |e: &NetError| StashError { expired: matches!(e, NetError::SessionExpired), text: net_text(e) };
    say("Checking the session…".to_owned());
    match client.validate_session() {
        Err(NetError::SessionExpired) => return Err(StashError { expired: true, text: net_text(&NetError::SessionExpired) }),
        Ok(Some(name)) if !same_account(&name, account) => {
            return Err(StashError { expired: false, text: format!("The session belongs to the account {name}, but Settings → General has {account}. Update the account name under Settings → General.") });
        }
        // The account page could not be read (offline, changed): the stash request decides.
        Ok(_) | Err(_) => {}
    }
    // The library counts against every tab of the league; when only some are read, count
    // against those.
    let chosen = std::cell::Cell::new(None::<usize>);
    let mut progress = |p: &StashProgress| {
        say(format!("Reading tab {} of {} · {}", p.done, chosen.get().unwrap_or(p.total), p.tab.name));
        true
    };
    let mut fetch = if only_tabs.is_empty() {
        client.fetch_all(account, league, &mut progress).map_err(|e| fail(&e))?
    } else {
        let listing = client.tab_page(account, league, 0, true).map_err(|e| fail(&e))?;
        let wanted: Vec<u32> = listing.tabs.iter().filter(|t| only_tabs.iter().any(|n| n.trim().eq_ignore_ascii_case(t.name.trim()))).map(|t| t.index).collect();
        if wanted.is_empty() {
            let have: Vec<&str> = listing.tabs.iter().map(|t| t.name.as_str()).collect();
            return Err(StashError { expired: false, text: format!("None of the tabs named under Settings → Widgets → Stash ({}) exist in {league}. The league's tabs are: {}.", only_tabs.join(", "), have.join(", ")) });
        }
        chosen.set(Some(wanted.len()));
        client.fetch_tabs_listed(account, league, listing, &wanted, &mut progress).map_err(|e| fail(&e))?
    };
    let mut waited = Duration::ZERO;
    while let Some(stop) = &fetch.stopped {
        if matches!(stop.error, Some(NetError::SessionExpired)) {
            return Err(StashError { expired: true, text: net_text(&NetError::SessionExpired) });
        }
        let Some(wait) = stop.retry_after.map(|w| w + Duration::from_secs(1)) else { break };
        if waited + wait > MAX_WAIT {
            break;
        }
        waited += wait;
        let left = stop.remaining.len();
        say(format!("Rate limited by pathofexile.com: waiting {}, {left} {} to go", super::listing::fmt_span(wait.as_secs().max(1) as i64), if left == 1 { "tab" } else { "tabs" }));
        sleep(wait);
        client.fetch_more(account, league, &mut fetch, &mut progress);
    }
    let mut gaps: Vec<(String, String)> = Vec::new();
    let why_stopped = match fetch.stopped.as_ref().map(|s| &s.error) {
        Some(Some(NetError::RateLimited { .. })) => "the site's rate limit allows no more in one refresh; choose the tabs worth reading under Settings → Widgets → Stash".to_owned(),
        Some(Some(e)) => net_text(e),
        _ => "the reading was stopped".to_owned(),
    };
    for t in fetch.missing_tabs() {
        gaps.push((t.name.clone(), why_stopped.clone()));
    }
    for t in fetch.unreadable_tabs() {
        gaps.push((t.name.clone(), format!("the site does not return items from a {} tab; its value is unknown, not zero", t.kind_label())));
    }
    // Named tabs that the league does not have are a gap too: the player asked for them.
    for name in only_tabs.iter().filter(|n| !fetch.tabs.iter().any(|t| t.name.trim().eq_ignore_ascii_case(n.trim()))) {
        gaps.push((name.clone(), format!("no tab of this name exists in {league}")));
    }
    let mut read_characters = Vec::new();
    if characters {
        say("Reading characters…".to_owned());
        match wait_out(&mut waited, say, sleep, || client.characters()) {
            Err(NetError::SessionExpired) => return Err(StashError { expired: true, text: net_text(&NetError::SessionExpired) }),
            Err(e) => gaps.push((CHARACTERS_GAP.to_owned(), format!("the character list could not be read: {}", net_text(&e)))),
            Ok(all) => {
                let here: Vec<_> = all.into_iter().filter(|c| c.league == league).collect();
                for (n, c) in here.iter().enumerate() {
                    say(format!("Reading character {} of {} · {}", n + 1, here.len(), c.name));
                    match wait_out(&mut waited, say, sleep, || client.character_items(account, &c.name)) {
                        Ok(inventory) => {
                            fetch.items.extend(inventory.items);
                            read_characters.push((c.name.clone(), character_line(inventory.character.as_ref().filter(|x| x.level > 0).unwrap_or(c))));
                        }
                        Err(e) => gaps.push((format!("{CHARACTER_PREFIX}{}", c.name), net_text(&e))),
                    }
                }
            }
        }
    }
    Ok(Reading { account: normalize_account_name(account), fetch, characters: read_characters, gaps, auto: false })
}

// ---- stash tab geometry, for the highlight ---------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
struct BookTab {
    tab: StashTab,
    #[serde(default)]
    layout: Option<TabLayout>,
    /// Position and size of every item: x, y, w, h (zero-based cells).
    #[serde(default)]
    cells: Vec<[u32; 4]>,
    /// What each of those is worth in chaos, stack and all; zero where there is no price.
    /// Missing from files written before it was kept.
    #[serde(default)]
    worth: Vec<f32>,
    /// When this tab's items were read (Unix seconds): a tab the last reading did not download
    /// keeps an earlier one's. Zero in files written before it was kept.
    #[serde(default)]
    read_at: u64,
}

/// What the last reading learned about the tabs themselves: their types, the slot layouts of
/// the special ones, and how large each item is. Kept so a trade request can be framed properly.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TabBook {
    league: String,
    /// Whose stash it is (normalised account name); empty in files written before it was kept.
    #[serde(default)]
    account: String,
    tabs: Vec<BookTab>,
    /// What a Divine Orb was worth then, and when (Unix seconds) the items were read.
    #[serde(default)]
    chaos_per_divine: Option<f64>,
    #[serde(default)]
    taken_at: u64,
}

/// What a tab's items are worth, placed on its grid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabMarks {
    pub tab: String,
    pub cells: u32,
    /// When the tab's items were read (Unix seconds).
    pub read_at: u64,
    /// Where each is (as in [`TabCell`]) and its worth in chaos, most valuable first.
    pub marks: Vec<(TabCell, f64)>,
    /// How many were worth enough, and all of them together, marked or not.
    pub count: usize,
    pub total: f64,
}

/// Where a trade request's item sits in its tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabCell {
    /// Cells per side of the tab's grid: 12, or 24 for a quad tab.
    pub cells: u32,
    /// Column, row (1-based), width, height in cells.
    pub cell: Option<[u32; 4]>,
    /// A special tab's slot as fractions of the grid's side: x, y, width, height.
    pub slot: Option<[f32; 4]>,
    /// The tab's type, and what could not be worked out.
    pub note: String,
}

impl TabBook {
    pub fn from_fetch(league: &str, account: &str, fetch: &StashFetch, prices: &PriceIndex, taken_at: u64) -> TabBook {
        let price = |i: &sextant_net::StashItem| {
            let unit = prices.price_item(&i.priced()).ok().and_then(|m| m.entry.value.chaos).filter(|c| c.is_finite() && *c > 0.0).unwrap_or(0.0);
            (unit * f64::from(i.stack_size.unwrap_or(1).max(1))) as f32
        };
        TabBook {
            league: league.to_owned(),
            account: normalize_account_name(account),
            chaos_per_divine: prices.rates.chaos_per_divine(),
            taken_at,
            tabs: fetch
                .tabs
                .iter()
                .map(|t| {
                    let items: Vec<_> = fetch.items.iter().filter(|i| i.tab_index == t.index && i.character.is_none()).collect();
                    BookTab {
                        tab: t.clone(),
                        layout: fetch.layout(t.index).cloned(),
                        cells: items.iter().map(|i| [i.x, i.y, i.w.max(1), i.h.max(1)]).collect(),
                        worth: items.iter().map(|i| price(i)).collect(),
                        read_at: taken_at,
                    }
                })
                .collect(),
        }
    }

    /// What the tab numbered `index` holds that is worth at least `floor` chaos. `None` when
    /// the tab is not known in this league.
    pub fn marks(&self, league: &str, index: u32, floor: f64) -> Option<TabMarks> {
        if !self.league.eq_ignore_ascii_case(league) {
            return None;
        }
        let t = self.tabs.iter().find(|t| t.tab.index == index)?;
        let mut marks: Vec<(TabCell, f64)> = t
            .cells
            .iter()
            .zip(&t.worth)
            .filter(|(_, worth)| **worth > 0.0 && f64::from(**worth) >= floor)
            .map(|(c, worth)| (Self::place(t, Some((c[0] + 1, c[1] + 1))), f64::from(*worth)))
            .collect();
        marks.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (count, total) = (marks.len(), marks.iter().map(|m| m.1).sum());
        // A slot whose place is not known cannot be pointed at.
        marks.retain(|(place, _)| place.cell.is_some() || place.slot.is_some());
        marks.truncate(MARKS);
        let read_at = if t.read_at > 0 { t.read_at } else { self.taken_at };
        Some(TabMarks { tab: t.tab.name.clone(), cells: t.tab.grid_size().unwrap_or(12), read_at, marks, count, total })
    }

    /// Whether the book describes this account's stash. One written before accounts were kept
    /// is taken to.
    pub fn belongs_to(&self, account: &str) -> bool {
        self.account.is_empty() || account.is_empty() || self.account.eq_ignore_ascii_case(&normalize_account_name(account))
    }

    /// Keeps what an earlier reading knew about tabs this one did not download.
    fn merge_older(&mut self, older: &TabBook, fetched: &[u32]) {
        if older.league != self.league || !older.belongs_to(&self.account) {
            return;
        }
        for t in &mut self.tabs {
            if !fetched.contains(&t.tab.index)
                && let Some(old) = older.tabs.iter().find(|o| o.tab.id == t.tab.id && o.tab.name == t.tab.name)
            {
                t.layout = old.layout.clone();
                t.cells = old.cells.clone();
                t.worth = old.worth.clone();
                t.read_at = if old.read_at > 0 { old.read_at } else { older.taken_at };
            }
        }
    }

    /// Geometry of the item a whisper places at `left`, `top` (1-based) of the tab called `name`.
    /// `None` when the tab is not known (never read, or renamed since).
    pub fn locate(&self, league: &str, name: &str, position: Option<(u32, u32)>) -> Option<TabCell> {
        if !self.league.eq_ignore_ascii_case(league) {
            return None;
        }
        let t = self.tabs.iter().find(|t| t.tab.name == name).or_else(|| self.tabs.iter().find(|t| t.tab.name.trim().eq_ignore_ascii_case(name.trim())))?;
        Some(Self::place(t, position))
    }

    fn place(t: &BookTab, position: Option<(u32, u32)>) -> TabCell {
        let label = t.tab.kind_label();
        if let Some(cells) = t.tab.grid_size() {
            let cell = position.map(|(left, top)| {
                let (x, y) = (left.saturating_sub(1), top.saturating_sub(1));
                let size = t.cells.iter().find(|c| c[0] == x && c[1] == y).map(|c| (c[2], c[3])).unwrap_or((1, 1));
                [left, top, size.0, size.1]
            });
            return TabCell { cells, cell, slot: None, note: if t.tab.is_quad() { "Quad tab".to_owned() } else { String::new() } };
        }
        // A special tab: the whisper's "left" is the slot's key plus one.
        let Some((left, _)) = position else { return TabCell { cells: 12, note: format!("{label} tab"), ..TabCell::default() } };
        let key = left.saturating_sub(1).to_string();
        let slot = t.layout.as_ref().and_then(|l| l.slots.iter().find(|s| s.key == key));
        match slot {
            Some(s) => {
                let scale = s.scale.filter(|x| *x > 0.0).unwrap_or(1.0);
                let (w, h) = (s.w.max(1.0) * LAYOUT_CELL * scale, s.h.max(1.0) * LAYOUT_CELL * scale);
                let f = |v: f64| (v / LAYOUT_SIDE).clamp(0.0, 1.0) as f32;
                TabCell { cells: 12, cell: None, slot: Some([f(s.x), f(s.y), f(w), f(h)]), note: format!("{label} tab") }
            }
            None => TabCell { cells: 12, cell: None, slot: None, note: format!("{label} tab: its slots have no grid, and this slot's place is not known; look for the item by name") },
        }
    }
}

/// How long a session the account page did not call over is believed before it is asked again.
const RECHECK: Duration = Duration::from_secs(60);
const SESSION_KEPT: &str = "pathofexile.com turned down this request, but did not say your session is over, so you stay signed in. Try again in a minute. If it keeps happening, check the account name under Settings → General, including #1234.";

/// What the stash tracker keeps besides the readings themselves.
#[derive(Default)]
pub struct StashState {
    /// The site refused the stored session; nothing is asked of it until the player signs in again.
    pub expired: bool,
    /// The account page is being asked whether a refused session is really over.
    checking: bool,
    /// When it last did not say so: refusals right after are not asked about again.
    kept: Option<Instant>,
    /// When a reading was last started (Unix seconds), for the timer.
    last_attempt: u64,
    pub query: ViewQuery,
    book: Option<Arc<TabBook>>,
    /// The newest reading with its item lists, and the number of the file they came from.
    newest: Option<(u64, Arc<Snapshot>)>,
    /// What changed between the two readings compared last.
    compared: Option<(Compared, Changes)>,
    /// The two that are being compared now.
    comparing: Option<Compared>,
    /// The worker that values and saves a reading; waited for before Sextant exits.
    saving: Option<std::thread::JoinHandle<()>>,
    /// The tab whose items are marked on the stash.
    pub shown: Option<u32>,
    /// The timer's last word on why it is not running.
    paused: String,
}

/// Two readings of one series: whose, which league, and when the newer and the older were taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compared {
    account: Option<String>,
    league: String,
    newer: u64,
    older: u64,
}

impl Compared {
    fn of(newer: &Snapshot, older: &Snapshot) -> Compared {
        Compared { account: newer.snap.account.clone(), league: newer.snap.league.clone(), newer: newer.snap.taken_at, older: older.snap.taken_at }
    }
}

/// What the worker that saves the history hands back.
pub struct Saved {
    history: History,
    /// The reading just added, with its item lists, and the tab layouts it brought.
    read: Option<(Arc<Snapshot>, Arc<TabBook>)>,
    /// Whether all of it is on disk.
    complete: bool,
}

impl Saved {
    /// A new reading that is on disk whole ends the warning about a lost item list. Called when
    /// the engine takes the history back, not by the worker: a comparison may have missed a list
    /// that this save removed, and said so before its history was known here.
    fn clear_lost_list(&self) {
        if self.read.is_some() && self.complete {
            crate::status::clear(shelf::ITEMS_READ);
        }
    }
}

/// Whether a reading that is kept can be valued with these prices: not with old ones that are
/// only there to go by until newer ones have loaded.
fn fit_to_keep(prices: Option<&PriceIndex>) -> bool {
    prices.is_some_and(|p| !p.is_refreshing())
}

/// The prices to value a reading with, unless the league or the account (`now`) is no longer the
/// one that was read (`then`): such a reading is dropped. So is one that ends while there are only
/// old prices to go by for the moment, as after a change to another league and back.
fn usable_prices(prices: Option<&Arc<PriceIndex>>, then: (&str, &str), now: (&str, &str)) -> Result<Arc<PriceIndex>, &'static str> {
    if !same_account(then.1, now.1) {
        return Err("The account changed while the stash was being read; refresh again.");
    }
    let prices = prices.filter(|p| then.0 == now.0 && p.league == then.0).ok_or("The league changed while the stash was being read; refresh again.")?;
    if !fit_to_keep(Some(prices)) {
        return Err("Prices from poe.ninja were still loading when the stash had been read; refresh again in a moment.");
    }
    Ok(prices.clone())
}

/// Values what a refresh brought back, adds it to the history and saves both that and the tab
/// layouts. Takes from tens of milliseconds to seconds, so never on the engine thread.
fn keep_reading(mut history: History, league: &str, reading: &Reading, prices: &PriceIndex, older: &TabBook) -> Saved {
    let snap = Arc::new(snapshot(league, reading, prices));
    if snap.snap.partial {
        let names: Vec<&str> = snap.gaps.iter().map(|(n, _)| n.as_str()).collect();
        crate::status::warn("stash.read", "Stash tracker", format!("The last reading is partial; not covered: {}.", list(&names)), "The Stash tab lists each one with its reason.");
    } else {
        crate::status::ok("stash.read", "Stash tracker", format!("Read {} in {league}.", stash_view(&[&snap], &ViewQuery::default(), now()).coverage));
    }
    history.push(snap.clone());
    let complete = history.save();
    let mut book = TabBook::from_fetch(league, &reading.account, &reading.fetch, prices, now());
    book.merge_older(older, &reading.fetch.fetched);
    crate::store::save_reporting(&book_path(), "Stash tab layouts", &book, true);
    Saved { history, read: Some((snap, Arc::new(book))), complete }
}

/// What to do about a refused session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// Known to be over, or being asked about.
    Nothing,
    /// The account page did not call it over a moment ago.
    Keep,
    Ask,
}

impl StashState {
    fn refused(&mut self) -> Refusal {
        if self.expired || self.checking {
            return Refusal::Nothing;
        }
        if self.kept.is_some_and(|t| t.elapsed() < RECHECK) {
            return Refusal::Keep;
        }
        self.checking = true;
        Refusal::Ask
    }

    /// Takes the account page's answer; whether the session is over. Only its own word ends it.
    fn answered(&mut self, over: Option<bool>) -> bool {
        self.checking = false;
        let over = over == Some(true);
        self.kept = (!over).then(Instant::now);
        over
    }

    fn book(&mut self) -> &Arc<TabBook> {
        self.book.get_or_insert_with(|| Arc::new(crate::store::load(&book_path(), "Stash tab layouts")))
    }
}

impl Engine {
    pub(super) fn net_config(&self) -> ClientConfig {
        ClientConfig { proxy: self.cfg.general.proxy.clone().filter(|p| !p.trim().is_empty()), ..ClientConfig::default() }
    }

    /// Opens the secret store off the engine thread: a locked keyring may show its unlock
    /// prompt and wait.
    pub(super) fn open_secrets(&self) {
        let bus = self.bus.clone();
        spawn("secrets", move || {
            let store = Arc::new(if std::env::var_os("SEXTANT_NO_KEYRING").is_some() { SecretStore::in_memory() } else { SecretStore::open() });
            let session = store.get(POESESSID_KEY).filter(|s| sextant_net::secrets::valid_poesessid(s.expose()));
            let telegram = store.get(TELEGRAM_KEY).filter(|s| !s.is_empty());
            let discord = store.get(DISCORD_KEY).filter(|s| super::forward::valid_webhook(s.expose()));
            bus.post(Msg::Done(Done::Secrets(Opened { store, session, telegram, discord })));
        });
    }

    pub(super) fn on_secrets(&mut self, opened: Opened) {
        self.session = opened.session;
        self.telegram_token = opened.telegram;
        self.discord_webhook = opened.discord;
        self.secrets = Some(opened.store);
        self.adopt_telegram_token();
        self.adopt_discord_webhook();
        self.push_account();
        self.refresh_stash_view();
        self.refresh_sales_view();
    }

    pub(super) fn push_account(&self) {
        let (persistent, reason) = match self.secrets.as_deref().map(SecretStore::backend) {
            Some(SecretBackend::Keyring) => (true, String::new()),
            Some(SecretBackend::Memory { reason }) => (false, reason.clone()),
            None => (false, String::new()),
        };
        let view = AccountView {
            ready: self.secrets.is_some(),
            signed_in: self.session.is_some() && self.cfg.general.account.as_deref().is_some_and(|a| !a.is_empty()),
            name: self.cfg.general.account.clone().unwrap_or_default(),
            persistent,
            reason,
            busy: false,
            error: self.account_error.clone(),
            telegram_stored: self.telegram_token.is_some(),
            discord_stored: self.discord_webhook.is_some(),
            expired: self.stash.expired,
        };
        self.ui.update_settings(move |s| s.set_account(view));
    }

    /// Checks a new session against the site before keeping it.
    pub(super) fn sign_in(&mut self, account: String, session: Option<Secret>) {
        let Some(store) = self.secrets.clone() else {
            self.account_error = "The system keyring is still opening; try again in a moment.".into();
            return self.push_account();
        };
        let Some(session) = session.or_else(|| self.session.clone()) else {
            self.account_error = "Enter your POESESSID.".into();
            return self.push_account();
        };
        let (cfg, league, bus) = (self.net_config(), self.league(Game::Poe1), self.bus.clone());
        spawn("sign-in", move || {
            let check = || -> Result<(String, Option<String>), String> {
                let client = StashClient::new(&cfg, session.clone()).map_err(|e| net_text(&e))?;
                check_sign_in(&client, &account, &league)
            };
            let result = check().map(|(account, note)| {
                let store_error = store.set(POESESSID_KEY, session.expose()).err();
                SignedIn { account, session, store_error, note }
            });
            bus.post(Msg::Done(Done::SignedIn(result)));
        });
    }

    pub(super) fn on_signed_in(&mut self, result: Result<SignedIn, String>) {
        match result {
            Ok(s) => {
                // The site has just taken this session, whatever it refused before.
                self.px.session_refused = None;
                self.session = Some(s.session);
                self.stash.expired = false;
                self.stash.kept = None;
                crate::status::clear("session");
                // What the refused session left on the two tabs no longer applies.
                self.stash_error.clear();
                self.sales_signed_in();
                let mut notes: Vec<String> = Vec::new();
                if let Some(e) = s.store_error {
                    notes.push(format!("Signed in, but the keyring could not store the session ({}); it will last until Sextant exits.", scrub(&e)));
                }
                notes.extend(s.note);
                self.account_error = notes.join(" ");
                self.cfg.general.account = Some(s.account);
                self.save_config();
                self.toast("Signed in", Tone::Good, 3);
            }
            Err(e) => self.account_error = scrub(&e),
        }
        self.push_account();
        self.refresh_stash_view();
        self.refresh_sales_view();
    }

    pub(super) fn sign_out(&mut self) {
        self.session = None;
        self.live_stop_all("you signed out");
        // The trade clients stop carrying it now, not at the next search.
        self.sync_trade_session();
        self.stash.expired = false;
        crate::status::clear("session");
        self.account_error.clear();
        if let Some(store) = self.secrets.clone() {
            let bus = self.bus.clone();
            spawn("sign-out", move || {
                if let Err(e) = store.delete(POESESSID_KEY) {
                    bus.post(Msg::Done(Done::AccountError(format!("Signed out, but the keyring could not remove the session: {}", scrub(&e)))));
                }
            });
        }
        self.push_account();
        self.refresh_stash_view();
        self.refresh_sales_view();
    }

    pub(super) fn on_account_error(&mut self, text: String) {
        self.account_error = text;
        self.push_account();
    }

    /// A page of the site refused the session. The site also refuses things that have nothing to do
    /// with being signed in, so the account page is asked before the session is given up.
    pub(super) fn session_refused(&mut self) {
        let Some(session) = self.session.clone() else { return };
        match self.stash.refused() {
            Refusal::Nothing => return,
            Refusal::Keep => return self.session_kept(),
            Refusal::Ask => {}
        }
        let (cfg, bus) = (self.net_config(), self.bus.clone());
        spawn("session-check", move || {
            let over = StashClient::new(&cfg, session.clone()).ok().and_then(|c| c.session_over());
            bus.post(Msg::Done(Done::SessionChecked { session, over }));
        });
    }

    /// What the account page said about a refused session; `None` when it could not be asked.
    pub(super) fn on_session_checked(&mut self, session: &Secret, over: Option<bool>) {
        // Signed out, or in with another session, while the site was answering.
        if self.session.as_ref().is_none_or(|s| s.expose() != session.expose()) {
            self.stash.checking = false;
            return;
        }
        if self.stash.answered(over) {
            return self.session_over("pathofexile.com no longer accepts the stored session. Sign in again under Settings → General.");
        }
        self.session_kept();
    }

    /// The session stays: what was refused says so instead of asking to sign in again.
    fn session_kept(&mut self) {
        let refused = net_text(&NetError::SessionExpired);
        for text in std::iter::once(&mut self.stash_error).chain(self.sales.errors_mut()).filter(|t| **t == refused) {
            *text = SESSION_KEPT.to_owned();
        }
        crate::status::warn("session", "pathofexile.com session", SESSION_KEPT, "");
        self.refresh_stash_view();
        self.refresh_sales_view();
    }

    /// The session is over. It is kept (signing in again replaces it) but nothing more is asked
    /// with it, and the player is told once where to go.
    fn session_over(&mut self, text: &str) {
        let first = !std::mem::replace(&mut self.stash.expired, true);
        self.drop_trade_session();
        self.account_error = text.to_owned();
        crate::status::error("session", "pathofexile.com session", "The site no longer accepts the stored session.", "Sign in again under Settings → General. Signed-in features are paused until then.");
        self.push_account();
        if first {
            crate::status::warn("trade.session", "Trade site session", "The stored session has expired. Searches will continue signed out.", "Sign in again under Settings → General to travel to hideouts, whisper through the site or search private leagues.");
            self.toast("Your Path of Exile session has expired. Sign in again under Settings → General.", Tone::Warn, 8);
        }
    }

    // ---- Telegram token -----------------------------------------------------------------------

    /// Moves a bot token typed into settings out of the settings file and into the keyring.
    pub(super) fn adopt_telegram_token(&mut self) {
        let Some(store) = self.secrets.clone().filter(|s| s.is_persistent()) else { return };
        let Some(token) = self.cfg.trade.telegram_bot_token.clone().filter(|t| !t.trim().is_empty()) else { return };
        let bus = self.bus.clone();
        spawn("telegram-token", move || {
            let token = Secret::new(token.trim());
            let result = store.set(TELEGRAM_KEY, token.expose()).map(|()| token);
            bus.post(Msg::Done(Done::TelegramStored(result)));
        });
    }

    pub(super) fn on_telegram_stored(&mut self, result: Result<Secret, String>) {
        match result {
            Ok(token) => {
                self.telegram_token = Some(token);
                self.cfg.trade.telegram_bot_token = None;
                self.save_config();
            }
            // The token stays in the (private) settings file and keeps working.
            Err(e) => crate::status::warn("keyring.telegram", "Keyring", format!("The Telegram token could not be stored: {e}"), "It stays in the settings file, which only you can read."),
        }
        self.push_account();
    }

    pub(super) fn forget_telegram(&mut self) {
        self.telegram_token = None;
        if let Some(store) = self.secrets.clone() {
            spawn("telegram-token", move || {
                if let Err(e) = store.delete(TELEGRAM_KEY) {
                    crate::status::warn("keyring.telegram", "Keyring", format!("The Telegram token could not be removed: {e}"), "");
                }
            });
        }
        self.push_account();
    }

    /// The same for a Discord webhook.
    pub(super) fn adopt_discord_webhook(&mut self) {
        let Some(store) = self.secrets.clone().filter(|s| s.is_persistent()) else { return };
        let Some(url) = self.cfg.trade.discord_webhook.clone().filter(|u| super::forward::valid_webhook(u.trim())) else { return };
        let bus = self.bus.clone();
        spawn("discord-webhook", move || {
            let url = Secret::new(url.trim());
            let result = store.set(DISCORD_KEY, url.expose()).map(|()| url);
            bus.post(Msg::Done(Done::DiscordStored(result)));
        });
    }

    pub(super) fn on_discord_stored(&mut self, result: Result<Secret, String>) {
        match result {
            Ok(url) => {
                self.discord_webhook = Some(url);
                self.cfg.trade.discord_webhook = None;
                self.save_config();
            }
            Err(e) => crate::status::warn("keyring.discord", "Keyring", format!("The Discord webhook could not be stored: {e}"), "It stays in the settings file, which only you can read."),
        }
        self.push_account();
    }

    pub(super) fn forget_discord(&mut self) {
        self.discord_webhook = None;
        if let Some(store) = self.secrets.clone() {
            spawn("discord-webhook", move || {
                if let Err(e) = store.delete(DISCORD_KEY) {
                    crate::status::warn("keyring.discord", "Keyring", format!("The Discord webhook could not be removed: {e}"), "");
                }
            });
        }
        self.push_account();
    }

    /// The webhook: a freshly typed one from settings, else the stored one.
    pub(super) fn discord_secret(&self) -> Option<Secret> {
        self.cfg.trade.discord_webhook.as_deref().map(str::trim).filter(|u| super::forward::valid_webhook(u)).map(Secret::new).or_else(|| self.discord_webhook.clone())
    }

    /// The bot token: a freshly typed one from settings, else the stored one.
    pub(super) fn telegram_secret(&self) -> Option<Secret> {
        self.cfg.trade.telegram_bot_token.clone().filter(|t| !t.trim().is_empty()).map(|t| Secret::new(t.trim())).or_else(|| self.telegram_token.clone())
    }

    // ---- stash --------------------------------------------------------------------------------

    /// Whether `game` seems to be running: its window has the focus, or its log was written to
    /// in the last few minutes. Timers that talk to the site rest when it is not.
    pub(super) fn game_running(&self, game: Game) -> bool {
        (self.focus_tracked && self.in_game && self.active == game) || self.g(game).last_log_at.is_some_and(|t| t.elapsed() < LOG_ALIVE)
    }

    /// The configured account name, normalised.
    pub(super) fn account_name(&self) -> String {
        normalize_account_name(self.cfg.general.account.as_deref().unwrap_or_default())
    }

    /// This account's readings in the current league, oldest first. Readings from before the
    /// account was recorded are listed too (and shown as not comparable).
    fn stash_series(&self) -> Vec<&Arc<Snapshot>> {
        let (league, account) = (self.league(Game::Poe1), self.account_name());
        self.stash_history.readings.iter().filter(|s| s.snap.league == league && s.snap.account.as_deref().is_none_or(|a| a.eq_ignore_ascii_case(&account))).collect()
    }

    /// The newest of them with its item lists. They stay in memory while it is the newest; only
    /// a start and a change of league or account read them from disk.
    fn stash_newest(&mut self) -> Option<Arc<Snapshot>> {
        let last = self.stash_series().last().copied()?.clone();
        let Some(id) = last.items_file else { return Some(last) };
        if let Some((_, whole)) = self.stash.newest.as_ref().filter(|(of, _)| *of == id) {
            return Some(whole.clone());
        }
        match self.stash_history.whole(&last) {
            Some(whole) => {
                self.stash.newest = Some((id, whole.clone()));
                Some(whole)
            }
            None => {
                self.stash_history.forget_items(id);
                self.stash_series().last().map(|s| (*s).clone())
            }
        }
    }

    /// Works out what changed between two readings on a worker: the older one's item lists have
    /// to be read from disk first.
    fn compare_readings(&mut self, newer: Arc<Snapshot>, older: Arc<Snapshot>) {
        let pair = Compared::of(&newer, &older);
        if self.stash.comparing.as_ref() == Some(&pair) {
            return;
        }
        self.stash.comparing = Some(pair.clone());
        let (history, bus) = (self.stash_history.clone(), self.bus.clone());
        spawn("stash-compare", move || {
            let result = history.try_whole(&older).map(|whole| changes_between(&newer, &whole));
            bus.post(Msg::Done(Done::StashCompared { pair, result }));
        });
    }

    /// The answer; `Err` is an item list that could not be read. That is no problem when a save
    /// removed it meanwhile.
    pub(super) fn on_stash_compared(&mut self, pair: Compared, result: Result<Option<Vec<SnapshotChange>>, LostItems>) {
        if let Err(lost) = &result {
            self.stash_history.lose(lost);
        }
        // Another one was chosen meanwhile: its answer is the one to wait for.
        if self.stash.comparing.as_ref() != Some(&pair) {
            return;
        }
        self.stash.comparing = None;
        if let Ok(changes) = result {
            self.stash.compared = Some((pair, changes.map(Arc::new)));
        }
        self.refresh_stash_view();
    }

    fn auto_line(&self) -> String {
        let mins = u64::from(self.cfg.stash.auto_refresh_minutes);
        if mins == 0 {
            return "Reads only when you press Refresh (a timer can be set under Settings → Widgets → Stash).".to_owned();
        }
        if !self.stash.paused.is_empty() {
            return format!("Timer every {mins} min · paused: {}", self.stash.paused);
        }
        let due = (self.stash.last_attempt + mins * 60).saturating_sub(now());
        if due == 0 { format!("Timer every {mins} min · due now") } else { format!("Timer every {mins} min · next in {}", fmt_age(due as i64)) }
    }

    pub(super) fn refresh_stash_view(&mut self) {
        let mut wanted_pair = None;
        let view = if self.active != Game::Poe1 {
            StashView::default()
        } else if self.session.is_none() || self.cfg.general.account.as_deref().is_none_or(str::is_empty) {
            StashView { supported: true, ..StashView::default() }
        } else {
            let newest = self.stash_newest();
            let series = self.stash_series();
            let mut snaps: Vec<&Snapshot> = series.iter().map(|s| &***s).collect();
            if let (Some(last), Some(whole)) = (snaps.last_mut(), &newest) {
                *last = whole;
            }
            let missing = std::cell::Cell::new(None);
            let mut v = stash_view_with(&snaps, &self.stash.query, now(), &|last, base| {
                let pair = Compared::of(last, base);
                let known = self.stash.compared.as_ref().filter(|(of, _)| *of == pair).map(|(_, changes)| changes.clone());
                if known.is_none() {
                    missing.set(Some(pair.older));
                }
                known
            });
            wanted_pair = newest.zip(missing.get().and_then(|at| series.iter().rev().skip(1).find(|s| s.snap.taken_at == at)).map(|s| (*s).clone()));
            for row in &mut v.tab_rows {
                row.shown = row.index.is_some() && row.index == self.stash.shown;
            }
            v.expired = self.stash.expired;
            v.progress = self.stash_progress.clone();
            v.auto = self.auto_line();
            v.export_note = self.stash_export_note.clone();
            v.error = self.stash_error.clone();
            for r in &v.items {
                if !r.icon.is_empty() {
                    self.icon_wanted.push((r.icon.clone(), r.icon.clone()));
                }
            }
            v
        };
        if let Some((newer, older)) = wanted_pair {
            self.compare_readings(newer, older);
        }
        let wanted = std::mem::take(&mut self.icon_wanted);
        self.want_icons(wanted);
        self.ui.update_panel(move |s| s.stash = view);
    }

    /// Writes the newest reading's priced items as CSV into the exports folder, and says where.
    pub(super) fn stash_export(&mut self) {
        let Some(last) = self.stash_newest().filter(|s| !s.entries().is_empty()) else {
            self.stash_export_note = "There is no reading with priced items to export yet.".to_owned();
            self.toast(self.stash_export_note.clone(), Tone::Warn, 4);
            return self.refresh_stash_view();
        };
        let date = super::sales::stamp(last.snap.taken_at, self.sales_offset().at(last.snap.taken_at));
        let name = format!("stash-{}-{}", super::sales::slug(&last.snap.league), date.get(..10).unwrap_or("reading"));
        let path = Config::state_dir().join("exports").join(super::sales::export_name("", &name));
        let (count, csv) = (last.entries().len(), last.to_csv());
        let (text, tone) = match crate::store::save_bytes(&path, csv.as_bytes(), true) {
            Ok(()) => (format!("Exported {count} priced {} to {}.", if count == 1 { "item" } else { "items" }, path.display()), Tone::Good),
            Err(e) => (format!("Could not write {}: {e}", path.display()), Tone::Warn),
        };
        self.stash_export_note = text.clone();
        self.toast(text, tone, 6);
        self.refresh_stash_view();
    }

    pub(super) fn stash_open(&mut self) {
        self.ensure_data(Game::Poe1);
        self.refresh_prices(Game::Poe1);
        self.refresh_stash_view();
    }

    pub(super) fn stash_filter(&mut self, filter: StashFilter) {
        self.stash.query.filter = filter;
        self.refresh_stash_view();
        if self.stash.shown.is_some() {
            self.refresh_grid();
        }
    }

    /// Marks a tab's items with what they are worth, or stops.
    pub(super) fn stash_show(&mut self, tab: u32) {
        if self.stash.shown == Some(tab) {
            self.stash.shown = None;
        } else {
            self.stash.shown = Some(tab);
            let league = self.league(Game::Poe1);
            let floor = self.marks_floor();
            match self.tab_book().and_then(|b| b.marks(&league, tab, floor)) {
                Some(m) if !m.marks.is_empty() => self.toast(format!("Open the “{}” tab in game. The price overlay clears when you leave the area or press the close hotkey.", m.tab), Tone::Neutral, 5),
                Some(m) if m.count > 0 => {
                    self.stash.shown = None;
                    self.toast(format!("The site did not return item positions for “{}”, so they cannot be marked.", m.tab), Tone::Warn, 4);
                }
                _ => {
                    self.stash.shown = None;
                    self.toast("No items in that tab meet the minimum value to mark. Press Refresh if the snapshot is old.", Tone::Neutral, 4);
                }
            }
        }
        // A request's highlight would be drawn instead.
        if self.stash.shown.is_some() {
            self.highlight = None;
        }
        self.refresh_grid();
        self.refresh_stash_view();
    }

    /// Marks follow the list's minimum, and never bother with less than a chaos.
    fn marks_floor(&mut self) -> f64 {
        let rate = self.stash.book().chaos_per_divine;
        minimum_chaos(self.stash.query.filter.minimum, rate).max(1.0)
    }

    /// The marks as they are drawn over the stash.
    pub(super) fn stash_marks_view(&mut self) -> Option<GridView> {
        let tab = self.stash.shown.filter(|_| self.active == Game::Poe1)?;
        let (league, floor) = (self.league(Game::Poe1), self.marks_floor());
        let book = self.tab_book()?;
        let rate = book.chaos_per_divine;
        let found = book.marks(&league, tab, floor)?;
        let read = found.read_at;
        let best = found.marks.first().map_or(0.0, |m| m.1);
        let rect = self.game_rect().unwrap_or([0.0; 4]);
        Some(GridView {
            game: rect,
            grid: crate::ui::grid::stash_rect(rect[3], false),
            cells: found.cells,
            label: format!("{} · {} in {} {} of {} or more", found.tab, worth_text(found.total, rate), found.count, if found.count == 1 { "item" } else { "items" }, worth_text(floor, rate)),
            note: format!("read {} ago", fmt_age(now().saturating_sub(read) as i64)),
            marks: found
                .marks
                .into_iter()
                .map(|(place, chaos)| GridMark { cell: place.cell, slot: place.slot, text: short_worth(chaos, rate), strong: chaos >= best * 0.25 })
                .collect(),
            ..GridView::default()
        })
    }

    pub(super) fn stash_compare(&mut self, at: u64) {
        self.stash.query.compare = (at != 0).then_some(at);
        self.refresh_stash_view();
    }

    /// Reads the stash because the player asked.
    pub(super) fn stash_refresh(&mut self) {
        if self.active != Game::Poe1 {
            return;
        }
        if self.stash.expired {
            self.stash_error = "The stored session has expired. Sign in again under Settings → General.".into();
            return self.refresh_stash_view();
        }
        self.start_stash_read(false);
    }

    /// Starts one reading on a worker thread. `false` when it could not start.
    fn start_stash_read(&mut self, auto: bool) -> bool {
        if !self.stash_progress.is_empty() {
            return false;
        }
        let (Some(session), Some(account)) = (self.session.clone(), self.cfg.general.account.clone().filter(|a| !a.is_empty())) else {
            self.refresh_stash_view();
            return false;
        };
        if !fit_to_keep(self.g(Game::Poe1).prices.as_deref()) {
            self.refresh_prices(Game::Poe1);
            let league = self.league(Game::Poe1);
            // poe.ninja has nothing for a private league: no amount of waiting brings prices.
            let never = !self.cfg.price_check.ninja || sextant_net::trade::is_private_league(&league);
            if auto {
                // The timer looks again in a minute rather than every second, and at its own
                // pace when there is nothing to wait for.
                let interval = u64::from(self.cfg.stash.auto_refresh_minutes) * 60;
                self.stash.last_attempt = if never { now() } else { (now() + 60).saturating_sub(interval) };
            } else {
                self.stash_error = if !self.cfg.price_check.ninja {
                    "The stash is valued with poe.ninja prices, which are turned off (Settings → Price check).".to_owned()
                } else if never {
                    format!("The stash is valued with poe.ninja prices, and poe.ninja has none for private leagues ({league}).")
                } else if let Some(e) = self.px.price_error[Game::Poe1 as usize].clone().filter(|_| !self.g(Game::Poe1).prices_loading) {
                    format!("The stash is valued with poe.ninja prices. {e}")
                } else {
                    "Prices from poe.ninja are still loading; try again in a moment.".to_owned()
                };
                self.refresh_stash_view();
            }
            return false;
        }
        self.stash.last_attempt = now();
        self.stash_error.clear();
        self.stash_progress = "Connecting…".into();
        self.refresh_stash_view();
        let (cfg, league, bus) = (self.net_config(), self.league(Game::Poe1), self.bus.clone());
        let (only, characters) = (self.cfg.stash.only_tabs.clone(), self.cfg.stash.characters);
        spawn("stash", move || {
            let say = |text: String| bus.post(Msg::Done(Done::StashProgress(text)));
            let result = match StashClient::new(&cfg, session) {
                Ok(client) => read_stash(&client, &account, &league, &only, characters, &say, &|d| std::thread::sleep(d)).map(|mut r| {
                    r.auto = auto;
                    Box::new(r)
                }),
                Err(e) => Err(StashError { expired: false, text: net_text(&e) }),
            };
            bus.post(Msg::Done(Done::Stash { league, result }));
        });
        true
    }

    pub(super) fn on_stash_progress(&mut self, text: String) {
        if !self.stash_progress.is_empty() {
            self.stash_progress = text.clone();
            self.ui.update_panel(move |s| s.stash.progress = text);
        }
    }

    pub(super) fn on_stash(&mut self, league: String, result: Result<Box<Reading>, StashError>) {
        self.stash_progress.clear();
        match result {
            Ok(reading) => match usable_prices(self.g(Game::Poe1).prices.as_ref(), (&league, &reading.account), (&self.league(Game::Poe1), &self.account_name())) {
                Ok(prices) => {
                    let (history, book) = (self.stash_history.clone(), self.stash.book().clone());
                    self.stash_worker("Valuing the items…", move || keep_reading(history, &league, &reading, &prices, &book));
                }
                Err(why) => self.stash_error = why.to_owned(),
            },
            Err(e) => {
                self.stash_error.clone_from(&e.text);
                if e.expired {
                    self.session_refused();
                } else {
                    crate::status::warn("stash.read", "Stash tracker", e.text, "");
                }
            }
        }
        self.refresh_stash_view();
    }

    /// Hands the history to a worker until [`Engine::on_stash_saved`] takes it back. No refresh
    /// starts while `progress` is shown, so there is one such worker at a time and readings are
    /// saved in the order they were taken.
    fn stash_worker(&mut self, progress: &str, job: impl FnOnce() -> Saved + Send + 'static) {
        self.stash_progress = progress.to_owned();
        let bus = self.bus.clone();
        match std::thread::Builder::new().name("sextant-stash-save".into()).spawn(move || bus.post(Msg::Done(Done::StashSaved(Box::new(job()))))) {
            Ok(worker) => self.stash.saving = Some(worker),
            Err(e) => self.stash_save_failed(&format!("a worker thread could not be started: {e}")),
        }
    }

    fn stash_save_failed(&mut self, why: &str) {
        self.stash_progress.clear();
        self.stash_error = format!("The stash reading could not be kept ({why}); refresh again.");
        crate::status::error("stash.read", "Stash tracker", self.stash_error.clone(), "");
    }

    pub(super) fn on_stash_saved(&mut self, saved: Saved) {
        self.stash_progress.clear();
        saved.clear_lost_list();
        self.stash_history = saved.history;
        if let Some((snap, book)) = saved.read {
            let id = self.stash_history.readings.iter().rev().find(|r| r.snap.taken_at == snap.snap.taken_at && r.snap.league == snap.snap.league && r.snap.account == snap.snap.account).and_then(|r| r.items_file);
            self.stash.newest = id.map(|id| (id, snap));
            self.stash.book = Some(book);
            self.stash.query.compare = None;
            // Known by their times, which a clock put back can repeat.
            (self.stash.compared, self.stash.comparing) = (None, None);
        }
        self.refresh_stash_view();
        if self.highlight.is_some() || self.stash.shown.is_some() {
            self.refresh_grid();
        }
    }

    /// Saves a history taken over from an older version, away from the engine thread: that is
    /// one file for each reading with an item list.
    pub(super) fn save_older_history(&mut self) {
        if self.stash_history.taking_over() {
            let mut history = self.stash_history.clone();
            self.stash_worker("Converting the stash history…", move || {
                let complete = history.save();
                Saved { history, read: None, complete }
            });
        }
    }

    /// Waits for a reading that is being saved. Called last on the way out.
    pub(super) fn finish_stash(&mut self) {
        if let Some(worker) = self.stash.saving.take() {
            let _ = worker.join();
        }
    }

    /// The stash timer; the merchant poll has its own in `sales.rs`. Called once a second.
    pub(super) fn tick_accounts(&mut self) {
        self.tick_sales();
        if self.stash.saving.as_ref().is_some_and(|w| w.is_finished()) && self.stash.saving.take().is_some_and(|w| w.join().is_err()) {
            self.stash_save_failed("the worker stopped");
            self.refresh_stash_view();
        }
        let mins = u64::from(self.cfg.stash.auto_refresh_minutes);
        if mins == 0 || self.session.is_none() || !self.plays(Game::Poe1) {
            return;
        }
        let paused = if self.stash.expired {
            "the session has expired"
        } else if !self.game_running(Game::Poe1) {
            "Path of Exile does not seem to be running (window not focused and no recent game activity)"
        } else if !self.cfg.price_check.ninja {
            "poe.ninja prices are turned off"
        } else {
            ""
        };
        if paused != self.stash.paused {
            self.stash.paused = paused.to_owned();
            self.refresh_stash_view();
        }
        if !paused.is_empty() || !self.stash_progress.is_empty() {
            return;
        }
        // A restart does not reset the clock: the newest reading on file counts.
        let newest = self.stash_series().last().map(|s| s.snap.taken_at).unwrap_or(0);
        if now() >= self.stash.last_attempt.max(newest) + mins * 60 {
            self.start_stash_read(true);
        }
    }

    /// Where the highlight for a request in `tab` goes, from what the last reading knows about
    /// the tab. `None` when the stash has never been read (or the tab was renamed).
    pub(super) fn stash_cell(&mut self, game: Game, tab: &str, position: Option<(u32, u32)>) -> Option<TabCell> {
        if game != Game::Poe1 || tab.is_empty() {
            return None;
        }
        let league = self.league(Game::Poe1);
        self.tab_book()?.locate(&league, tab, position)
    }

    /// The tab layouts of the last reading, when it was of the signed-in account's stash.
    fn tab_book(&mut self) -> Option<&TabBook> {
        let account = self.account_name();
        Some(&**self.stash.book()).filter(|b| b.belongs_to(&account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_net::http::{HttpRequest, HttpResponse, Transport};
    use sextant_net::ratelimit::{LimitMode, LimiterConfig, RateLimiter};
    use std::sync::Mutex;

    const SESSION: &str = "0123456789abcdef0123456789abcdef";
    const ACCOUNT: &str = "Exile#1234";

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/net").join(name)).unwrap()
    }

    /// Serves the recorded-shape fixtures the way the site would, and can fail chosen tabs.
    struct Site {
        tabs: Vec<String>,
        /// Status to answer for a tab index instead of its body.
        fail: Mutex<Vec<(u32, u16)>>,
        account_page: (u16, String),
        characters: bool,
        /// How many character requests are answered with "too many requests" first.
        limited: Mutex<u32>,
        seen: Mutex<Vec<String>>,
    }

    impl Site {
        fn special() -> Site {
            Site {
                tabs: ["stash_poe1_special_tab0.json", "stash_poe1_special_tab1_map.json", "stash_poe1_special_tab2_unique.json", "stash_poe1_special_tab3_quad.json", "stash_poe1_special_tab4_empty.json"].iter().map(|f| fixture(f)).collect(),
                fail: Mutex::new(Vec::new()),
                account_page: (200, fixture("stash_my_account.html")),
                characters: true,
                limited: Mutex::new(0),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn plain() -> Site {
            Site { tabs: ["stash_poe1_tab0.json", "stash_poe1_tab1.json", "stash_poe1_tab2.json"].iter().map(|f| fixture(f)).collect(), ..Site::special() }
        }
    }

    impl Transport for Site {
        fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError> {
            self.seen.lock().unwrap().push(req.url.clone());
            let answer = |status: u16, body: String| Ok(HttpResponse { status, headers: Vec::new(), body });
            if req.url.ends_with("/my-account") {
                return answer(self.account_page.0, self.account_page.1.clone());
            }
            if req.url.contains("/get-characters") || req.url.contains("/get-items") {
                let mut limited = self.limited.lock().unwrap();
                if *limited > 0 {
                    *limited -= 1;
                    return Ok(HttpResponse { status: 429, headers: vec![("Retry-After".into(), "600".into())], body: "{}".into() });
                }
            }
            if req.url.contains("/get-characters") {
                return if self.characters { answer(200, fixture("stash_characters.json")) } else { answer(500, "{}".into()) };
            }
            if req.url.contains("/get-items") {
                return answer(200, fixture("stash_character_items.json"));
            }
            let index: u32 = req.url.split("tabIndex=").nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            if let Some((_, status)) = self.fail.lock().unwrap().iter().find(|(i, _)| *i == index) {
                return answer(*status, "{}".into());
            }
            match self.tabs.get(index as usize) {
                // The site sends the tab list with any tab when asked (`tabs=1`); the fixtures
                // carry it on the first tab only.
                Some(body) if req.url.contains("tabs=1") && index != 0 => {
                    let mut page: serde_json::Value = serde_json::from_str(body).unwrap();
                    let first: serde_json::Value = serde_json::from_str(&self.tabs[0]).unwrap();
                    page["tabs"] = first["tabs"].clone();
                    answer(200, page.to_string())
                }
                Some(body) => answer(200, body.clone()),
                None => answer(404, "{}".into()),
            }
        }
    }

    fn client(site: &Arc<Site>) -> StashClient {
        let limiter = Arc::new(RateLimiter::new(LimiterConfig { mode: LimitMode::Refuse, hit_margin: 0, time_margin: Duration::ZERO }));
        StashClient::with_parts(&ClientConfig::default(), Secret::new(SESSION), site.clone(), limiter).unwrap()
    }

    fn read(site: &Arc<Site>, account: &str, only: &[&str], characters: bool) -> Result<Reading, StashError> {
        let only: Vec<String> = only.iter().map(|s| (*s).to_owned()).collect();
        read_stash(&client(site), account, "Standard", &only, characters, &|_| {}, &|_| {})
    }

    /// The account name the fixture account page shows.
    fn page_account() -> String {
        sextant_net::stash::parse_account_name(&fixture("stash_my_account.html")).expect("the fixture page names its account")
    }

    pub(super) fn prices() -> PriceIndex {
        let mut idx = PriceIndex::new(Game::Poe1, "Standard");
        idx.add_exchange_overview("Currency", &fixture("ninja_poe1_exchange_currency.json")).unwrap();
        idx.add_item_overview("UniqueArmour", &fixture("ninja_poe1_item_uniquearmour.json")).unwrap();
        idx.add_item_overview("SkillGem", &fixture("ninja_poe1_item_skillgem.json")).unwrap();
        idx
    }

    /// A reading of the fixture stash and the prices for it, for the tests of the history file.
    /// The tabs in `lost` do not arrive.
    pub(super) fn reading_for_tests(lost: &[u32]) -> Reading {
        let site = Site::plain();
        site.fail.lock().unwrap().extend(lost.iter().map(|tab| (*tab, 502)));
        read(&Arc::new(site), &page_account(), &[], true).unwrap_or_else(|e| panic!("{}", e.text))
    }

    fn snap_of(site: &Arc<Site>, only: &[&str], characters: bool) -> (Reading, Snapshot) {
        let reading = read(site, &page_account(), only, characters).unwrap_or_else(|e| panic!("{}", e.text));
        let snap = snapshot("Standard", &reading, &prices());
        (reading, snap)
    }

    #[test]
    fn only_the_account_page_ends_a_session() {
        let mut s = StashState::default();
        assert_eq!((s.refused(), s.refused()), (Refusal::Ask, Refusal::Nothing), "one question at a time");
        // Still signed in, or no answer: it stays, and is not asked about again at once.
        for alive in [Some(false), None] {
            s.checking = true;
            assert!(!s.answered(alive));
            assert_eq!(s.refused(), Refusal::Keep);
        }
        s.kept = Instant::now().checked_sub(RECHECK);
        assert_eq!(s.refused(), Refusal::Ask);
        assert!(s.answered(Some(true)));
    }

    #[test]
    fn a_refused_session_is_reported_as_expired_before_anything_is_read() {
        let site = Arc::new(Site { account_page: (401, String::new()), ..Site::plain() });
        let e = read(&site, ACCOUNT, &[], true).err().expect("refused");
        assert!(e.expired);
        assert!(e.text.contains("refused the session"), "{}", e.text);
        assert!(!e.text.contains(SESSION));
        assert_eq!(site.seen.lock().unwrap().len(), 1, "nothing else is requested with a refused session");
    }

    #[test]
    fn signing_in_without_a_name_takes_the_one_the_account_page_shows() {
        let site = Arc::new(Site::plain());
        assert_eq!(check_sign_in(&client(&site), "  ", "Standard"), Ok((page_account(), None)));
        // Typed, it is still checked against the page.
        let e = check_sign_in(&client(&site), "SomebodyElse#0001", "Standard").unwrap_err();
        assert!(e.contains(&page_account()), "{e}");
    }

    #[test]
    fn signing_in_without_a_name_asks_for_one_when_the_page_shows_none() {
        let site = Arc::new(Site { account_page: (200, "<html>no profile link</html>".into()), ..Site::plain() });
        let e = check_sign_in(&client(&site), "", "Standard").unwrap_err();
        assert!(e.contains("Name#1234"), "{e}");
        assert_eq!(site.seen.lock().unwrap().len(), 1, "no stash tab is read for an empty name");
        let refused = Arc::new(Site { account_page: (401, String::new()), ..Site::plain() });
        assert!(check_sign_in(&client(&refused), "", "Standard").unwrap_err().contains("refused"));
    }

    #[test]
    fn a_session_of_another_account_is_named() {
        let site = Arc::new(Site::plain());
        let e = read(&site, "SomebodyElse#0001", &[], false).err().expect("mismatch");
        assert!(!e.expired);
        assert!(e.text.contains(&page_account()) && e.text.contains("SomebodyElse#0001"), "{}", e.text);
    }

    #[test]
    fn tabs_the_site_does_not_return_make_the_reading_partial_and_are_named() {
        let site = Arc::new(Site::special());
        let (reading, snap) = snap_of(&site, &[], false);
        assert!(reading.fetch.is_partial(), "map and unique tabs come back without items");
        let unreadable: Vec<String> = reading.fetch.unreadable_tabs().iter().map(|t| t.name.clone()).collect();
        assert!(!unreadable.is_empty());
        for name in &unreadable {
            let gap = reading.gaps.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("{name} is listed as a gap"));
            assert!(gap.1.contains("does not return"), "{}", gap.1);
        }
        let v = stash_view(&[&snap], &ViewQuery::default(), snap.snap.taken_at + 5);
        assert!(v.partial, "a partial reading is never shown as a complete valuation");
        assert_eq!(v.gaps.len(), reading.gaps.len());
        // Every downloaded tab is listed with its type, quad and special ones included.
        assert_eq!(v.tab_rows.len(), reading.fetch.fetched.len());
        assert!(v.tab_rows.iter().any(|t| t.kind == "Quad"), "{:?}", v.tab_rows);
        assert!(v.tab_rows.iter().any(|t| t.kind == "Currency"), "{:?}", v.tab_rows);
    }

    #[test]
    fn a_tab_that_fails_midway_is_missing_with_the_reason() {
        let site = Arc::new(Site::plain());
        site.fail.lock().unwrap().push((2, 500));
        let (reading, snap) = snap_of(&site, &[], false);
        assert!(reading.fetch.is_partial());
        let missing: Vec<String> = reading.fetch.missing_tabs().iter().map(|t| t.name.clone()).collect();
        assert_eq!(missing.len(), 1);
        assert!(reading.gaps.iter().any(|(n, why)| *n == missing[0] && why.contains("500")), "{:?}", reading.gaps);
        assert!(snap.snap.partial && snap.incomplete());
        // A complete reading of the same stash is not comparable with it, and says why.
        site.fail.lock().unwrap().clear();
        let (_, whole) = snap_of(&site, &[], false);
        let why = not_comparable(&whole, &snap).expect("not comparable");
        assert!(why.contains("incomplete") && why.contains(&missing[0]), "{why}");
        let v = stash_view(&[&snap, &whole], &ViewQuery::default(), whole.snap.taken_at + 5);
        assert_eq!(v.history.len(), 1, "only the complete reading is charted");
        assert!(v.history_note.contains("incomplete"), "{}", v.history_note);
        assert!(v.delta.is_empty() && v.changes.is_empty());
        assert!(!v.compare[0].reason.is_empty());
    }

    #[test]
    fn characters_wait_out_the_rate_limit_like_tabs() {
        let read = |limited: u32| {
            let site = Arc::new(Site { limited: Mutex::new(limited), ..Site::plain() });
            let clock = Arc::new(sextant_net::ratelimit::FakeClock::default());
            let limiter = Arc::new(RateLimiter::with_clock(LimiterConfig { mode: LimitMode::Refuse, hit_margin: 0, time_margin: Duration::ZERO }, clock.clone()));
            let client = StashClient::with_parts(&ClientConfig::default(), Secret::new(SESSION), site, limiter).unwrap();
            let slept = std::cell::Cell::new(Duration::ZERO);
            let sleep = |d: Duration| {
                slept.set(slept.get() + d);
                clock.advance(d);
            };
            let reading = read_stash(&client, &page_account(), "Standard", &[], true, &|_| {}, &sleep).unwrap_or_else(|e| panic!("{}", e.text));
            (reading, slept.get())
        };
        let (reading, slept) = read(2);
        assert!(reading.gaps.is_empty(), "{:?}", reading.gaps);
        assert_eq!(reading.characters.len(), 1);
        assert!(slept >= Duration::from_secs(1200), "{slept:?}");
        // Not for ever: past the longest wait it is a gap.
        let (reading, slept) = read(u32::MAX);
        assert_eq!(reading.gaps.len(), 1);
        assert!(slept <= MAX_WAIT);
    }

    #[test]
    fn a_reading_of_another_league_or_account_is_dropped() {
        let p = Arc::new(prices());
        let of = |prices: Option<&Arc<PriceIndex>>, league: &str, account: &str| usable_prices(prices, ("Standard", ACCOUNT), (league, account)).map(|_| ());
        assert_eq!(of(Some(&p), "Standard", "exile#1234"), Ok(()));
        assert!(of(Some(&p), "Hardcore", ACCOUNT).unwrap_err().contains("league changed"));
        assert!(of(Some(&p), "Standard", "Other#0001").unwrap_err().contains("account changed"));
        assert!(of(None, "Standard", ACCOUNT).is_err());
        // The new league's prices can be in before the settings say so, and the other way round.
        assert!(usable_prices(Some(&p), ("Hardcore", ACCOUNT), ("Hardcore", ACCOUNT)).is_err());
    }

    #[test]
    fn a_reading_that_ends_while_prices_are_refreshing_is_dropped() {
        let usable = |p: PriceIndex| usable_prices(Some(&Arc::new(p)), ("Standard", ACCOUNT), ("Standard", ACCOUNT)).map(|_| ());
        // The saved copy, to go by until the refresh has ended. None is started with it either.
        let mut kept = prices();
        kept.stale = true;
        assert!(kept.is_refreshing());
        assert!(!fit_to_keep(None) && !fit_to_keep(Some(&kept)) && fit_to_keep(Some(&prices())));
        assert!(usable(kept.clone()).unwrap_err().contains("still loading"));
        // Once it has failed, the old prices are the best there are; new ones are used as ever.
        kept.refresh_error = Some("no answer".into());
        assert!(fit_to_keep(Some(&kept)));
        assert_eq!(usable(kept), Ok(()));
        assert_eq!(usable(prices()), Ok(()));
    }

    #[test]
    fn only_a_reading_saved_whole_ends_the_warning_about_a_lost_list() {
        let site = Arc::new(Site::plain());
        let (_, snap) = snap_of(&site, &[], false);
        let saved = |read: bool, complete: bool| Saved { history: History::default(), read: read.then(|| (Arc::new(snap.clone()), Arc::default())), complete };
        let listed = || crate::status::all().iter().any(|e| e.key == shelf::ITEMS_READ);
        crate::status::warn(shelf::ITEMS_READ, "Stash history", "5.json cannot be read", "");
        // Not all of it could be saved, or it was an older history that was converted.
        for (read, complete) in [(true, false), (false, true), (false, false)] {
            saved(read, complete).clear_lost_list();
            assert!(listed(), "read: {read}, complete: {complete}");
        }
        // Other tests report lost lists at the same time, into the same status list.
        assert!((0..500).any(|_| {
            saved(true, true).clear_lost_list();
            !listed()
        }));
    }

    #[test]
    fn only_the_named_tabs_are_read() {
        let site = Arc::new(Site::plain());
        let all = read(&site, &page_account(), &[], false).unwrap_or_else(|e| panic!("{}", e.text));
        let name = all.fetch.tabs[1].name.clone();
        let (reading, snap) = snap_of(&site, &[&name, "No Such Tab"], false);
        assert_eq!(reading.fetch.requested, vec![all.fetch.tabs[1].index]);
        assert_eq!(snap.snap.covered_tabs, vec![name.clone()]);
        assert!(reading.gaps.iter().any(|(n, why)| n == "No Such Tab" && why.contains("no tab of this name")));
        // A reading of one tab and a reading of all of them measure different things.
        let whole = snapshot("Standard", &all, &prices());
        let why = not_comparable(&whole, &snap).expect("different coverage");
        assert!(why.contains("different tabs"), "{why}");
        let none = read(&site, &page_account(), &["Nope"], false).err().expect("no such tab");
        assert!(none.text.contains(&name), "the error lists the tabs that exist: {}", none.text);
    }

    #[test]
    fn comparability_agrees_with_the_library_and_changes_are_listed() {
        let site = Arc::new(Site::plain());
        let (_, first) = snap_of(&site, &[], false);
        let (_, mut second) = snap_of(&site, &[], false);
        second.snap.taken_at = first.snap.taken_at + 3600;
        // Something sold in between: the most valuable entry is gone from the earlier reading.
        let mut earlier = first.clone();
        let most = (0..earlier.snap.items.len()).max_by(|a, b| earlier.snap.items[*a].total_chaos.total_cmp(&earlier.snap.items[*b].total_chaos)).unwrap();
        let gone = earlier.snap.items.remove(most);
        assert!(gone.total_chaos >= 1.0, "the fixture stash holds something of value");
        earlier.snap.total_chaos -= gone.total_chaos;
        for (a, b) in [(&second, &earlier), (&second, &first)] {
            assert_eq!(not_comparable(a, b).is_none(), a.basis(false).is_comparable_with(&b.basis(false)));
        }
        let v = stash_view(&[&earlier, &second], &ViewQuery::default(), second.snap.taken_at + 60);
        assert_eq!(v.history.len(), 2);
        assert!(v.delta.starts_with('+'), "{}", v.delta);
        assert_eq!(v.changes_title, "Since 1h earlier");
        assert!(v.changes.iter().any(|c| c.name.starts_with(&gone.name) && c.up), "{:?}", v.changes);
        // Another account's reading never mixes in.
        let mut other = first.clone();
        other.snap.account = Some("Other#9999".into());
        assert!(not_comparable(&second, &other).is_some_and(|w| w.contains("another account")));
        assert!(!second.basis(false).is_comparable_with(&other.basis(false)));
        // A reading from before socketed gems were valued is compared only while they are worthless.
        let mut older = first.clone();
        older.snap.socketed_chaos = None;
        for (gems, comparable) in [(0.0, true), (12.0, false)] {
            let mut newer = second.clone();
            newer.snap.socketed_chaos = Some(gems);
            assert_eq!(not_comparable(&newer, &older).is_none(), comparable);
            assert_eq!(newer.basis(false).is_comparable_with(&older.basis(false)), comparable);
        }
        let mut newer = second.clone();
        newer.snap.socketed_chaos = Some(12.0);
        assert!(not_comparable(&newer, &older).is_some_and(|w| w.contains("before gems socketed in gear were valued")));
    }

    #[test]
    fn readings_that_lack_the_same_unreadable_tabs_can_be_compared_with_each_other() {
        let site = Arc::new(Site::special());
        let (_, a) = snap_of(&site, &[], false);
        let (_, mut b) = snap_of(&site, &[], false);
        b.snap.taken_at += 600;
        assert!(a.snap.partial && a.only_unreadable());
        assert_eq!(not_comparable(&b, &a), None);
        assert!(b.basis(false).is_comparable_with(&a.basis(false)));
        // …but not with one where such a tab is absent altogether.
        let mut c = a.clone();
        c.snap.unreadable_tabs.pop();
        assert!(not_comparable(&b, &c).is_some());
        assert!(!b.basis(false).is_comparable_with(&c.basis(false)));
    }

    #[test]
    fn characters_are_valued_beside_the_tabs_and_change_what_a_reading_covers() {
        let site = Arc::new(Site::plain());
        let (with, snap) = snap_of(&site, &[], true);
        let (_, without) = snap_of(&site, &[], false);
        let listed = sextant_net::stash::parse_characters(&fixture("stash_characters.json")).unwrap();
        let here = listed.iter().filter(|c| c.league == "Standard").count();
        assert_eq!(with.characters.len(), here, "every character of the league is read");
        if here > 0 {
            assert!(with.fetch.items.iter().any(|i| i.tab_index == CHARACTER_TAB && i.character.is_some()));
            assert!(snap.snap.covered_tabs.iter().any(|t| t.starts_with(CHARACTER_PREFIX)));
            assert!(not_comparable(&snap, &without).is_some());
            let v = stash_view(&[&snap], &ViewQuery::default(), snap.snap.taken_at);
            assert!(v.tab_rows.iter().any(|t| t.kind.starts_with("Character")), "{:?}", v.tab_rows);
            assert!(v.coverage.contains("character"), "{}", v.coverage);
        }
        // The character list failing is a named gap, not a silent omission.
        let broken = Arc::new(Site { characters: false, ..Site::plain() });
        let (reading, snap) = snap_of(&broken, &[], true);
        assert!(reading.gaps.iter().any(|(n, _)| n == "Characters"));
        assert!(snap.snap.partial && snap.incomplete());
    }

    #[test]
    fn what_has_no_price_is_listed_with_the_reason() {
        let site = Arc::new(Site::plain());
        let (reading, snap) = snap_of(&site, &[], true);
        let valuation = value_items(&reading.fetch.items, &prices());
        assert_eq!(snap.unvalued.len(), valuation.unvalued_items.len());
        let v = stash_view(&[&snap], &ViewQuery::default(), snap.snap.taken_at);
        assert_eq!(v.unvalued as usize, valuation.unvalued);
        assert_eq!(v.unvalued_groups.iter().map(|g| g.count).sum::<usize>(), valuation.unvalued);
        for (reason, n) in valuation.unvalued_by_reason() {
            let g = v.unvalued_groups.iter().find(|g| g.reason == reason.label()).unwrap_or_else(|| panic!("{} is a group", reason.label()));
            assert_eq!(g.count, n);
            assert!(!g.items.is_empty() && g.items.iter().all(|(name, place, _)| !name.is_empty() && !place.is_empty()));
        }
        assert_eq!(v.ambiguous, valuation.ambiguous().count());
        assert_eq!(v.missing_price_types, valuation.missing_price_types);
        // The filter reaches every priced entry, not just the first rows.
        let name = snap.snap.items.last().unwrap().name.clone();
        let f = stash_view(&[&snap], &ViewQuery { filter: StashFilter { text: name.to_lowercase(), ..Default::default() }, compare: None }, snap.snap.taken_at);
        assert!(f.items_total >= 1 && f.items_total <= v.items_total && f.items.iter().any(|r| r.name == name), "{:?}", f.items);
        assert!(stash_view(&[&snap], &ViewQuery { filter: StashFilter { text: "no such thing anywhere".into(), ..Default::default() }, compare: None }, snap.snap.taken_at).items.is_empty());
        // Kinds cover every entry once, and choosing one leaves only its own.
        assert!(!v.kinds.is_empty());
        let mut counted = 0;
        for kind in snap.snap.items.iter().map(|i| i.category.clone()).collect::<std::collections::BTreeSet<_>>() {
            let only = stash_view(&[&snap], &ViewQuery { filter: StashFilter { kind: kind.clone(), ..Default::default() }, compare: None }, snap.snap.taken_at);
            counted += only.items_total;
            assert!(only.kinds.iter().any(|k| k.id == kind), "a chosen kind can be let go of again");
        }
        assert_eq!(counted, v.items_total);
        let dear = stash_view(&[&snap], &ViewQuery { filter: StashFilter { minimum: 2, ..Default::default() }, compare: None }, snap.snap.taken_at);
        assert_eq!(dear.items_total, snap.snap.items.iter().filter(|i| i.total_chaos >= 10.0).count());
    }

    #[test]
    fn the_history_is_capped_per_series_and_old_readings_keep_their_totals() {
        let site = Arc::new(Site::plain());
        let (_, base) = snap_of(&site, &[], false);
        let mut history = Vec::new();
        for n in 0..(DETAILED_PER_SERIES as u64 + 5) {
            let mut s = base.clone();
            s.snap.taken_at = 1_000 + n * 600;
            history.push(Arc::new(s));
            cap(&mut history);
        }
        // Another league's single reading is not pushed out by the busy one.
        let mut other = base.clone();
        other.snap.league = "Hardcore".into();
        other.snap.taken_at = 5;
        history.insert(0, Arc::new(other));
        let mut s = base.clone();
        s.snap.taken_at = 900_000;
        history.push(Arc::new(s));
        cap(&mut history);
        assert!(history.iter().any(|s| s.snap.league == "Hardcore"));
        let trimmed = history.iter().filter(|s| s.snap.league == "Standard" && s.trimmed).count();
        assert_eq!(trimmed, 6);
        let old = history.iter().find(|s| s.snap.league == "Standard" && s.trimmed).unwrap();
        assert!(old.snap.items.is_empty() && old.snap.total_chaos == base.snap.total_chaos && !old.snap.top.is_empty());
        // Comparing with a trimmed reading still gives the total's change, and says why no list.
        let series: Vec<&Snapshot> = history.iter().filter(|s| s.snap.league == "Standard").map(|s| &**s).collect();
        let v = stash_view(&series, &ViewQuery { compare: Some(old.snap.taken_at), ..Default::default() }, 900_100);
        assert!(v.changes.is_empty() && v.changes_note.contains("totals"), "{}", v.changes_note);
    }

    #[test]
    fn an_older_history_file_is_converted_without_losing_readings() {
        let old = r#"[{"taken_at":1000,"league":"Standard","chaos":900.0,"chaos_per_divine":200.0,"tabs":[["Currency",675.0],["Dump",225.0]],"top":[{"name":"Divine Orb","count":3,"chaos":600.0,"tab":"Currency","icon":"/image/x.png"}],"unvalued":12,"missing_tabs":0},
                      {"taken_at":2000,"league":"Standard","chaos":80.0,"chaos_per_divine":null,"tabs":[],"top":[],"unvalued":0,"missing_tabs":4}]"#;
        let legacy: Vec<Legacy> = serde_json::from_str(old).unwrap();
        let snaps: Vec<Snapshot> = legacy.into_iter().map(Snapshot::from).collect();
        assert_eq!(snaps.len(), 2);
        let v = stash_view(&[&snaps[0]], &ViewQuery::default(), 1_060);
        assert_eq!(v.total, Some(Money { amount: 4.5, currency: "divine".into() }));
        assert_eq!(v.total_alt, "≈ 900 chaos");
        assert_eq!(v.items[0].total, Money { amount: 3.0, currency: "divine".into() });
        assert_eq!(v.items[0].tab, "Currency");
        assert_eq!(v.items[0].icon, "https://web.poecdn.com/image/x.png");
        assert_eq!(v.unvalued, 12);
        assert!(snaps[1].snap.partial && stash_view(&[&snaps[1]], &ViewQuery::default(), 2_000).gaps[0].0.contains("4 tabs"));
        // Against a reading that records its account, the old one is shown as not comparable.
        let site = Arc::new(Site::plain());
        let (_, new) = snap_of(&site, &[], false);
        assert!(not_comparable(&new, &snaps[0]).is_some_and(|w| w.contains("before readings recorded")));
        // And the new format round-trips with every item, tab and gap still there. The JSON
        // parser may differ in the last digit of a float, so amounts are compared with a
        // tolerance and the file is required to settle after one pass.
        let json = serde_json::to_string(&vec![new.clone()]).unwrap();
        let back = serde_json::from_str::<Vec<Snapshot>>(&json).unwrap();
        let again = serde_json::to_string(&back).unwrap();
        assert_eq!(serde_json::to_string(&serde_json::from_str::<Vec<Snapshot>>(&again).unwrap()).unwrap(), again);
        assert!(back[0].snap.items.iter().zip(&new.snap.items).all(|(a, b)| a.name == b.name && a.count == b.count && a.tab_index == b.tab_index && (a.total_chaos - b.total_chaos).abs() < 1e-6));
        assert!(not_comparable(&new, &back[0]).is_none() && not_comparable(&back[0], &new).is_none());
        assert_eq!((back[0].snap.items.len(), back[0].snap.tabs.len(), &back[0].gaps, &back[0].tabs, &back[0].unvalued), (new.snap.items.len(), new.snap.tabs.len(), &new.gaps, &new.tabs, &new.unvalued));
        assert!((back[0].snap.total_chaos - new.snap.total_chaos).abs() < 1e-6);
    }

    #[test]
    fn worth_fits_on_a_stash_cell() {
        assert_eq!(short_worth(45.2, Some(200.0)), "45");
        assert_eq!(short_worth(3.0, Some(200.0)), "3");
        assert_eq!(short_worth(3.25, Some(200.0)), "3.2");
        assert_eq!(short_worth(640.0, Some(200.0)), "3.2d");
        assert_eq!(short_worth(640.0, None), "640");
        assert_eq!(signed_worth(-40.0, Some(200.0)), "−40 c");
    }

    #[test]
    fn snapshots_hold_no_session() {
        let site = Arc::new(Site::plain());
        let (reading, snap) = snap_of(&site, &[], true);
        let json = serde_json::to_string(&snap).unwrap().to_lowercase();
        for word in [SESSION, "poesessid", "cookie", "session"] {
            assert!(!json.contains(word), "{word}");
        }
        let book = serde_json::to_string(&TabBook::from_fetch("Standard", "", &reading.fetch, &prices(), 1_000)).unwrap().to_lowercase();
        assert!(!book.contains(SESSION) && !book.contains("poesessid"));
        // Every request carried the session in the Cookie header only, never in the URL.
        assert!(site.seen.lock().unwrap().iter().all(|url| !url.contains(SESSION)));
    }

    #[test]
    fn a_reading_exports_its_priced_items_as_csv() {
        let site = Arc::new(Site::plain());
        let (_, snap) = snap_of(&site, &[], true);
        let csv = snap.to_csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert!(lines[0].starts_with("Name,Base type,Kind,"), "{}", lines[0]);
        assert_eq!(lines.len(), snap.entries().len() + 1, "{csv}");
        // Every row says where the item is.
        let first = &snap.entries()[0];
        assert!(lines[1].starts_with(&csv_field(&first.name)), "{}", lines[1]);
        assert!(lines[1].contains(&snap.place(first)), "{}", lines[1]);
        // A name that looks like a formula is made plain.
        let mut odd = snap.clone();
        odd.snap.items[0].name = "=HYPERLINK(\"x\")".into();
        assert!(odd.to_csv().lines().nth(1).unwrap().starts_with("\"'=HYPERLINK"), "{}", odd.to_csv());
        // A cheap stackable keeps its price, and a guess is told from a thin market.
        let mut cheap = snap.clone();
        let item = &mut cheap.snap.items[0];
        (item.unit_chaos, item.count, item.total_chaos, item.ambiguous, item.confidence) = (0.00412, 3000, 12.36, false, Confidence::Low);
        let row = cheap.to_csv().lines().nth(1).unwrap().to_owned();
        let cells: Vec<&str> = row.split(',').collect();
        assert_eq!(cells.len(), 12, "{row}");
        assert_eq!((cells[5], cells[6], cells[7]), ("3000", "0.00412", "12.36"), "{row}");
        assert_eq!((cells[10], cells[11]), ("", "yes"), "{row}");
        cheap.snap.items[0].ambiguous = true;
        assert!(cheap.to_csv().lines().nth(1).unwrap().ends_with(",yes,"), "{}", cheap.to_csv());
    }

    #[test]
    fn session_ids_are_scrubbed_from_text() {
        let text = format!("HTTP 500: echo POESESSID={SESSION}; path=/ (tab 3)");
        let clean = scrub(&text);
        assert!(!clean.contains(SESSION) && clean.contains("[hidden]") && clean.ends_with("(tab 3)"), "{clean}");
        assert_eq!(scrub("HTTP 404: deadbeef not found"), "HTTP 404: deadbeef not found");
    }

    #[test]
    fn highlight_geometry_comes_from_the_tab_type_and_layout() {
        let site = Arc::new(Site::special());
        let reading = read(&site, &page_account(), &[], false).unwrap_or_else(|e| panic!("{}", e.text));
        let book = TabBook::from_fetch("Standard", "", &reading.fetch, &prices(), 1_000);
        // A quad tab is 24 cells a side, and the frame is as large as the item.
        let quad = reading.fetch.tabs.iter().find(|t| t.is_quad()).expect("the fixture has a quad tab");
        let item = reading.fetch.items.iter().find(|i| i.tab_index == quad.index).expect("an item in the quad tab");
        let cell = book.locate("Standard", &quad.name, Some((item.x + 1, item.y + 1))).unwrap();
        assert_eq!(cell.cells, 24);
        assert_eq!(cell.cell, Some([item.x + 1, item.y + 1, item.w.max(1), item.h.max(1)]));
        // A special tab places its items in slots from the layout the site sent.
        let (index, layout) = reading.fetch.layouts.first().expect("the fixture has a special tab with a layout");
        let special = reading.fetch.tabs.iter().find(|t| t.index == *index).unwrap();
        let slot = layout.slots.first().unwrap();
        let key: u32 = slot.key.parse().unwrap();
        let found = book.locate("standard", &special.name, Some((key + 1, 1))).unwrap();
        let rect = found.slot.expect("a slot rectangle");
        assert!(found.cell.is_none());
        assert!((rect[0] - (slot.x / LAYOUT_SIDE) as f32).abs() < 1e-4 && (rect[1] - (slot.y / LAYOUT_SIDE) as f32).abs() < 1e-4);
        assert!(rect[2] > 0.0 && rect[0] + rect[2] <= 1.01 && rect[1] + rect[3] <= 1.01, "{rect:?}");
        // A slot the layout does not have is said to be unknown rather than guessed.
        let lost = book.locate("Standard", &special.name, Some((9_999, 1))).unwrap();
        assert!(lost.slot.is_none() && lost.note.contains("not known"));
        // What the items are worth is marked where they lie.
        let total: f64 = book.tabs.iter().flat_map(|t| &t.worth).map(|w| f64::from(*w)).sum();
        let valued: f64 = value_items(&reading.fetch.items, &prices()).total_chaos;
        assert!(total > 0.0 && (total - valued).abs() < 0.01 * valued, "{total} of {valued}");
        for t in &book.tabs {
            let m = book.marks("standard", t.tab.index, 0.0).unwrap();
            assert!(m.marks.is_sorted_by(|a, b| a.1 >= b.1), "most valuable first");
            assert!(m.marks.iter().all(|(place, worth)| *worth > 0.0 && (place.cell.is_some() || place.slot.is_some())));
            assert_eq!(book.marks("Standard", t.tab.index, f64::INFINITY).unwrap().marks, []);
        }
        assert!(book.marks("Hardcore", quad.index, 0.0).is_none() && book.marks("Standard", 9_999, 0.0).is_none());
        // A file from before worths were kept still frames requests, and marks nothing.
        let mut old = serde_json::to_value(&book).unwrap();
        for t in old["tabs"].as_array_mut().unwrap() {
            t.as_object_mut().unwrap().remove("worth");
        }
        let old: TabBook = serde_json::from_value(old).unwrap();
        assert!(old.locate("Standard", &quad.name, Some((item.x + 1, item.y + 1))).is_some());
        assert_eq!(old.marks("Standard", quad.index, 0.0).unwrap().count, 0);
        // Unknown tabs and other leagues are left to the caller.
        assert!(book.locate("Standard", "No Such Tab", Some((1, 1))).is_none());
        assert!(book.locate("Hardcore", &quad.name, Some((1, 1))).is_none());
    }

    #[test]
    fn tab_layouts_belong_to_one_account_and_keep_their_own_age() {
        let site = Arc::new(Site::special());
        let reading = read(&site, &page_account(), &[], false).unwrap_or_else(|e| panic!("{}", e.text));
        let first = TabBook::from_fetch("Standard", "First#0001", &reading.fetch, &prices(), 1_000);
        assert!(first.belongs_to("first#0001") && first.belongs_to("") && !first.belongs_to("Second#0002"));
        // A later reading of only some tabs keeps the others, with the time they were read.
        let tab = first.tabs[0].tab.index;
        let mut later = TabBook::from_fetch("Standard", "First#0001", &reading.fetch, &prices(), 5_000);
        let fetched: Vec<u32> = later.tabs.iter().map(|t| t.tab.index).filter(|i| *i != tab).collect();
        later.merge_older(&first, &fetched);
        assert_eq!(later.marks("Standard", tab, 0.0).unwrap().read_at, 1_000);
        assert!(later.tabs.iter().filter(|t| t.tab.index != tab).all(|t| t.read_at == 5_000));
        // Another account's tabs are not carried over.
        let mut other = TabBook::from_fetch("Standard", "Second#0002", &reading.fetch, &prices(), 5_000);
        other.merge_older(&first, &fetched);
        assert_eq!(other.marks("Standard", tab, 0.0).unwrap().read_at, 5_000);
    }
}
