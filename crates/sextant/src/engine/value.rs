//! Why an item is worth what the panel says: how the number was arrived at and how far it can be
//! trusted, which rows of the search matter most, and the test that asks the market what each
//! of them is worth by searching again without it.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use serde_json::Value;
use sextant_core::query::{ListingStatus, StatFilter, StatGroup, StatGroupKind, StatSource};
use sextant_core::{ParsedItem, PriceQuery, Rarity, range_importance, stat_importance};
use sextant_net::{NetError, Rates, TradeClient};

use super::listing::{Ask, Summary, summarize_asks};
use super::price::{Body, Check, Done, Found, Results, run_search, spawn};
use super::tools::count;
use super::{Engine, translate};
use crate::bus::Msg;
use crate::ui::model::*;

/// How many rows a market test tries. Each is a search of its own, and the trade site allows
/// thirty of those in five minutes.
const TEST_ROWS: usize = 5;
/// A test compares the cheapest this many listings of each search.
const TEST_LISTINGS: usize = 10;
/// Searches a test leaves free for pricing the next item.
const KEEP_FREE: u32 = 3;
/// Fewer prices than this and the search is widened to have something to compare with.
const THIN: usize = 5;

/// A row of the search that can be left out to see what it is worth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Index into the query's stats.
    Stat(usize),
    /// Id of a number filter (`pdps`, `links`…).
    Range(String),
}

/// What the market asks without one of the rows.
#[derive(Clone, Debug)]
pub struct Tested {
    pub part: Part,
    pub label: String,
    pub price: Option<Money>,
    pub total: u64,
    /// How much of the price goes with the row (0–1), when both prices are known.
    pub drop: Option<f64>,
}

/// A market test of the open check: running, finished or not started.
#[derive(Default)]
pub struct Test {
    /// Dropped with the check or when the search changes, which stops the worker.
    alive: Option<Arc<()>>,
    pub parts: Vec<(Part, String)>,
    pub baseline: Option<Money>,
    pub done: Vec<Tested>,
    pub running: bool,
    note: String,
}

impl Test {
    /// Stops a test still running, keeping what it measured so far.
    pub(super) fn interrupt(&mut self) {
        if self.running {
            self.alive = None;
            self.running = false;
            self.note = "Stopped when you switched games. Test again for the rest.".into();
        }
    }
}

// ---- which rows matter ------------------------------------------------------------------------

/// The trade text of a stat with the item's own numbers in it.
fn filled(s: &StatFilter) -> String {
    let mut values = if s.values.is_empty() { s.value.into_iter().collect::<Vec<_>>() } else { s.values.clone() }.into_iter();
    let mut out = String::new();
    for ch in s.text.replace('\n', " · ").chars() {
        match (ch, if ch == '#' { values.next() } else { None }) {
            ('#', Some(v)) => out.push_str(&fmt_amount(v)),
            _ => out.push(ch),
        }
    }
    out
}

/// The part of a stat id that is the same whichever way an item got the stat.
fn stat_key(id: &str) -> &str {
    id.split_once('.').map_or(id, |(_, k)| k)
}

/// How many of the loaded listings have a stat: (with it, all). `None` when too few are loaded
/// to tell or the trade site did not say what they have.
fn seen_on(r: &Results, s: &StatFilter) -> Option<(usize, usize)> {
    let listings: Vec<_> = r.listings.iter().filter(|l| !l.gone && l.price.is_some() && l.item.mods.iter().any(|m| m.stat_id.is_some())).collect();
    if listings.len() < 8 {
        return None;
    }
    let wanted = |id: &str| std::iter::once(&s.id).chain(&s.alt_ids).any(|x| stat_key(x) == stat_key(id));
    Some((listings.iter().filter(|l| l.item.mods.iter().any(|m| m.stat_id.as_deref().is_some_and(wanted))).count(), listings.len()))
}

/// A row with how much it is likely to matter.
struct Row {
    part: Part,
    label: String,
    enabled: bool,
    score: f64,
    mark: Mark,
    /// It is not part of the search, few of the listings have it, and buyers want it.
    missed: bool,
}

/// What the test found about a row, as a mark.
fn measured(t: &Tested, baseline: &Money) -> Option<Mark> {
    let (drop, price) = (t.drop?, t.price.as_ref()?);
    let level = if drop >= 0.4 {
        3
    } else if drop >= 0.15 {
        2
    } else if drop >= 0.05 {
        1
    } else {
        0
    };
    let money = |m: &Money| format!("{} {}", fmt_amount(m.amount), currency_short(&m.currency));
    let why = if drop >= 0.05 {
        format!("Tested: without it, items like this go for ≈ {} instead of {}", money(price), money(baseline))
    } else if drop <= -0.05 {
        // Items without it are dearer: something else they have sells, not this.
        format!("Tested: without it, items like this go for more (≈ {} instead of {}), so it adds nothing to the price", money(price), money(baseline))
    } else {
        format!("Tested: the price is about the same without it (≈ {})", money(price))
    };
    Some(Mark { level, why, measured: true })
}

/// Every row of the open check's search, in the order the panel lists them: stats, then ranges.
fn rows(c: &Check) -> (Vec<Row>, Vec<Row>) {
    let tested = |part: &Part| {
        let baseline = c.test.baseline.as_ref()?;
        c.test.done.iter().find(|t| t.part == *part).and_then(|t| measured(t, baseline))
    };
    let stats = c
        .query
        .stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let part = Part::Stat(i);
            let guess = stat_importance(&c.item, &c.query, i);
            let mut mark = Mark { level: guess.level(), why: guess.why.clone(), measured: false };
            let mut score = guess.score;
            let mut missed = false;
            // What the cheap listings lack and this item has is what makes it worth more.
            if !s.enabled
                && mark.level >= 2
                && c.item.rarity != Rarity::Unique
                && matches!(s.source, StatSource::Modifier(_))
                && let Some((have, of)) = c.results.as_ref().filter(|r| !r.bulk).and_then(|r| seen_on(r, s))
                && have * 4 <= of
            {
                missed = true;
                score = score.max(0.6);
                let why = if have == 0 {
                    format!("None of the {of} listings have this. Tick it to compare with listings that do.")
                } else {
                    format!("Only {have} of the {of} listings have this. Tick it to compare with those that do.")
                };
                mark = Mark { level: 3, why, measured: false };
            }
            let mark = tested(&part).unwrap_or(mark);
            Row { part, label: filled(s), enabled: s.enabled && s.searchable, score, mark, missed }
        })
        .collect();
    let fields = translate::range_fields(&c.query.filters);
    let ranges = c
        .view
        .ranges
        .iter()
        .map(|r| {
            let now = fields.iter().find(|(id, _, _)| *id == r.id).map(|(_, _, x)| *x).unwrap_or_default();
            let part = Part::Range(r.id.clone());
            let guess = range_importance(&c.item, &r.id, &now);
            let mark = tested(&part).unwrap_or_else(|| Mark { level: guess.level(), why: guess.why.clone(), measured: false });
            let label = match now.min.or(now.max) {
                Some(v) => format!("{} {}", r.label, fmt_amount(v)),
                None => r.label.clone(),
            };
            Row { part, label, enabled: now.enabled, score: guess.score, mark, missed: false }
        })
        .collect();
    (stats, ranges)
}

/// Quick searches tick what is known to set the price, also where the item's text names no tier
/// to go by (a plain copy does not), and leave out top rolls nobody pays for: asking for those
/// too finds only the odd dreamer's listing.
pub(super) fn tick_key_rows(item: &ParsedItem, q: &mut PriceQuery) {
    if !matches!(item.rarity, Rarity::Rare | Rarity::Magic) || item.flags.unidentified {
        return;
    }
    let key: Vec<usize> = (0..q.stats.len()).filter(|i| matches!(q.stats[*i].source, StatSource::Modifier(_)) && !q.stats[*i].enabled && stat_importance(item, q, *i).level() >= 3).collect();
    for i in key {
        q.stats[i].enabled = true;
    }
    let idle: Vec<usize> = (0..q.stats.len()).filter(|i| matches!(q.stats[*i].source, StatSource::Modifier(_)) && q.stats[*i].enabled && stat_importance(item, q, *i).level() == 0).collect();
    for i in idle {
        q.stats[i].enabled = false;
    }
}

// ---- how the number came about -------------------------------------------------------------------

/// How far the trade estimate can be trusted, and why. The first reason is the main one.
fn certainty(c: &Check, r: &Results, missed: &[&Row]) -> (Option<Certainty>, Vec<String>) {
    let Some(s) = &r.summary else {
        let why = if r.total == 0 { "Nothing like it is listed right now, so the market has no price for it. Untick the least important box and search again." } else { "None of the listings has a price that can be compared." };
        return (None, vec![why.into()]);
    };
    // Worst first; each reason holds the estimate down to its own level.
    let mut found: Vec<(Certainty, String)> = Vec::new();
    if let Some((m, total)) = &c.similar {
        let items = count(*total as usize, "item", "items");
        let verb = if *total == 1 { "goes" } else { "go" };
        found.push((Certainty::Low, format!("{items} a little worse than yours {verb} from ≈ {} {}. Trust that over the few listings of your exact item.", fmt_amount(m.amount), currency_short(&m.currency))));
    }
    if s.sample < 3 {
        found.push((Certainty::Low, format!("There {} to go by.", if s.sample == 1 { "is only 1 price".to_owned() } else { format!("are only {} prices", s.sample) })));
    } else if s.sample < 8 && !r.bulk {
        found.push((Certainty::Medium, format!("There are only {} prices to go by.", s.sample)));
    }
    if r.search.inexact {
        found.push((Certainty::Low, "The trade site relaxed the search, so some listings are not like yours.".into()));
    }
    if let Some(row) = missed.first() {
        found.push((Certainty::Medium, format!("Few of the listings have “{}”, which yours has. Tick it for a closer price.", row.label)));
    }
    if c.item.rarity.is_gear() && c.item.rarity != Rarity::Unique && r.total >= 1000 {
        found.push((Certainty::Medium, "Over a thousand listings match, so this is the price of the cheapest of them. Tick what makes yours better.".into()));
    }
    let (low, high) = s.cheap_range;
    if s.sample >= 3 && low > 0.0 {
        let spread = high / low;
        let cur = currency_short(&s.median.currency);
        let text = || format!("Sellers disagree: even the cheaper half asks from {} to {} {cur}.", fmt_amount(low), fmt_amount(high));
        if spread >= 3.0 {
            found.push((Certainty::Low, text()));
        } else if spread >= 1.8 {
            found.push((Certainty::Medium, text()));
        }
    }
    if let Some(n) = &s.note {
        found.push((Certainty::Medium, format!("{n}.")));
    }
    found.sort_by_key(|(level, _)| *level); // Stable: the order above holds within a level.
    match found.first() {
        Some((level, _)) => (Some(*level), found.into_iter().map(|(_, t)| t).collect()),
        None => (Some(Certainty::High), vec![format!("{} close together.", count(s.sample, "price", "prices"))]),
    }
}

/// The trade estimate, worked out in sentences.
fn how(c: &Check, r: &Results, ticked: usize) -> Vec<String> {
    let mut out = Vec::new();
    if r.bulk {
        out.push("The bulk exchange: what sellers ask for one, cheapest first.".into());
    } else {
        let who = match c.query.status {
            ListingStatus::Available => "sold by instant buyout or by sellers who are online",
            ListingStatus::Securable => "sold by instant buyout",
            ListingStatus::OnlineLeague | ListingStatus::Online => "whose sellers are online to trade in person",
            ListingStatus::Any => "including those of sellers who are offline",
        };
        let what = if c.query.use_name { c.query.name.as_deref().or(c.query.base_type.as_deref()) } else { c.query.base_type.as_deref().filter(|_| c.query.use_base_type) };
        let what = what.map(|w| format!(" for {w}")).unwrap_or_default();
        let boxes = if ticked == 0 { String::new() } else { format!(" with {}", count(ticked, "ticked filter", "ticked filters")) };
        out.push(format!("Searched the trade site{what}{boxes}, listings {who}."));
        let total = if r.total >= 10_000 { "10,000 or more".to_owned() } else { r.total.to_string() };
        out.push(match r.total {
            1 => "1 listing matches.".to_owned(),
            n if n <= r.listings.len() as u64 => format!("{total} listings match."),
            _ if r.listings.len() == 1 => format!("{total} listings match. The cheapest listing was sampled."),
            _ => format!("{total} listings match. The cheapest {} were sampled.", r.listings.len()),
        });
    }
    let Some(s) = &r.summary else { return out };
    let cur = currency_short(&s.median.currency);
    let mut shown: Vec<String> = s.prices.iter().take(10).map(|v| fmt_amount(*v)).collect();
    if s.prices.len() > 10 {
        shown.push("…".into());
    }
    out.push(format!("Prices counted: {} {cur}.", shown.join(", ")));
    out.push(match s.cheap {
        1 => "There is only one, so that is the estimate.".to_owned(),
        n => format!("The estimate is the middle of the cheapest {n}, since buyers start from the bottom."),
    });
    if !s.dropped.is_empty() {
        out.push(format!("Left out: {}.", s.dropped.join(", ")));
    }
    if s.converted > 0 {
        out.push(format!("{} converted to {cur} at poe.ninja's rates.", count(s.converted, "price in another currency was", "prices in other currencies were")));
    }
    out
}

/// Everything the panel says about where the price comes from.
pub(super) fn value_view(c: &Check) -> ValueView {
    let (stats, ranges) = rows(c);
    let missed: Vec<&Row> = stats.iter().filter(|r| r.missed && !r.mark.measured).collect();
    let ticked = stats.iter().chain(&ranges).filter(|r| r.enabled).count();
    let (certainty, reasons, how) = match &c.results {
        Some(r) => {
            let (level, why) = certainty(c, r, &missed);
            (level, why, how(c, r, ticked))
        }
        None => (None, Vec::new(), Vec::new()),
    };
    let drivers: Vec<Driver> = if c.test.done.is_empty() {
        let mut all: Vec<&Row> = stats.iter().chain(&ranges).filter(|r| r.mark.level >= 2).collect();
        all.sort_by(|a, b| b.score.total_cmp(&a.score));
        all.iter().take(6).map(|r| Driver { label: r.label.clone(), share: r.score as f32, note: if r.enabled { String::new() } else { "not ticked".into() }, why: r.mark.why.clone() }).collect()
    } else {
        let mut all: Vec<&Tested> = c.test.done.iter().collect();
        all.sort_by(|a, b| b.drop.unwrap_or(-1.0).total_cmp(&a.drop.unwrap_or(-1.0)));
        all.iter()
            .map(|t| {
                let drop = t.drop.unwrap_or(0.0).max(0.0);
                let without = t.price.as_ref().map(|m| format!("≈ {} {}", fmt_amount(m.amount), currency_short(&m.currency)));
                let note = match (&without, t.drop) {
                    (Some(w), Some(d)) if d >= 0.05 => format!("−{:.0}% · {w} without", d * 100.0),
                    (Some(w), Some(d)) if d <= -0.05 => format!("+{:.0}% · {w} without", -d * 100.0),
                    (Some(_), Some(_)) => "no difference".into(),
                    (Some(w), None) => format!("{w} without"),
                    (None, _) => "no prices without".into(),
                };
                Driver { label: t.label.clone(), share: drop as f32, note, why: format!("{} without it", count(t.total as usize, "listing matches", "listings match")) }
            })
            .collect()
    };
    let test = TestView {
        possible: !c.query.is_exchange() && stats.iter().chain(&ranges).any(|r| r.enabled),
        progress: c.test.running.then_some((c.test.done.len(), c.test.parts.len())),
        measured: !c.test.done.is_empty(),
        note: c.test.note.clone(),
    };
    ValueView { stats: stats.into_iter().map(|r| r.mark).collect(), ranges: ranges.into_iter().map(|r| r.mark).collect(), certainty, reasons, how, drivers, test }
}

// ---- searching again ------------------------------------------------------------------------------

/// The search without one of its rows.
pub(super) fn without(q: &PriceQuery, part: &Part) -> PriceQuery {
    let mut q = q.clone();
    match part {
        Part::Stat(i) => {
            if let Some(s) = q.stats.get_mut(*i) {
                s.enabled = false;
            }
        }
        Part::Range(id) => translate::set_range(&mut q.filters, id, Default::default()),
    }
    q
}

/// A slightly worse roll.
fn loosen(v: f64) -> f64 {
    (if v >= 0.0 { v * 0.85 } else { v / 0.85 } * 10.0).floor() / 10.0
}

/// A search for items a little worse than this one: any one ticked stat may be missing, and the
/// numbers may be lower. `None` when there is nothing to give way on.
pub(super) fn widen(q: &PriceQuery) -> Option<PriceQuery> {
    if q.stat_groups.len() > 1 {
        return None; // The user built something of their own.
    }
    let mut w = q.clone();
    let mut n = 0;
    for s in w.stats.iter_mut().filter(|s| s.enabled && s.searchable) {
        s.group = 1;
        s.min = s.min.map(loosen);
        n += 1;
    }
    if n < 2 {
        return None;
    }
    if w.stat_groups.is_empty() {
        w.stat_groups.push(StatGroup::new(StatGroupKind::And));
    }
    w.stat_groups.push(StatGroup { min: Some(f64::from(n - 1)), ..StatGroup::new(StatGroupKind::Count) });
    for (id, _, mut r) in translate::range_fields(&q.filters) {
        if r.enabled && matches!(id, "dps" | "pdps" | "edps" | "armour" | "evasion" | "es" | "ward" | "block" | "spirit") {
            r.min = r.min.map(loosen);
            translate::set_range(&mut w.filters, id, r);
        }
    }
    Some(w)
}

/// Too few prices, or a handful that agree on nothing.
fn thin(s: &Summary) -> bool {
    s.sample < THIN || (s.sample < 8 && s.cheap_range.1 >= s.cheap_range.0 * 3.0)
}

/// What the listings of a search ask.
pub(super) fn asks(listings: &[sextant_net::Listing], now: i64) -> Vec<Ask> {
    listings
        .iter()
        // A listing that is gone is no longer part of the market.
        .filter(|l| !l.gone)
        .filter_map(|l| {
            let p = l.price.as_ref()?;
            let age = l.indexed.as_deref().and_then(super::listing::parse_iso).map(|t| now - t);
            Some(Ask { money: Money { amount: p.amount, currency: p.currency.clone() }, seller: l.account.clone(), age, instant: l.instant_buyout })
        })
        .collect()
}

/// Waits until a search can be made and still leave room for the user's own. False when that
/// would take too long or nobody is waiting for the answer any more.
pub(super) fn wait_for_room(client: &TradeClient, alive: &Weak<()>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if alive.strong_count() == 0 {
            return false;
        }
        let tight = client.limiter().snapshot().iter().filter(|p| p.policy.contains("search") || p.policy.contains("fetch")).any(|p| p.blocked_for.is_some_and(|d| !d.is_zero()) || p.windows.iter().any(|w| w.used + KEEP_FREE > w.rule.max_hits));
        if !tight {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

impl Engine {
    /// Sends the panel what is known about the open check's price.
    pub(super) fn push_value(&self) {
        let Some(c) = &self.check else { return };
        let (view, generation) = (value_view(c), c.generation);
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.value = view;
            }
        });
    }

    /// The button that asks the market which rows the price comes from.
    pub(super) fn test_value(&mut self, generation: u64, edits: QueryEdits) {
        match self.apply_check_edits(generation, &edits) {
            Ok(()) => {}
            Err(e) if e.is_empty() => return,
            Err(e) => return self.set_status(false, generation, SearchStatus::Error(e)),
        }
        let league = self.check.as_ref().map(|c| self.league(c.game)).unwrap_or_default();
        let Some(c) = self.check.as_mut() else { return };
        if c.query.is_exchange() {
            return;
        }
        // The rows are compared with what the whole search costs, so that has to be on screen,
        // searched in the league played now.
        let current = Some(c.query.to_trade_json());
        if c.results.as_ref().is_some_and(|r| r.body == current && r.league == league) {
            self.start_test();
        } else {
            c.test_pending = true;
            self.run_check_search(false);
        }
    }

    pub(super) fn start_test(&mut self) {
        let Some(game) = self.check.as_ref().map(|c| c.game) else { return };
        let (prices, client, bus) = (self.g(game).prices.clone(), self.g(game).client.clone(), self.bus.clone());
        let Some(c) = self.check.as_mut() else { return };
        c.test_pending = false;
        c.test = Test::default();
        let (stats, ranges) = rows(c);
        let mut ticked: Vec<Row> = stats.into_iter().chain(ranges).filter(|r| r.enabled).collect();
        ticked.sort_by(|a, b| b.score.total_cmp(&a.score));
        ticked.truncate(TEST_ROWS);
        let Some(r) = c.results.as_ref() else { return };
        if ticked.is_empty() {
            c.test.note = "Tick at least one box to test.".into();
            return self.push_value();
        }
        let rates = prices.as_ref().map(|p| &p.rates);
        let first = r.listings.iter().take(TEST_LISTINGS).cloned().collect::<Vec<_>>();
        c.test.baseline = summarize_asks(&asks(&first, super::price::unix_now()), rates).map(|s| s.median);
        c.test.running = true;
        c.test.parts = ticked.into_iter().map(|r| (r.part, r.label)).collect();
        let alive = Arc::new(());
        let weak = Arc::downgrade(&alive);
        c.test.alive = Some(alive);
        let bodies: Vec<Value> = c.test.parts.iter().map(|(p, _)| without(&c.query, p).to_trade_json()).collect();
        let league = c.league.clone();
        spawn("value-test", move || {
            for (index, body) in bodies.into_iter().enumerate() {
                let result = if wait_for_room(&client, &weak) {
                    run_search(&client, &league, &Body::Search(body), TEST_LISTINGS).map(Some)
                } else {
                    Ok(None)
                };
                let more = matches!(result, Ok(Some(_)));
                bus.post(Msg::Done(Done::Tested { alive: weak.clone(), index, result }));
                if !more {
                    break;
                }
            }
        });
        self.push_value();
    }

    /// One search of a market test came back; `None` when there was no room for it.
    pub(super) fn on_tested(&mut self, alive: Weak<()>, index: usize, result: Result<Option<Found>, NetError>) {
        let same = |c: &Check| alive.upgrade().zip(c.test.alive.clone()).is_some_and(|(a, b)| Arc::ptr_eq(&a, &b));
        let Some(game) = self.check.as_ref().filter(|c| same(c)).map(|c| c.game) else { return };
        let prices = self.g(game).prices.clone();
        let error = result.as_ref().err().map(|e| self.net_text(e));
        let Some(c) = self.check.as_mut() else { return };
        match result {
            Ok(Some(found)) => {
                let rates: Option<&Rates> = prices.as_ref().map(|p| &p.rates);
                let price = summarize_asks(&asks(&found.listings, super::price::unix_now()), rates).map(|s| s.median);
                let drop = price.as_ref().zip(c.test.baseline.as_ref()).and_then(|(p, b)| {
                    let p = if p.currency == b.currency { p.amount } else { rates?.convert(p.amount, &p.currency, &b.currency)? };
                    (b.amount > 0.0).then(|| 1.0 - p / b.amount)
                });
                if let Some((part, label)) = c.test.parts.get(index).cloned() {
                    c.test.done.push(Tested { part, label, price, total: found.search.total, drop });
                }
                c.test.running = c.test.done.len() < c.test.parts.len();
            }
            Ok(None) => {
                c.test.running = false;
                c.test.note = "Stopped here to stay within the trade site's request limit. Try again in a few minutes for the rest.".into();
            }
            Err(e) => {
                c.test.running = false;
                c.test.note = format!("Stopped early: {}", error.unwrap_or_default());
                if matches!(e, NetError::SessionExpired) {
                    self.session_refused();
                }
            }
        }
        self.push_value();
    }

    /// Next to nothing matches the whole search: look for items a little worse, whose price is a
    /// floor for this one's.
    pub(super) fn look_for_similar(&mut self) {
        let Some(c) = &self.check else { return };
        // With more of its own listings to load, the search has something better to go by.
        let Some(r) = c.results.as_ref().filter(|r| !r.bulk && r.fetched >= r.search.result.len() && r.summary.as_ref().is_none_or(thin)) else { return };
        if !c.item.rarity.is_gear() || c.item.rarity == Rarity::Unique {
            return;
        }
        let (Some(wide), Some(of)) = (widen(&c.query), r.body.clone()) else { return };
        let (generation, league) = (c.generation, c.league.clone());
        let (client, bus) = (self.g(c.game).client.clone(), self.bus.clone());
        spawn("similar", move || match run_search(&client, &league, &Body::Search(wide.to_trade_json()), TEST_LISTINGS) {
            Ok(found) => bus.post(Msg::Done(Done::Similar { generation, of, found })),
            // An extra: the search itself already said what is wrong, if anything is.
            Err(e) => crate::status::log(&format!("looking for similar items failed: {e}")),
        });
    }

    pub(super) fn on_similar(&mut self, generation: u64, of: &Value, found: &Found) {
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation && c.results.as_ref().is_some_and(|r| r.body.as_ref() == Some(of))) else { return };
        let rates = self.g(c.game).prices.as_ref().map(|p| &p.rates);
        // Only worth saying when it found more than the search itself did.
        let had = c.results.as_ref().and_then(|r| r.summary.as_ref()).map_or(0, |x| x.sample);
        let similar = summarize_asks(&asks(&found.listings, super::price::unix_now()), rates).filter(|s| s.sample > had).map(|s| (s.median, found.search.total));
        if let Some(o) = self.check.as_mut().and_then(|c| c.results.as_mut()).and_then(|r| r.origin.as_mut()) {
            o.similar = Some(similar.clone());
        }
        if let Some(similar) = similar {
            self.show_similar(similar);
        }
    }

    pub(super) fn show_similar(&mut self, (median, total): (Money, u64)) {
        let Some(c) = self.check.as_mut() else { return };
        c.similar = Some((median.clone(), total));
        let generation = c.generation;
        let e = Estimate {
            source: SIMILAR.into(),
            value: format!("from {} {}", fmt_amount(median.amount), currency_short(&median.currency)),
            detail: format!("{} a little worse than yours", count(total as usize, "listing", "listings")),
            tone: Tone::Info,
            notes: vec!["One of the ticked stats may be missing and the rolls up to 15% lower, so yours should be worth at least this.".into()],
            ..Estimate::default()
        };
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                super::price::upsert(&mut s.estimates, e);
            }
        });
        self.push_value();
    }
}

/// The estimate card of [`Engine::look_for_similar`].
pub(super) const SIMILAR: &str = "Similar items";
