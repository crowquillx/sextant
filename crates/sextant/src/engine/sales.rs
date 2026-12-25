//! Merchant sales, for both games.
//!
//! The trade site only lists a merchant's most recent sales, so what it returns is merged
//! into a log kept on this computer (owner-only, like every file that describes the account):
//! one log per game, league and account. The site is asked when the Sales tab is opened and,
//! if the settings say so, on a timer while the game runs; a new sale then shows a toast and
//! plays a sound.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sextant_core::Game;
use sextant_net::merchant::{MERCHANT_MIN_POLL, MerchantClient, Sale, SaleLog};
use sextant_net::{NetError, Rates};

use super::price::{Done, spawn};
use super::stash::{net_text, scrub};
use super::{Engine, Msg};
use crate::config::Config;
use crate::ui::model::*;
use crate::ui::settings::Sound;

const SALE_ROWS: usize = 150;
/// Days on the income chart.
const CHART_DAYS: usize = 30;
/// The periods the Sales tab adds up, in calendar days ending today, like the chart's days.
pub const WINDOWS: [(&str, Option<u64>); 4] = [("Today", Some(1)), ("7 days", Some(7)), ("30 days", Some(30)), ("All", None)];

/// One log file, open.
struct Book {
    game: Game,
    league: String,
    account: String,
    path: PathBuf,
    log: SaleLog,
    /// Whether the log may hold something its file does not.
    unsaved: bool,
    /// Something about the file the player should know (it belongs to another account…).
    note: String,
}

#[derive(Default)]
struct PerGame {
    loading: bool,
    error: String,
    /// When the site was last asked, and when it last answered.
    asked: Option<Instant>,
    read_at: Option<u64>,
    /// The timer does not ask before this (the site's budget, or an error to back off from).
    not_before: Option<Instant>,
    /// The league has ended: the site keeps no sales for it, so the timer stops asking.
    ended: Option<String>,
    paused: String,
}

#[derive(Default)]
pub struct SalesState {
    books: Vec<Book>,
    query: (usize, String),
    per: [PerGame; 2],
    /// Where the last export went (or why it failed), and whether it failed.
    export: (String, bool),
}

impl SalesState {
    /// The error each game's page shows.
    pub(super) fn errors_mut(&mut self) -> impl Iterator<Item = &mut String> {
        self.per.iter_mut().map(|p| &mut p.error)
    }
}

/// Why sales could not be read.
pub struct SalesError {
    pub text: String,
    pub expired: bool,
    /// The league has ended.
    pub ended: bool,
    /// How long the site (or the local budget for it) asks us to wait.
    pub wait: Option<Duration>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub(super) fn slug(text: &str) -> String {
    text.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect()
}

/// The log's file. The first account seen in a league uses the plain name (which is also the
/// name earlier versions used); another account gets a file of its own.
fn log_path(game: Game, league: &str, account: Option<&str>) -> PathBuf {
    let game = if game == Game::Poe2 { "poe2" } else { "poe1" };
    let name = match account {
        Some(a) => format!("sales-{game}-{}-{}.json", slug(league), slug(a)),
        None => format!("sales-{game}-{}.json", slug(league)),
    };
    Config::state_dir().join(name)
}

fn open_book(game: Game, league: &str, account: &str) -> Book {
    let read = |path: &PathBuf| crate::store::load_with(path, "Sale log", |s| SaleLog::from_json(s).map_err(|e| e.to_string()));
    let mut path = log_path(game, league, None);
    let mut log: SaleLog = read(&path);
    let mut note = String::new();
    if !account.is_empty() && !log.set_account(account) {
        // Two people's sales are never mixed: this account gets its own file.
        let owner = log.account().unwrap_or_default().to_owned();
        path = log_path(game, league, Some(account));
        log = read(&path);
        if !log.set_account(account) {
            // A file under this account's name that says it is someone else's: start afresh
            // in memory and leave the file for the player to look at.
            if let Some(aside) = crate::store::quarantine(&path) {
                crate::status::warn("sales.log", "Merchant sales", format!("A sale log named for {account} belonged to another account and was moved aside to {}.", aside.display()), "");
            }
            log = SaleLog::new();
            log.set_account(account);
        }
        note = format!("The first sale log kept here for {league} belongs to the account {owner}; the sales of {account} are kept in a log of their own.");
    }
    Book { game, league: league.to_owned(), account: account.to_owned(), path, log, unsaved: true, note }
}

impl Book {
    /// Adds what the site answered; returns the ids of the sales that are new.
    fn add(&mut self, sales: Vec<Sale>) -> Vec<String> {
        let merged = self.log.merge_added(sales);
        self.unsaved |= merged.changed();
        merged.added
    }

    /// See [`SaleLog::keep_rates`]. Says whether any sale changed.
    fn keep_rates(&mut self, rates: &Rates, at: u64, currency: &str) -> bool {
        let changed = self.log.keep_rates(rates, at, currency) > 0;
        self.unsaved |= changed;
        changed
    }

    /// Writes the log, unless its file holds all of it already: the site is asked every few
    /// minutes and mostly answers with the same sales, while the file grows to 26 MB.
    fn store(&mut self) -> Result<(), String> {
        if !self.unsaved && self.path.exists() {
            return Ok(());
        }
        let json = self.log.to_json().map_err(|e| e.to_string())?;
        crate::store::save_bytes(&self.path, json.as_bytes(), true).map_err(|e| e.to_string())?;
        self.unsaved = false;
        Ok(())
    }
}

pub fn ago(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        86_400..=172_799 => "yesterday".into(),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// `2026-03-09 14:05` of a Unix time shifted by `offset` seconds.
pub fn stamp(secs: u64, offset: i64) -> String {
    let t = (secs as i64 + offset).max(0);
    let (days, rest) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    // Days since 1970-01-01 to a civil date (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}", rest / 3600, (rest % 3600) / 60)
}

/// The offset from UTC sales are shown in: the one set in the settings, or this computer's time
/// zone as it was at each moment, so a sale from before a change to or from summer time keeps
/// its own day and hour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UtcOffset {
    Fixed(i64),
    Local,
}

impl UtcOffset {
    /// The offset at a Unix time, in seconds.
    pub fn at(self, secs: u64) -> i64 {
        match self {
            Self::Fixed(o) => o,
            Self::Local => crate::os::local_utc_offset_at(secs as i64).unwrap_or(0),
        }
    }
}

/// When the last `days` calendar days began (today counts as one), as a Unix time.
fn window_start(now: u64, days: u64, offset: UtcOffset) -> u64 {
    let off = offset.at(now);
    let today = (now as i64 + off).div_euclid(86_400);
    let start = (today - days.max(1) as i64 + 1) * 86_400;
    // Midnight then may have had another offset than now (summer time).
    (start - offset.at((start - off).max(0) as u64)).max(0) as u64
}

fn offset_text(offset: i64) -> String {
    if offset == 0 {
        return "UTC".to_owned();
    }
    let m = offset.abs() / 60;
    format!("UTC{}{}:{:02}", if offset < 0 { '−' } else { '+' }, m / 60, m % 60)
}

fn rarity_of(s: &Sale) -> Rarity {
    match s.rarity.as_str() {
        "Magic" => Rarity::Magic,
        "Rare" => Rarity::Rare,
        "Unique" | "Relic" | "Foil" => Rarity::Unique,
        "Gem" => Rarity::Gem,
        "Currency" => Rarity::Currency,
        "Divination Card" | "DivinationCard" | "Card" => Rarity::Card,
        "Quest" => Rarity::Quest,
        _ => Rarity::Normal,
    }
}

fn plain(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn row(s: &Sale, now: u64, offset: UtcOffset) -> SaleRow {
    let offset = offset.at(s.sold_at);
    let mut detail = Vec::new();
    if let Some(n) = s.stack_size.filter(|n| *n > 1) {
        detail.push(format!("×{n}"));
    }
    if !s.rarity.is_empty() && s.rarity != "Currency" && s.rarity != "Normal" {
        detail.push(s.rarity.clone());
    }
    if !s.base_type.is_empty() && s.base_type != s.display_name() {
        detail.push(s.base_type.clone());
    }
    if s.corrupted() {
        detail.push("corrupted".to_owned());
    }
    if let Some(b) = &s.buyer {
        detail.push(format!("to {b}"));
    }
    let mut facts: Vec<(String, String)> = vec![("Sold".to_owned(), format!("{} ({})", stamp(s.sold_at, offset), offset_text(offset)))];
    if let Some(l) = &s.league {
        facts.push(("League".to_owned(), l.clone()));
    }
    if let Some(l) = s.ilvl {
        facts.push(("Item level".to_owned(), l.to_string()));
    }
    if let Some(q) = s.quality() {
        facts.push(("Quality".to_owned(), format!("{q}%")));
    }
    let sockets = s.sockets();
    if !sockets.is_empty() {
        facts.push(("Sockets".to_owned(), sockets));
    }
    if let Some(n) = s.stack_size {
        facts.push(("Stack".to_owned(), n.to_string()));
    }
    if let Some(n) = s.note.as_deref().filter(|n| !n.is_empty()) {
        facts.push(("Listing note".to_owned(), n.to_owned()));
    }
    if let Some(b) = &s.buyer {
        facts.push(("Buyer".to_owned(), b.clone()));
    }
    if !s.has_item {
        facts.push(("Item".to_owned(), "The trade site has not attached item details yet; a later refresh will fill them in.".to_owned()));
    }
    // Whatever else the site sent about the sale, under the names it used.
    facts.extend(s.extra.iter().map(|(k, v)| (k.clone(), plain(v))));
    SaleRow {
        id: s.id.clone(),
        item: if s.item_name.is_empty() && s.base_type.is_empty() { "Unnamed item (details pending)".to_owned() } else { s.display_name().to_owned() },
        detail: detail.join(" · "),
        price: (s.price_amount > 0.0).then(|| Money { amount: s.price_amount, currency: s.price_currency.clone() }),
        when: ago(now.saturating_sub(s.sold_at)),
        icon: s.icon.as_deref().and_then(super::extra::icon_url).unwrap_or_default(),
        rarity: rarity_of(s),
        facts,
        mods: s.mod_lines().iter().map(|l| l.replace('\n', " · ")).collect(),
    }
}

/// What the Sales tab is asked to show.
pub struct SalesQuery<'a> {
    pub game: Game,
    pub league: &'a str,
    pub window: usize,
    pub filter: &'a str,
    pub now: u64,
    /// Exchange rates of the same game and league, when prices are loaded.
    pub rates: Option<&'a Rates>,
    /// Trade id of the currency to convert into.
    pub currency: &'a str,
    pub utc_offset: UtcOffset,
}

/// The Sales tab's picture of the log.
pub fn sales_view(log: &SaleLog, q: &SalesQuery) -> SalesView {
    let (label, span) = WINDOWS[q.window.min(WINDOWS.len() - 1)];
    let since = span.map(|days| window_start(q.now, days, q.utc_offset)).unwrap_or(0);
    // The sales of this game and league that match the filter, as a log of their own, so the
    // totals, the conversion and the chart all describe exactly the rows shown.
    let found: Option<std::collections::HashSet<&str>> = (!q.filter.trim().is_empty()).then(|| log.search(q.filter).into_iter().map(|s| s.id.as_str()).collect());
    let mut shown = SaleLog::with_cap(log.cap().max(log.len()).max(1));
    shown.merge(log.of(q.game, q.league).filter(|s| found.as_ref().is_none_or(|f| f.contains(s.id.as_str()))).cloned().collect());
    let sold: Vec<&Sale> = shown.between(since, u64::MAX).collect();

    let mut totals: Vec<(String, f64, usize)> = shown.totals_between(since, u64::MAX);
    // Divines lead; the rest by how much was taken.
    totals.sort_by(|a, b| (b.0 == "divine").cmp(&(a.0 == "divine")).then(b.1.total_cmp(&a.1)));
    let mut v = SalesView {
        signed_in: true,
        rows: sold.iter().take(SALE_ROWS).map(|s| row(s, q.now, q.utc_offset)).collect(),
        totals: totals.into_iter().filter(|t| t.1 > 0.0 && !t.0.is_empty()).map(|(currency, amount, _)| Money { amount, currency }).collect(),
        window: label.to_owned(),
        count: sold.len(),
        more: sold.len().saturating_sub(SALE_ROWS),
        ..SalesView::default()
    };
    match q.rates.filter(|r| !r.is_empty()) {
        None => v.converted_note = "Prices from poe.ninja are not loaded, so the income cannot be added up in one currency.".to_owned(),
        Some(rates) if !rates.knows(q.currency) => v.converted_note = format!("poe.ninja has no exchange rate for {}, so income cannot be converted to it. Change the currency under Settings → Widgets → Sales.", q.currency),
        Some(rates) => {
            let income = shown.converted_between(rates, q.currency, since, u64::MAX);
            if income.sales > 0 {
                v.converted = Some(Money { amount: income.total, currency: q.currency.to_owned() });
            }
            let mut notes = Vec::new();
            if income.at_current > 0 {
                let which = match (income.at_current, income.sales) {
                    (1, 1) => "This sale is".to_owned(),
                    (n, all) if n == all => "These sales are".to_owned(),
                    (1, _) => "1 of these sales is".to_owned(),
                    (n, _) => format!("{n} of these sales are"),
                };
                notes.push(format!("{which} converted at today's exchange rates, as Sextant did not see the rates at the time."));
            }
            if !income.unconverted.is_empty() {
                let left: Vec<String> = income.unconverted.iter().map(|(c, a, n)| format!("{} {} ({n} sale{})", fmt_amount(*a), if c.is_empty() { "of an unnamed currency" } else { c }, if *n == 1 { "" } else { "s" })).collect();
                notes.push(format!("Excluded from this total (no exchange rate): {}.", left.join(", ")));
            }
            v.converted_note = notes.join(" ");
            let days = shown.daily_income(rates, q.currency, |t| q.utc_offset.at(t));
            let charted = &days[days.len().saturating_sub(CHART_DAYS)..];
            v.days = charted.iter().map(|d| (d.date.clone(), d.income.total as f32, d.income.sales + d.income.unconverted.iter().map(|u| u.2).sum::<usize>())).collect();
            v.days_currency = q.currency.to_owned();
            let (current, all) = charted.iter().fold((0, 0), |(c, a), d| (c + d.income.at_current, a + d.income.sales));
            v.days_note = match current {
                0 => "",
                n if n == all => "at today's rates",
                _ => "partly at today's rates",
            }
            .to_owned();
        }
    }
    v
}

/// A file name the player typed, made safe: letters, digits, spaces, dashes, dots and
/// underscores, no directories, and a `.csv` ending.
pub fn export_name(typed: &str, fallback: &str) -> String {
    let stem = typed.trim().trim_end_matches(".csv").trim_end_matches(".CSV");
    let mut safe: String = stem.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '-' }).collect();
    safe = safe.trim_matches(|c| c == '.' || c == ' ' || c == '-').chars().take(80).collect();
    if safe.is_empty() {
        safe = fallback.to_owned();
    }
    format!("{safe}.csv")
}

/// The status row that speaks of a game's sales: its key and its name.
fn sales_status(game: Game) -> (&'static str, &'static str) {
    if game == Game::Poe2 { ("sales.poe2", "Merchant sales (PoE 2)") } else { ("sales.poe1", "Merchant sales (PoE 1)") }
}

fn sales_error(e: &NetError) -> SalesError {
    let (ended, wait, text) = match e {
        NetError::Http { status: 410, .. } => (true, None, "That league has ended; the trade site no longer keeps its sales. What was read before is still here.".to_owned()),
        NetError::RateLimited { retry_after, local: true, .. } => {
            (false, Some(*retry_after), format!("The trade site limits how often sales can be fetched. Try again in {}.", super::listing::fmt_age(retry_after.as_secs().max(1) as i64)))
        }
        NetError::RateLimited { retry_after, .. } => (false, Some(*retry_after), format!("Rate limited by the trade site. Sextant will try again in {}.", super::listing::fmt_age(retry_after.as_secs().max(1) as i64))),
        e => (false, None, net_text(e)),
    };
    SalesError { text, expired: matches!(e, NetError::SessionExpired), ended, wait }
}

/// `Sold Kaom's Heart for 3 divine`, `4 new merchant sales: 120 chaos, 2 divine`.
fn sale_toast(new: &[&Sale]) -> String {
    if let [one] = new {
        let price = if one.price_amount > 0.0 { format!(" for {} {}", fmt_amount(one.price_amount), one.price_currency) } else { String::new() };
        return format!("Sold: {}{price}", one.display_name());
    }
    let mut totals: Vec<(String, f64)> = Vec::new();
    for s in new.iter().filter(|s| s.price_amount > 0.0 && !s.price_currency.is_empty()) {
        match totals.iter_mut().find(|t| t.0 == s.price_currency) {
            Some(t) => t.1 += s.price_amount,
            None => totals.push((s.price_currency.clone(), s.price_amount)),
        }
    }
    let sums: Vec<String> = totals.iter().map(|(c, a)| format!("{} {c}", fmt_amount(*a))).collect();
    format!("{} new merchant sales{}{}", new.len(), if sums.is_empty() { "" } else { ": " }, sums.join(", "))
}

impl Engine {
    fn sales_account(&self) -> String {
        sextant_net::stash::normalize_account_name(self.cfg.general.account.as_deref().unwrap_or_default())
    }

    /// The open log of `game`'s current league for the signed-in account.
    fn book(&mut self, game: Game) -> &mut Book {
        let (league, account) = (self.league(game), self.sales_account());
        let at = match self.sales.books.iter().position(|b| b.game == game && b.league == league && b.account == account) {
            Some(i) => i,
            None => {
                // One log per game is kept open; an old league's log is closed (it is on disk).
                self.sales.books.retain(|b| b.game != game);
                self.sales.books.push(open_book(game, &league, &account));
                self.sales.books.len() - 1
            }
        };
        &mut self.sales.books[at]
    }

    fn sales_currency(&self) -> String {
        let c = self.cfg.sales.currency.trim().to_lowercase();
        if c.is_empty() { "divine".to_owned() } else { c }
    }

    pub(super) fn sales_offset(&self) -> UtcOffset {
        self.cfg.sales.utc_offset_minutes.map_or(UtcOffset::Local, |m| UtcOffset::Fixed(i64::from(m) * 60))
    }

    fn poll_line(&self, game: Game) -> String {
        let mins = u64::from(self.cfg.sales.poll_minutes);
        let per = &self.sales.per[game as usize];
        if mins == 0 {
            return "Checks when this tab is opened or Refresh is pressed (a timer can be set under Settings → Widgets → Sales).".to_owned();
        }
        if !per.paused.is_empty() {
            return format!("Auto-checks every {mins} min · paused: {}", per.paused);
        }
        let due = self.next_poll(game).map(|t| t.saturating_duration_since(Instant::now()).as_secs()).unwrap_or(0);
        if due == 0 { format!("Auto-checks every {mins} min · due now") } else { format!("Auto-checks every {mins} min · next in {}", super::listing::fmt_age(due as i64)) }
    }

    /// When the timer next asks the site for `game`'s sales; `None` is "now".
    fn next_poll(&self, game: Game) -> Option<Instant> {
        let per = &self.sales.per[game as usize];
        let every = Duration::from_secs(u64::from(self.cfg.sales.poll_minutes) * 60).max(MERCHANT_MIN_POLL);
        let by_interval = per.asked.map(|t| t + every);
        match (by_interval, per.not_before) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// A new session was accepted: old errors and back-offs no longer apply.
    pub(super) fn sales_signed_in(&mut self) {
        for per in &mut self.sales.per {
            per.error.clear();
            per.not_before = None;
        }
    }

    pub(super) fn refresh_sales_view(&mut self) {
        let game = self.active;
        let signed_in = self.session.is_some() && self.cfg.general.account.as_deref().is_some_and(|a| !a.is_empty());
        let (window, filter) = self.sales.query.clone();
        let mut view = if signed_in {
            let (league, currency, offset) = (self.league(game), self.sales_currency(), self.sales_offset());
            let prices = self.g(game).prices.clone().filter(|p| p.league == league);
            let book = self.book(game);
            let mut v = sales_view(&book.log, &SalesQuery { game, league: &league, window, filter: &filter, now: now_secs(), rates: prices.as_ref().map(|p| &p.rates), currency: &currency, utc_offset: offset });
            let full = (book.log.len() >= book.log.cap() && WINDOWS.get(window).is_some_and(|w| w.1.is_none()))
                .then(|| format!("Only the newest {} sales are kept, so older ones are no longer counted here.", book.log.cap()));
            for note in [Some(book.note.clone()).filter(|n| !n.is_empty()), full].into_iter().flatten() {
                v.converted_note = if v.converted_note.is_empty() { note } else { format!("{} {note}", v.converted_note) };
            }
            v
        } else {
            SalesView { window: WINDOWS[window.min(WINDOWS.len() - 1)].0.to_owned(), ..SalesView::default() }
        };
        let per = &self.sales.per[game as usize];
        view.signed_in = signed_in;
        view.expired = self.stash.expired;
        view.progress = if per.loading { "Refreshing your sales…".into() } else { String::new() };
        view.error = per.error.clone();
        view.updated = per.read_at.map(|t| format!("Updated {}", ago(now_secs().saturating_sub(t)))).unwrap_or_default();
        view.poll = self.poll_line(game);
        (view.export_note, view.export_failed) = self.sales.export.clone();
        let urls: Vec<(String, String)> = view.rows.iter().filter(|r| !r.icon.is_empty()).map(|r| (r.icon.clone(), r.icon.clone())).collect();
        self.ui.update_panel(move |s| s.sales = view);
        self.want_icons(urls);
    }

    /// Keeps the exchange rates just loaded with the sales made around now, so what those came
    /// to does not change as currencies rise and fall.
    pub(super) fn keep_sale_rates(&mut self, game: Game) {
        let (league, account, currency) = (self.league(game), self.sales_account(), self.sales_currency());
        let Some(prices) = self.g(game).prices.clone().filter(|p| p.league == league) else { return };
        let Some(book) = self.sales.books.iter_mut().find(|b| b.game == game && b.league == league && b.account == account) else { return };
        if book.keep_rates(&prices.rates, prices.fetched_at, &currency)
            && let Err(e) = book.store()
        {
            let (key, label) = sales_status(game);
            crate::status::warn(key, label, format!("The exchange rates of recent sales could not be saved: {e}"), "Check that Sextant's data folder is writable.");
        }
    }

    /// Shows the tab, reading the site first when the last reading is old enough.
    pub(super) fn sales(&mut self, window: usize, filter: String) {
        self.sales.query = (window.min(WINDOWS.len() - 1), filter);
        self.refresh_prices(self.active);
        self.refresh_sales_view();
        if self.sales.per[self.active as usize].asked.is_none_or(|t| t.elapsed() >= MERCHANT_MIN_POLL) {
            self.read_sales(self.active, false);
        }
    }

    pub(super) fn sales_refresh(&mut self) {
        self.read_sales(self.active, true);
    }

    /// Asks the site. `manual` is the Refresh button: only then is "too soon" worth saying.
    fn read_sales(&mut self, game: Game, manual: bool) {
        let show = |e: &mut Engine| {
            if e.active == game {
                e.refresh_sales_view();
            }
        };
        let Some(session) = self.session.clone() else { return show(self) };
        if self.sales.per[game as usize].loading {
            return;
        }
        if self.stash.expired {
            if manual {
                self.sales.per[game as usize].error = "The stored session has expired. Sign in again under Settings → General.".into();
                show(self);
            }
            return;
        }
        // The endpoint is strictly limited; a minute between readings keeps well inside it.
        if let Some(wait) = self.sales.per[game as usize].asked.and_then(|t| Duration::from_secs(60).checked_sub(t.elapsed())) {
            if manual {
                self.sales.per[game as usize].error = format!("The trade site limits how often sales can be read. Try again in {}s.", wait.as_secs().max(1));
                show(self);
            }
            return;
        }
        let per = &mut self.sales.per[game as usize];
        per.loading = true;
        per.error.clear();
        per.asked = Some(Instant::now());
        show(self);
        let (cfg, league, account, bus) = (self.net_config(), self.league(game), self.sales_account(), self.bus.clone());
        spawn("sales", move || {
            // Asking for the history is also the check that the site accepts the session for
            // this game (`MerchantClient::validate_session` is this very request).
            let result = MerchantClient::new_for(game, &cfg, session).and_then(|c| c.history(&league)).map_err(|e| sales_error(&e));
            bus.post(Msg::Done(Done::Sales { game, league, account, manual, result }));
        });
    }

    pub(super) fn on_sales(&mut self, game: Game, league: String, account: String, manual: bool, result: Result<Vec<Sale>, SalesError>) {
        let (key, label) = sales_status(game);
        self.sales.per[game as usize].loading = false;
        match result {
            Ok(sales) if league == self.league(game) && account == self.sales_account() => {
                let per = &mut self.sales.per[game as usize];
                per.read_at = Some(now_secs());
                per.not_before = None;
                per.ended = None;
                let (notify, sound) = (self.cfg.sales.notify, self.cfg.sales.sound);
                let (prices, currency) = (self.g(game).prices.clone().filter(|p| p.league == league), self.sales_currency());
                let book = self.book(game);
                // The first reading fills the log with what sold before; that is not news.
                let first = book.log.is_empty() && !book.path.exists();
                // Only sales the log did not have: one it held without its item details is not news
                // when they arrive.
                let added = book.add(sales);
                if let Some(p) = prices {
                    book.keep_rates(&p.rates, p.fetched_at, &currency);
                }
                let fresh: Vec<Sale> = book.log.sales().iter().filter(|s| added.contains(&s.id)).cloned().collect();
                let new = added.len();
                let saved = book.store();
                let total = book.log.len();
                match saved {
                    Ok(()) => crate::status::ok(key, label, format!("{total} {} on file for {league}.", if total == 1 { "sale" } else { "sales" })),
                    Err(e) => {
                        let text = format!("Your sales were fetched but could not be saved: {e}");
                        crate::status::error(key, label, text.clone(), "Check that Sextant's data folder is writable.");
                        self.sales.per[game as usize].error = text;
                    }
                }
                if new > 0 && first {
                    self.toast(format!("Loaded {new} earlier merchant sale{}.", if new == 1 { "" } else { "s" }), Tone::Neutral, 4);
                } else if new > 0 && !fresh.is_empty() {
                    if notify {
                        let refs: Vec<&Sale> = fresh.iter().collect();
                        self.toast(sale_toast(&refs), Tone::Good, 6);
                    }
                    if sound {
                        self.ui.play(Sound::Join);
                    }
                }
            }
            // The league or the account was changed while the site was answering; the answer
            // belongs to no open log, and the new one is read on its own turn.
            Ok(_) => {}
            Err(e) => {
                let per = &mut self.sales.per[game as usize];
                if let Some(wait) = e.wait {
                    per.not_before = Some(Instant::now() + wait + Duration::from_secs(5));
                }
                if e.ended {
                    per.ended = Some(league.clone());
                }
                // A timer reading that was merely too soon is not an error to show.
                if manual || e.expired || e.ended || e.wait.is_none() {
                    per.error = scrub(&e.text);
                }
                if e.expired {
                    // Not again on the next tick, should the session turn out to be good.
                    self.sales.per[game as usize].not_before = Some(Instant::now() + Duration::from_secs(5 * 60));
                    self.session_refused();
                } else if e.wait.is_none() && !e.ended {
                    crate::status::warn(key, label, scrub(&e.text), "");
                    // Back off: a failing site is not asked again on the next tick.
                    self.sales.per[game as usize].not_before = Some(Instant::now() + Duration::from_secs(5 * 60));
                }
            }
        }
        if self.active == game {
            self.refresh_sales_view();
        }
    }

    /// Writes the active game's log of the current league as CSV into the state directory
    /// under the name the player typed, and says where it went.
    pub(super) fn sales_export(&mut self, name: String) {
        let game = self.active;
        if self.session.is_none() {
            return;
        }
        let league = self.league(game);
        let fallback = format!("sales-{}-{}-{}", if game == Game::Poe2 { "poe2" } else { "poe1" }, slug(&league), &stamp(now_secs(), self.sales_offset().at(now_secs()))[..10]);
        let path = Config::state_dir().join("exports").join(export_name(&name, &fallback));
        let book = self.book(game);
        let (count, csv) = (book.log.len(), book.log.to_csv());
        self.sales.export = if count == 0 {
            ("There are no sales to export yet.".to_owned(), true)
        } else {
            match crate::store::save_bytes(&path, csv.as_bytes(), true) {
                Ok(()) => (format!("Exported {count} {} to {}.", if count == 1 { "sale" } else { "sales" }, path.display()), false),
                Err(e) => (format!("Could not write {}: {e}", path.display()), true),
            }
        };
        let (text, failed) = self.sales.export.clone();
        self.toast(text, if failed { Tone::Warn } else { Tone::Good }, 6);
        self.refresh_sales_view();
    }

    /// The merchant timer, once a second: asks for new sales of each game being played when
    /// the interval has passed, while that game runs.
    pub(super) fn tick_sales(&mut self) {
        if self.cfg.sales.poll_minutes == 0 || self.session.is_none() || self.cfg.general.account.as_deref().is_none_or(str::is_empty) {
            return;
        }
        for game in [Game::Poe1, Game::Poe2] {
            if !self.plays(game) {
                continue;
            }
            let league = self.league(game);
            let paused = if self.stash.expired {
                "the session has expired".to_owned()
            } else if self.sales.per[game as usize].ended.as_deref() == Some(league.as_str()) {
                format!("{league} has ended")
            } else if !self.game_running(game) {
                format!("{} does not seem to be running (window not focused and no recent game activity)", game.label())
            } else {
                String::new()
            };
            if paused != self.sales.per[game as usize].paused {
                self.sales.per[game as usize].paused = paused.clone();
                if self.active == game {
                    self.refresh_sales_view();
                }
            }
            if paused.is_empty() && !self.sales.per[game as usize].loading && self.next_poll(game).is_none_or(|t| Instant::now() >= t) {
                self.read_sales(game, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_net::PriceIndex;

    fn fixture(dir: &str, name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(dir).join(name)).unwrap()
    }

    /// A log as the client would build it: every sale stamped with its game and league.
    fn log_of(game: Game, league: &str, pages: &[&str]) -> SaleLog {
        let mut log = SaleLog::new();
        for page in pages {
            let mut sales = sextant_net::merchant::parse_history(&fixture("merchant", page)).unwrap();
            for s in &mut sales {
                s.game = Some(game);
                s.league = Some(league.to_owned());
            }
            log.merge(sales);
        }
        log
    }

    fn poe2() -> SaleLog {
        log_of(Game::Poe2, "Standard", &["history_poe2_page1.json", "history_poe2_page2.json"])
    }

    fn query<'a>(game: Game, window: usize, filter: &'a str, now: u64, rates: Option<&'a Rates>) -> SalesQuery<'a> {
        SalesQuery { game, league: "Standard", window, filter, now, rates, currency: "divine", utc_offset: UtcOffset::Fixed(0) }
    }

    fn newest(log: &SaleLog) -> u64 {
        log.sales().iter().map(|s| s.sold_at).max().unwrap()
    }

    #[test]
    fn windows_and_totals() {
        let log = poe2();
        let now = newest(&log);
        let all = sales_view(&log, &query(Game::Poe2, 3, "", now + 10, None));
        assert_eq!(all.count, log.len());
        assert!(!all.totals.is_empty());
        assert_eq!(all.window, "All");
        // A day after the newest sale, "Today" is empty but nothing is lost from "All".
        let later = sales_view(&log, &query(Game::Poe2, 0, "", now + 2 * 86_400, None));
        assert_eq!(later.count, 0);
        assert!(later.totals.is_empty());
        // Rows are newest first.
        assert_eq!(all.rows[0].when, "just now");
        // Without prices there is no converted figure, and the tab says why.
        assert!(all.converted.is_none() && all.converted_note.contains("poe.ninja"));
    }

    #[test]
    fn windows_are_calendar_days_like_the_chart() {
        let midnight = 20_000 * 86_400; // a midnight, UTC
        let sale = |id: &str, at: u64| Sale { id: id.into(), sold_at: at, game: Some(Game::Poe2), league: Some("Standard".into()), item_name: id.into(), price_amount: 1.0, price_currency: "divine".into(), has_item: true, ..Sale::default() };
        let mut log = SaleLog::new();
        // 21:00 and 23:30 the evening before, 08:00 this morning, at UTC+1.
        log.merge(vec![sale("evening", midnight - 4 * 3600), sale("late", midnight - 3600 / 2 - 3600), sale("morning", midnight + 7 * 3600)]);
        let mut q = query(Game::Poe2, 0, "", midnight + 8 * 3600, None);
        q.utc_offset = UtcOffset::Fixed(3600);
        let today = sales_view(&log, &q);
        assert_eq!(today.rows.iter().map(|r| r.item.as_str()).collect::<Vec<_>>(), ["morning"]);
        // Seven days are today and the six before it, from midnight.
        q.window = 1;
        assert_eq!(sales_view(&log, &q).count, 3);
        q.now = midnight + 6 * 86_400 - 3600 + 60; // 00:01 local, six days later
        assert_eq!(sales_view(&log, &q).count, 1, "only this morning's sale is in the last seven days");
    }

    #[test]
    fn a_sale_keeps_the_offset_of_its_own_season() {
        // Summer time an hour ahead of winter time.
        let summer = |t: u64| if t < 1_790_000_000 { 7200 } else { 3600 };
        let at = 1_783_722_600; // 2026-07-10 22:30 UTC: 00:30 on the 11th at UTC+2
        let mut log = SaleLog::new();
        log.merge(vec![Sale { id: "a".into(), sold_at: at, game: Some(Game::Poe2), league: Some("Standard".into()), item_name: "Orb".into(), price_amount: 1.0, price_currency: "divine".into(), has_item: true, ..Sale::default() }]);
        let mut rates = Rates { primary: "divine".into(), ..Rates::default() };
        rates.per_primary.insert("divine".into(), 1.0);
        let days = log.daily_income(&rates, "divine", summer);
        // Midnight of the 11th at UTC+2 is 22:00 UTC on the 10th.
        assert_eq!((days[0].date.as_str(), days[0].day_start), ("2026-07-11", 1_783_720_800));
        assert_eq!(stamp(at, summer(at)), "2026-07-11 00:30");
    }

    #[test]
    fn both_games_are_read_and_kept_apart() {
        let mut log = poe2();
        let n2 = log.len();
        let one = log_of(Game::Poe1, "Standard", &["history_poe1_page1.json"]);
        let n1 = one.len();
        assert!(n1 > 0, "the PoE1 fixture has sales");
        log.merge(one.sales().to_vec());
        let now = newest(&log) + 5;
        assert_eq!(sales_view(&log, &query(Game::Poe1, 3, "", now, None)).count, n1);
        assert_eq!(sales_view(&log, &query(Game::Poe2, 3, "", now, None)).count, n2);
        // Another league's sales stay out as well.
        let mut q = query(Game::Poe2, 3, "", now, None);
        q.league = "Hardcore";
        assert_eq!(sales_view(&log, &q).count, 0);
        assert_ne!(log_path(Game::Poe1, "Standard", None), log_path(Game::Poe2, "Standard", None));
    }

    #[test]
    fn rows_carry_everything_known_about_a_sale() {
        let log = poe2();
        let now = newest(&log);
        let v = sales_view(&log, &query(Game::Poe2, 3, "", now, None));
        for (sale, row) in log.sales().iter().zip(&v.rows) {
            assert_eq!(row.mods.len(), sale.mod_lines().len(), "{}: every modifier line is shown", sale.display_name());
            assert!(row.facts.iter().any(|(k, v)| k == "Sold" && v.contains("UTC")));
            assert!(row.facts.iter().any(|(k, v)| k == "League" && v == "Standard"));
            assert_eq!(row.facts.iter().any(|(k, _)| k == "Item level"), sale.ilvl.is_some());
            assert_eq!(row.facts.iter().any(|(k, _)| k == "Listing note"), sale.note.as_deref().is_some_and(|n| !n.is_empty()));
            for key in sale.extra.keys() {
                assert!(row.facts.iter().any(|(k, _)| k == key), "{key} is not dropped");
            }
        }
        assert!(log.sales().iter().any(|s| !s.mod_lines().is_empty()), "the fixture has an item with modifiers");
    }

    #[test]
    fn filter_narrows_rows_totals_and_chart_alike() {
        let log = poe2();
        let now = newest(&log);
        let sale = log.sales().iter().find(|s| !s.item_name.is_empty()).unwrap();
        let word = sale.display_name().split_whitespace().next().unwrap().to_lowercase();
        let v = sales_view(&log, &query(Game::Poe2, 3, &word, now, None));
        assert!(v.count >= 1 && v.count <= log.len());
        assert_eq!(v.count, log.search(&word).len());
        assert!(sales_view(&log, &query(Game::Poe2, 3, "no such item anywhere", now, None)).rows.is_empty());
        // A modifier line finds its sale too.
        if let Some((s, line)) = log.sales().iter().find_map(|s| s.mod_lines().first().map(|l| (s, l.to_lowercase()))) {
            let found = sales_view(&log, &query(Game::Poe2, 3, &line, now, None));
            assert!(found.rows.iter().any(|r| r.item == s.display_name()));
        }
    }

    #[test]
    fn income_is_converted_and_charted_by_day() {
        let log = poe2();
        let now = newest(&log);
        // Rates that know every currency the fixture's sales were paid in but one.
        let mut currencies: Vec<String> = log.sales().iter().filter(|s| s.price_amount > 0.0).map(|s| s.price_currency.clone()).collect();
        currencies.sort();
        currencies.dedup();
        assert!(!currencies.is_empty());
        let mut rates = Rates { primary: "divine".into(), ..Rates::default() };
        rates.per_primary.insert("divine".into(), 1.0);
        for c in currencies.iter().filter(|c| *c != "divine") {
            rates.per_primary.insert(c.clone(), 100.0);
        }
        let full = sales_view(&log, &query(Game::Poe2, 3, "", now, Some(&rates)));
        let expected = log.converted_total(&rates, "divine");
        assert_eq!(full.converted, Some(Money { amount: expected.total, currency: "divine".into() }));
        assert!(expected.unconverted.is_empty() && !full.converted_note.contains("Excluded"), "{}", full.converted_note);
        let days = log.daily_income(&rates, "divine", |_| 0);
        assert_eq!(full.days.len(), days.len().min(CHART_DAYS));
        assert_eq!(full.days.iter().map(|d| d.2).sum::<usize>(), log.len());
        assert!((full.days.iter().map(|d| f64::from(d.1)).sum::<f64>() - expected.total).abs() < 0.01 * expected.total.max(1.0));
        // Sales whose own rates were not seen are marked; the rest keep what they were worth.
        let foreign = log.sales().iter().filter(|s| s.price_amount > 0.0 && s.price_currency != "divine").count();
        assert!(foreign > 1);
        assert_eq!(expected.at_current, foreign);
        assert!(full.converted_note.starts_with(&format!("{foreign} of these sales are converted at today's exchange rates")), "{}", full.converted_note);
        assert_eq!(full.days_note, "partly at today's rates");
        let mut kept = log.clone();
        for sale in log.sales() {
            kept.keep_rates(&rates, sale.sold_at, "divine");
        }
        let mut later = rates.clone();
        later.per_primary.values_mut().filter(|v| **v > 1.0).for_each(|v| *v *= 6.0);
        let then = sales_view(&kept, &query(Game::Poe2, 3, "", now, Some(&later)));
        assert_eq!((then.converted, then.converted_note.as_str(), then.days_note.as_str()), (full.converted.clone(), "", ""));
        // Take one rate away: its sales are named, not silently dropped from the figure.
        if let Some(dropped) = currencies.iter().find(|c| *c != "divine").cloned() {
            rates.per_primary.remove(&dropped);
            let part = sales_view(&log, &query(Game::Poe2, 3, "", now, Some(&rates)));
            assert!(part.converted_note.contains(&dropped), "{}", part.converted_note);
        }
        // A currency the rates do not have at all is explained rather than shown as zero.
        let mut q = query(Game::Poe2, 3, "", now, Some(&rates));
        q.currency = "no-such-coin";
        let none = sales_view(&log, &q);
        assert!(none.converted.is_none() && none.converted_note.contains("no-such-coin"));
        // The day boundary follows the offset.
        let shifted = log.daily_income(&rates, "divine", |_| 5 * 3600);
        let mut q = query(Game::Poe2, 3, "", now, Some(&rates));
        q.utc_offset = UtcOffset::Fixed(5 * 3600);
        assert_eq!(sales_view(&log, &q).days.iter().map(|d| d.0.clone()).collect::<Vec<_>>(), shifted.iter().map(|d| d.date.clone()).collect::<Vec<_>>());
    }

    #[test]
    fn real_price_data_converts_poe1_sales() {
        let log = log_of(Game::Poe1, "Standard", &["history_poe1_page1.json"]);
        let mut idx = PriceIndex::new(Game::Poe1, "Standard");
        idx.add_exchange_overview("Currency", &fixture("net", "ninja_poe1_exchange_currency.json")).unwrap();
        let v = sales_view(&log, &query(Game::Poe1, 3, "", newest(&log), Some(&idx.rates)));
        let expected = log.converted_total(&idx.rates, "divine");
        assert_eq!(v.converted.map(|m| m.amount), (expected.sales > 0).then_some(expected.total));
        assert_eq!(v.converted_note.contains("no exchange rate"), !expected.unconverted.is_empty());
        assert_eq!(v.converted_note.contains("today's exchange rates"), expected.at_current > 0);
    }

    #[test]
    fn a_log_of_another_account_is_left_alone() {
        let mut log = poe2();
        assert!(log.set_account("First#0001"));
        assert!(!log.set_account("Second#0002"), "the library refuses to mix accounts");
        assert_ne!(log_path(Game::Poe2, "Standard", None), log_path(Game::Poe2, "Standard", Some("Second#0002")));
        let name = log_path(Game::Poe2, "../Rise of the/Abyssal", Some("Ev/il#1")).file_name().unwrap().to_str().unwrap().to_owned();
        assert!(name.starts_with("sales-poe2-") && !name.contains('/') && !name.contains(".."), "{name}");
        // The name earlier versions used for PoE2 logs is still the one read.
        assert!(log_path(Game::Poe2, "Standard", None).ends_with("sales-poe2-standard.json"));
    }

    #[test]
    fn the_log_is_written_only_when_the_site_had_something_new() {
        let dir = std::env::temp_dir().join(format!("sextant-sale-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sales-poe2-standard.json");
        let sales = |page: &str| sextant_net::merchant::parse_history(&fixture("merchant", page)).unwrap();
        let mut book = Book { game: Game::Poe2, league: "Standard".into(), account: String::new(), path: path.clone(), log: SaleLog::new(), unsaved: true, note: String::new() };
        let on_disk = || SaleLog::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // Something else in the file shows whether it is written again.
        let mark = || std::fs::write(&path, "untouched").unwrap();
        let untouched = || std::fs::read_to_string(&path).unwrap() == "untouched";

        // Nothing sold yet: written all the same, as the file's absence marks a first reading.
        book.add(Vec::new());
        book.store().unwrap();
        assert!(on_disk().is_empty());

        assert!(!book.add(sales("history_poe2_page1.json")).is_empty());
        book.store().unwrap();
        assert_eq!(on_disk(), book.log);

        // The same answer again.
        mark();
        assert!(book.add(sales("history_poe2_page1.json")).is_empty());
        book.store().unwrap();
        assert!(untouched());

        // Exchange rates kept with a sale, then the same ones again.
        let at = newest(&book.log);
        let priced = book.log.sales().iter().find(|s| s.sold_at == at).unwrap().price_currency.clone();
        let rates = Rates { primary: "divine".into(), per_primary: [(priced, 2.0), ("divine".to_string(), 1.0)].into_iter().collect() };
        assert!(book.keep_rates(&rates, at, "divine"));
        book.store().unwrap();
        assert_eq!(on_disk(), book.log);
        mark();
        assert!(!book.keep_rates(&rates, at, "divine"));
        book.store().unwrap();
        assert!(untouched());

        // A sale whose item details arrive later is no new sale, and is written.
        let mut pending = book.log.sales()[0].clone();
        (pending.id, pending.item_id, pending.has_item, pending.sold_at) = ("late".into(), None, false, at + 60);
        assert_eq!(book.add(vec![pending.clone()]).len(), 1);
        book.store().unwrap();
        pending.has_item = true;
        assert!(book.add(vec![pending]).is_empty());
        book.store().unwrap();
        assert_eq!(on_disk(), book.log);
        assert!(on_disk().sales().iter().any(|s| s.id == "late" && s.has_item));

        // A file that went missing, or could not be written, is made up for by the next reading.
        std::fs::remove_file(&path).unwrap();
        book.store().unwrap();
        assert_eq!(on_disk(), book.log);
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::write(&dir, "a file in the folder's place").unwrap();
        assert!(!book.add(sales("history_poe2_page2.json")).is_empty());
        assert!(book.store().is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "older").unwrap();
        assert!(book.add(sales("history_poe2_page2.json")).is_empty());
        book.store().unwrap();
        assert_eq!(on_disk(), book.log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_names_are_safe_and_the_csv_is_whole() {
        assert_eq!(export_name("  March sales ", "x"), "March sales.csv");
        assert_eq!(export_name("week 12.csv", "x"), "week 12.csv");
        assert_eq!(export_name("../../etc/passwd", "x"), "etc-passwd.csv");
        assert_eq!(export_name("  ", "sales-poe2-standard-2026-03-09"), "sales-poe2-standard-2026-03-09.csv");
        assert_eq!(export_name("/", "fallback"), "fallback.csv");
        let log = poe2();
        let csv = log.to_csv();
        assert!(csv.lines().count() > log.len(), "a header and at least one line per sale");
        for sale in log.sales().iter().filter(|s| !s.item_name.is_empty()) {
            assert!(csv.contains(&sale.item_name), "{} is in the export", sale.item_name);
        }
    }

    #[test]
    fn toasts_name_the_sale() {
        let log = poe2();
        let sales: Vec<&Sale> = log.sales().iter().collect();
        let one = sale_toast(&sales[..1]);
        assert!(one.starts_with("Sold: ") && one.contains(sales[0].display_name()), "{one}");
        let many = sale_toast(&sales);
        assert!(many.starts_with(&format!("{} new merchant sales", sales.len())), "{many}");
    }

    #[test]
    fn errors_say_what_to_do_and_when() {
        let e = sales_error(&NetError::RateLimited { retry_after: Duration::from_secs(600), policy: None, local: true });
        assert!(e.wait == Some(Duration::from_secs(600)) && e.text.contains("10m") && !e.expired);
        let e = sales_error(&NetError::SessionExpired);
        assert!(e.expired && e.wait.is_none());
    }

    #[test]
    fn times_read_naturally() {
        assert_eq!(ago(5), "just now");
        assert_eq!(ago(125), "2m ago");
        assert_eq!(ago(7300), "2h ago");
        assert_eq!(ago(90_000), "yesterday");
        assert_eq!(ago(4 * 86_400), "4d ago");
        assert_eq!(stamp(0, 0), "1970-01-01 00:00");
        assert_eq!(stamp(1_709_210_096, 0), "2024-02-29 12:34");
        assert_eq!(stamp(1_709_210_096, 13 * 3600), "2024-03-01 01:34");
        assert_eq!(offset_text(0), "UTC");
        assert_eq!(offset_text(19_800), "UTC+5:30");
        assert_eq!(offset_text(-3600), "UTC−1:00");
    }
}
