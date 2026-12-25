//! Price checking: copy the hovered item, suggest a search, run it against the trade site, and
//! show listings and estimates. Also the market tab's free search and bulk exchange, what can be
//! done with a listing (travel, whisper), and how fresh the price data is.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use sextant_core::{DangerRule, Game, GameData, ParsedItem, PriceQuery, Profile, QueryDefaults, Rarity, TradeLinkError, parse_trade_link};
use sextant_core::item::ParseError;
use sextant_core::query::{ExchangeQuery, RangeFilter};
use sextant_core::{FilterSchema, resolve_exchange_paying};
use sextant_net::ninja::Unpriced;
use sextant_net::secrets::Secret;
use sextant_net::{Confidence, DataCache, DataKind, ExchangeListing, FetchMany, Listing, LoadedData, LookupHints, NetError, NinjaClient, OnlineStatus, PriceEntry, PriceEstimate, PriceIndex, PricedItem, Rates, SearchResult, TradeClient, TravelOutcome, is_private_league};
use sextant_platform::Modifiers;

use super::listing::{RowOpts, Summary, exchange_rows, fmt_span, listing_rows, row_action, summarize, summarize_asks};
use super::locale::ItemError;
use super::translate::ViewCtx;
use super::{Engine, translate};
use crate::action::Action;
use crate::bus::Msg;
use crate::ui::model::*;
use crate::ui::panel::{PanelState, Tab};

/// A finished background job.
pub enum Done {
    /// The trade site's lists as they were on disk, past their age; `Data` follows once they
    /// are refreshed.
    SavedData { game: Game, data: Box<GameData> },
    Data { game: Game, result: Result<LoadedData, String> },
    /// `wait`: poe.ninja did not answer (old prices may have been used instead); how long to
    /// leave it alone.
    Prices { game: Game, league: String, result: Result<Box<PriceIndex>, String>, wait: Option<Duration> },
    /// The old prices on disk, to go by while [`Done::Prices`] is still on its way.
    KeptPrices { game: Game, index: Arc<PriceIndex> },
    /// A search came back. `serial` tells the searches of one check apart (see [`Check::serial`]).
    Found { market: bool, generation: u64, serial: u64, result: Result<Found, NetError> },
    /// More listings of the search `search`: how many ids were asked for, and what came back.
    More { market: bool, generation: u64, search: String, asked: usize, result: FetchMany },
    Estimate { generation: u64, result: Result<PriceEstimate, String> },
    /// One search of a market test (see [`super::value`]); `None` when there was no room for it.
    Tested { alive: std::sync::Weak<()>, index: usize, result: Result<Option<Found>, NetError> },
    /// Items a little worse than the open check's, whose search was `of`.
    Similar { generation: u64, of: Value, found: Found },
    Leagues { game: Game, names: Vec<String> },
    /// The trade site's filter list, and whether it is an old copy.
    Filters { game: Game, result: Result<(Box<FilterSchema>, bool), String> },
    /// The league a fresh install should use.
    DefaultLeague { game: Game, result: Result<String, String> },
    /// A travel or whisper request sent through the trade site came back.
    Acted { market: bool, generation: u64, listing: String, seller: String, confirmed: bool, result: Result<Acted, NetError> },
    /// A listing was fetched again because its token had expired; `act` is then repeated.
    Refetched { market: bool, generation: u64, row: usize, act: ListingAct, listing: String, result: Result<Vec<Listing>, NetError> },
    /// A watched search has something to say.
    Live(super::live::LiveNews),
    /// Downloaded icons: registry key, PNG bytes.
    Icons(Vec<(String, Option<Vec<u8>>)>),
    Secrets(super::stash::Opened),
    SignedIn(Result<super::stash::SignedIn, String>),
    AccountError(String),
    /// Whether the account page called a refused session over; `None` when it could not be asked.
    SessionChecked { session: Secret, over: Option<bool> },
    TelegramStored(Result<sextant_net::secrets::Secret, String>),
    DiscordStored(Result<sextant_net::secrets::Secret, String>),
    StashProgress(String),
    /// An imported build, and the link it came from.
    Build(Result<(Box<sextant_core::build::Build>, String), String>),
    /// Other background work of the Build tab: update checks, character lists, planner folders, exports.
    BuildJob(super::build::Job),
    /// A decoded sheet of passive tree icons: registry key, then width, height and RGBA pixels.
    TreeArt { key: String, result: Result<(u32, u32, Vec<u8>), String> },
    Sales { game: Game, league: String, account: String, manual: bool, result: Result<Vec<sextant_net::merchant::Sale>, super::sales::SalesError> },
    Tree { key: (Game, String), result: Result<(std::sync::Arc<sextant_core::tree::PassiveTree>, String), String> },
    /// Path of Building's view of the inspected item.
    Pob(super::compare::PobNews),
    Reference { game: Game, result: Result<std::sync::Arc<super::reference::Reference>, String> },
    Locale { game: Game, language: sextant_core::locale::Language, result: Result<std::sync::Arc<sextant_core::locale::LocaleTable>, String> },
    UsageSent { report: sextant_net::usage::Report, at: u64, result: Result<(), NetError> },
    Stash { league: String, result: Result<Box<super::stash::Reading>, super::stash::StashError> },
    /// The stash history was saved, with a new reading or converted from an older version's.
    StashSaved(Box<super::stash::Saved>),
    /// What changed between two readings, or the number of an item list that is lost.
    StashCompared { pair: super::stash::Compared, result: Result<Option<Vec<sextant_net::stash::SnapshotChange>>, super::stash::LostItems> },
}

/// What a request through the trade site did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acted {
    Travel(TravelOutcome),
    Whispered,
}

/// Runs `job` on a short-lived worker thread.
pub fn spawn(name: &str, job: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(format!("sextant-{name}")).spawn(job) {
        crate::status::error("threads", "Background work", format!("A worker thread could not be started: {e}"), "");
    }
}

/// A search as it was asked for, until its answer is in.
pub struct Pending {
    pub generation: u64,
    pub game: Game,
    pub league: String,
    pub body: Body,
    /// Not sent, or refused: the trade site's limits have to let it through first.
    pub waiting: bool,
}

/// Whole seconds until `until`, rounded up so that nothing is sent before its time; 0 when it
/// has come.
pub(super) fn secs_left(until: Instant, now: Instant) -> u32 {
    let left = until.saturating_duration_since(now);
    (left.as_secs() + u64::from(left.subsec_nanos() > 0)).min(u64::from(u32::MAX)) as u32
}

/// What a second brings for a list the trade site's limits hold up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoldStep {
    /// Not held up.
    Free,
    /// So many seconds are left.
    Left(u32),
    /// The time is up for the search that waited.
    Send,
    /// The same with the panel hidden: it waits until somebody looks.
    Wait,
    /// The time is up, and no search waits for it.
    Over,
}

/// `until`: when the trade site lets us search again; `waiting`: a search was refused.
pub(super) fn hold_step(until: Option<Instant>, waiting: bool, shown: bool, now: Instant) -> HoldStep {
    match until.map_or(0, |until| secs_left(until, now)) {
        0 if waiting => if shown { HoldStep::Send } else { HoldStep::Wait },
        0 if until.is_some() => HoldStep::Over,
        0 => HoldStep::Free,
        secs => HoldStep::Left(secs),
    }
}

#[derive(Clone)]
pub enum Body {
    Search(Value),
    Exchange(Value),
}

impl Body {
    fn json(&self) -> &Value {
        match self {
            Body::Search(b) | Body::Exchange(b) => b,
        }
    }

    /// How many the buyer asked for, for a bulk exchange body that says so.
    fn wanted(&self) -> Option<u32> {
        match self {
            Body::Exchange(b) => b.pointer("/query/minimum").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0),
            Body::Search(_) => None,
        }
    }
}

/// What a search worker brings back.
pub struct Found {
    /// The search itself: id, total and every listing id it returned.
    pub search: SearchResult,
    /// How many of the ids have been asked for.
    pub fetched: usize,
    pub listings: Vec<Listing>,
    /// Why fetching stopped early, when it did.
    pub fetch_error: Option<NetError>,
    pub exchange: Vec<ExchangeListing>,
    pub bulk: bool,
    pub wanted: Option<u32>,
}

/// The result set behind a list in the panel.
pub struct Results {
    pub game: Game,
    pub league: String,
    pub id: String,
    pub total: u64,
    /// The item search behind the list (ids in order; `fetched` of them were asked for).
    pub search: SearchResult,
    pub fetched: usize,
    pub listings: Vec<Listing>,
    /// For each displayed row, the listing its button acts on.
    pub row_index: Vec<usize>,
    pub exchange: Vec<ExchangeListing>,
    pub bulk: bool,
    /// Bulk exchange: how many the buyer wants.
    pub wanted: Option<u32>,
    /// The listing the site asked a travel confirmation for.
    pub confirm: Option<String>,
    /// Why the last fetch stopped early.
    pub fetch_note: Option<String>,
    /// The search that found this, as it was sent (item searches only).
    pub body: Option<Value>,
    /// The prices of what is loaded.
    pub summary: Option<Summary>,
    /// A "Load more" page is on its way: another press would fetch the same page again.
    pub more_pending: bool,
    /// What it takes to show these again instead of asking the site twice (price checks only).
    pub origin: Option<Origin>,
}

/// The search a result set answers.
pub struct Origin {
    pub body: Value,
    pub at: Instant,
    /// What looking for similar items came to, once it is known (see [`Check::similar`]).
    pub similar: Option<Option<(Money, u64)>>,
}

/// How long the results of a price check are shown again for the very same search. Pressing
/// Search always asks the site.
const REUSE_FOR: Duration = Duration::from_secs(2 * 60);

/// Result sets kept for that.
const REUSE_MAX: usize = 12;

impl Results {
    fn fresh(&self, now: Instant) -> bool {
        self.origin.as_ref().is_some_and(|o| now.saturating_duration_since(o.at) < REUSE_FOR)
    }

    fn answers(&self, game: Game, league: &str, body: &Value) -> bool {
        self.game == game && self.league == league && self.origin.as_ref().is_some_and(|o| o.body == *body)
    }

    /// Whether this is recent and has the `count` listings a search would load now.
    fn can_stand_in(&self, game: Game, league: &str, body: &Value, count: usize, now: Instant) -> bool {
        self.fresh(now) && self.answers(game, league, body) && (self.bulk || self.fetched >= count.min(self.search.result.len()))
    }
}

/// Results of the price checks before this one, newest last.
#[derive(Default)]
pub(super) struct Shelf(Vec<Results>);

impl Shelf {
    pub(super) fn keep(&mut self, results: Option<Results>, now: Instant) {
        self.0.retain(|r| r.fresh(now));
        let Some(mut r) = results.filter(|r| r.fresh(now)) else { return };
        // A page or a confirmation that was awaited goes to the check that asked for it.
        (r.more_pending, r.confirm) = (false, None);
        if let Some(o) = &r.origin {
            // Of two answers to one search, the later one counts.
            let same = |k: &Results| k.answers(r.game, &r.league, &o.body);
            if self.0.iter().any(|k| same(k) && k.origin.as_ref().is_some_and(|k| k.at > o.at)) {
                return;
            }
            self.0.retain(|k| !same(k));
        }
        self.0.push(r);
        if self.0.len() > REUSE_MAX {
            self.0.remove(0);
        }
    }

    pub(super) fn take(&mut self, game: Game, league: &str, body: &Value, count: usize, now: Instant) -> Option<Results> {
        let i = self.0.iter().position(|r| r.can_stand_in(game, league, body, count, now))?;
        Some(self.0.remove(i))
    }
}

/// The item currently in the price panel.
pub struct Check {
    pub generation: u64,
    pub game: Game,
    pub league: String,
    pub item: ParsedItem,
    pub query: PriceQuery,
    pub view: QueryView,
    pub results: Option<Results>,
    /// Filters the user added that hold no value yet (see [`translate::ViewCtx`]).
    pub pinned: Vec<String>,
    /// The last search sent.
    pub searched: Option<Value>,
    pub test: super::value::Test,
    /// Start a market test as soon as the running search is back.
    pub test_pending: bool,
    /// What items a little worse go for, when next to nothing matched the search itself.
    pub similar: Option<(Money, u64)>,
    /// Counts the searches asked for on this item. Only the answer to the latest is shown: a
    /// profile switch or a second press of Search while one is out makes the earlier answer
    /// stale, also when the later one still waits for the trade site's limits.
    pub serial: u64,
}

impl Check {
    /// Whether an answer to search `serial` of item `generation` is the one to show.
    pub fn wants(&self, generation: u64, serial: u64) -> bool {
        self.generation == generation && self.serial == serial
    }
}

/// State of the price features that is not tied to one search.
pub struct PriceState {
    /// Price data has its own cache: a quarter of an hour, not the day reference documents get.
    pub price_cache: Arc<DataCache>,
    /// The trade site's filter list, per game.
    pub schema: [Option<Arc<FilterSchema>>; 2],
    schema_loading: [bool; 2],
    /// The session the trade clients carry right now.
    session_applied: Option<Secret>,
    /// A session the trade site refused; it is not used again unless the player signs in with it.
    pub(super) session_refused: Option<Secret>,
    league_pick: [bool; 2],
    /// Why prices could not be loaded, per game.
    pub(super) price_error: [Option<String>; 2],
    footer_tick: u32,
    /// Items checked lately.
    recent: RecentList,
    /// poeprices.info answered with a web page: it is not asked again until restart.
    poeprices_gone: bool,
    /// Results that an identical search is answered with.
    shelf: Shelf,
}

/// Items kept in the Recent list, per game.
const RECENT_MAX: usize = 12;

/// An item checked lately, kept as the text it was copied as.
struct Recent {
    id: u64,
    /// The check that showed it last.
    generation: u64,
    text: String,
    name: String,
    rarity: Rarity,
    ninja: String,
    trade: String,
}

/// Items checked lately, per game, newest first; in memory only.
#[derive(Default)]
pub(super) struct RecentList {
    lists: [Vec<Recent>; 2],
    serial: u64,
}

impl RecentList {
    /// Puts a checked item on top (once: checking it again moves it up), with poe.ninja's
    /// headline if there was one.
    pub(super) fn remember(&mut self, item: &ParsedItem, generation: u64, ninja: String) {
        if item.raw.trim().is_empty() {
            return;
        }
        let list = &mut self.lists[item.game as usize];
        let old = list.iter().position(|r| r.text == item.raw).map(|i| list.remove(i));
        self.serial += 1;
        let id = old.as_ref().map_or(self.serial, |o| o.id);
        list.insert(0, Recent { id, generation, text: item.raw.clone(), name: item.display_name().to_owned(), rarity: item.rarity.clone(), ninja, trade: String::new() });
        list.truncate(RECENT_MAX);
    }

    /// Records the trade estimate of a check (none: the last search found nothing to go by).
    /// Whether that changed anything.
    pub(super) fn note_trade(&mut self, game: Game, generation: u64, value: Option<String>) -> bool {
        let Some(r) = self.lists[game as usize].iter_mut().find(|r| r.generation == generation) else { return false };
        let value = value.unwrap_or_default();
        let changed = r.trade != value;
        r.trade = value;
        changed
    }

    /// Records what newer poe.ninja prices say about a check (none: they do not list it).
    /// Whether that changed anything.
    pub(super) fn note_ninja(&mut self, game: Game, generation: u64, value: Option<String>) -> bool {
        let Some(r) = self.lists[game as usize].iter_mut().find(|r| r.generation == generation) else { return false };
        let value = value.unwrap_or_default();
        let changed = r.ninja != value;
        r.ninja = value;
        changed
    }

    /// The list of a game as the panel shows it; `current` is the generation of the check shown.
    pub(super) fn view(&self, game: Game, current: Option<u64>) -> Vec<RecentCheck> {
        self.lists[game as usize]
            .iter()
            .map(|r| RecentCheck {
                id: r.id,
                name: r.name.clone(),
                rarity: translate::rarity(&r.rarity),
                worth: if r.trade.is_empty() { r.ninja.clone() } else { r.trade.clone() },
                current: current == Some(r.generation),
            })
            .collect()
    }

    /// The copied text of an item on a game's list.
    pub(super) fn text(&self, game: Game, id: u64) -> Option<&str> {
        self.lists[game as usize].iter().find(|r| r.id == id).map(|r| r.text.as_str())
    }
}

impl PriceState {
    pub fn new(cache_dir: std::path::PathBuf) -> PriceState {
        PriceState {
            price_cache: Arc::new(DataCache::for_prices(cache_dir)),
            schema: [None, None],
            schema_loading: [false; 2],
            session_applied: None,
            session_refused: None,
            league_pick: [false; 2],
            price_error: [None, None],
            footer_tick: 0,
            recent: RecentList::default(),
            poeprices_gone: false,
            shelf: Shelf::default(),
        }
    }
}

pub(super) fn run_search(client: &TradeClient, league: &str, body: &Body, count: usize) -> Result<Found, NetError> {
    match body {
        Body::Exchange(b) => {
            let r = client.exchange(league, b)?;
            let search = SearchResult { id: r.id, total: r.total, ..SearchResult::default() };
            Ok(Found { search, fetched: 0, listings: Vec::new(), fetch_error: None, exchange: r.listings, bulk: true, wanted: body.wanted() })
        }
        Body::Search(b) => {
            let search = client.search(league, b)?;
            let page = search.page(0, count).to_vec();
            // A fetch that stops early keeps what it has; the rest can be loaded once the limit clears.
            let got = client.fetch_many(&page, &search.id);
            let fetched = page.len() - got.remaining.len();
            Ok(Found { search, fetched, listings: got.listings, fetch_error: got.error, exchange: Vec::new(), bulk: false, wanted: None })
        }
    }
}

pub(super) fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Removes a secret from text that is about to be shown or logged. The network crate already
/// does this for the session; this is the second lock on the same door.
pub fn scrub_secret(text: String, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() && text.contains(s) => text.replace(s, "<redacted>"),
        _ => text,
    }
}

const SIGN_IN_HINT: &str = "Sign in under Settings → General";
const SIGN_IN_AGAIN_HINT: &str = "Sign in again under Settings → General";

/// The league to default to: the trade site's answer, else poe.ninja's.
pub(super) fn current_league(client: &TradeClient, ninja: Option<&NinjaClient>, game: Game) -> Result<String, String> {
    let from_trade = client.default_league().map_err(|e| error_text(&e)).and_then(|l| l.map(|l| l.id).ok_or_else(|| "the trade site lists no leagues".to_owned()));
    from_trade.or_else(|trade_error| match ninja.map(|n| n.default_league(game)) {
        Some(Ok(Some(l))) => Ok(l.name),
        Some(Ok(None)) => Err(format!("{trade_error}; poe.ninja lists no leagues either")),
        Some(Err(e)) => Err(format!("{trade_error}; poe.ninja: {e}")),
        None => Err(trade_error),
    })
}

pub(super) fn error_text(e: &NetError) -> String {
    match e {
        NetError::Offline(_) => "The trade site is unreachable. Check your connection.".into(),
        NetError::Api { message, .. } => message.clone(),
        NetError::Http { status: 400, message } => format!("The trade site rejected this search: {message}"),
        NetError::Http { status: 403, .. } => "The trade site refused the request. It may be down for maintenance.".into(),
        NetError::SessionRequired => format!("This needs your pathofexile.com session. {SIGN_IN_HINT}."),
        NetError::SessionExpired => format!("The trade site refused your session. Try again; if it stays that way: {SIGN_IN_AGAIN_HINT}."),
        NetError::RateLimited { retry_after, .. } => format!("Rate limited by the trade site: wait {}.", fmt_span(retry_after.as_secs().max(1) as i64)),
        other => other.to_string(),
    }
}

fn site_url(r: &Results) -> String {
    if r.bulk { sextant_core::trade_exchange_url(r.game, &r.league, &r.id) } else { sextant_core::trade_site_url(r.game, &r.league, &r.id) }
}

/// What the sellers of a bulk search ask for one: those whose stock is short of a single lot
/// sell nothing at that price, so they only count when there is nobody else.
fn bulk_prices(rows: &[ListingRow]) -> Vec<Money> {
    let of = |sells: bool| -> Vec<Money> { rows.iter().filter(|r| !sells || r.offers.first().is_none_or(|o| o.lots > 0)).filter_map(|r| r.price.clone()).collect() };
    Some(of(true)).filter(|prices| !prices.is_empty()).unwrap_or_else(|| of(false))
}

/// Rows, notes, the price summary and the "more" state for a result set.
pub(super) fn results_view(r: &mut Results, rates: Option<&Rates>, direct_whisper: bool) -> (SearchView, Option<Summary>) {
    let now = unix_now();
    let opts = RowOpts { direct_whisper, confirm: r.confirm.as_deref(), league: &r.league };
    let (rows, summary): (Vec<ListingRow>, Option<Summary>) = if r.bulk {
        let rows = exchange_rows(&r.exchange, now, r.wanted, opts);
        let summary = summarize(&bulk_prices(&rows), rates);
        (rows, summary)
    } else {
        let (rows, index) = listing_rows(&r.listings, now, opts);
        r.row_index = index;
        (rows, summarize_asks(&super::value::asks(&r.listings, now), rates))
    };
    r.summary = summary.clone();
    let mut notes: Vec<(String, Tone)> = Vec::new();
    if r.search.inexact {
        notes.push(("The trade site relaxed this search: not every listing matches every filter.".into(), Tone::Warn));
    }
    if let Some(n) = &r.fetch_note {
        notes.push((n.clone(), Tone::Warn));
    }
    let gone = r.listings.iter().filter(|l| l.gone).count();
    if gone > 0 {
        notes.push((format!("{gone} listing{} sold or removed since the search; not counted in the estimate.", if gone == 1 { " was" } else { "s were" }), Tone::Neutral));
    }
    if let Some(n) = summary.as_ref().and_then(|s| s.note.clone()) {
        notes.push((format!("Estimate: {n}."), Tone::Neutral));
    }
    if r.bulk && r.wanted.is_some() {
        let short = rows.iter().filter(|row| row.offers.first().is_some_and(|o| !o.covers)).count();
        if short > 0 {
            notes.push((format!("{short} seller{} cannot fill the whole quantity; the lots shown are what their stock allows.", if short == 1 { "" } else { "s" }), Tone::Neutral));
        }
    }
    let remaining = r.search.remaining_after(r.fetched);
    let view = SearchView {
        status: SearchStatus::Done,
        total: r.total.min(u32::MAX as u64) as u32,
        listings: rows,
        histogram: summary.as_ref().map(|s| s.histogram.clone()).unwrap_or_default(),
        histogram_title: summary.as_ref().map(|s| format!("Asking prices in {} · {} {}", currency_short(&s.median.currency), s.sample, if s.sample == 1 { "listing" } else { "listings" })).unwrap_or_default(),
        can_load_more: remaining > 0,
        remaining: remaining as u32,
        not_returned: if r.bulk { 0 } else { r.search.not_returned().min(u32::MAX as u64) as u32 },
        notes,
    };
    (view, summary)
}

/// The estimate card of the trade search.
const TRADE: &str = "Trade";

/// The stash price note that asks `m`: buyout, in the trade site's currency id.
pub(super) fn price_note(m: &Money) -> String {
    format!("~b/o {} {}", fmt_amount(m.amount), m.currency)
}

/// `bulk`: the item is priced on the exchange, where a stack's note is not this unit price.
pub(super) fn trade_estimate(s: &Summary, total: u64, stack: Option<u32>, bulk: bool) -> Estimate {
    let cur = currency_short(&s.median.currency).to_owned();
    let mut detail = if s.sample < 3 { format!("only {} asking", if s.sample == 1 { "1 seller".to_owned() } else { format!("{} sellers", s.sample) }) } else if s.low == s.high { format!("{} of {total} listings", s.sample) } else { format!("{}–{} {cur} · {} of {total} listings", fmt_amount(s.low), fmt_amount(s.high), s.sample) };
    if let Some(n) = stack.filter(|n| *n > 1) {
        detail = format!("stack of {n} ≈ {} {cur} · {detail}", fmt_amount(s.median.amount * f64::from(n)));
    }
    // One or two asking prices nobody has paid are a wish, not a market.
    let tone = if s.sample < 3 { Tone::Warn } else { Tone::Accent };
    let note = if bulk { String::new() } else { price_note(&s.median) };
    Estimate { source: TRADE.into(), value: format!("≈ {} {cur}", fmt_amount(s.median.amount)), detail, tone, note, ..Estimate::default() }
}

pub(super) fn upsert(list: &mut Vec<Estimate>, e: Estimate) {
    match list.iter_mut().find(|x| x.source == e.source) {
        Some(slot) => *slot = e,
        None => list.push(e),
    }
}

/// The item as poe.ninja's index wants it described.
fn priced_item(item: &ParsedItem) -> PricedItem<'_> {
    let frame_type = match item.rarity {
        Rarity::Normal => 0,
        Rarity::Magic => 1,
        Rarity::Rare => 2,
        Rarity::Unique if item.flags.relic => 9,
        Rarity::Unique => 3,
        Rarity::Gem => 4,
        Rarity::Currency => 5,
        Rarity::DivinationCard => 6,
        Rarity::Quest => 7,
        Rarity::Other(_) => 0,
    };
    let named = matches!(item.rarity, Rarity::Unique | Rarity::Rare);
    PricedItem {
        name: if named { item.name.as_deref().unwrap_or("") } else { "" },
        type_line: if named { &item.base_type } else { item.display_name() },
        base_type: &item.base_type,
        frame_type,
        identified: !item.flags.unidentified,
        hints: LookupHints {
            links: item.sockets.as_ref().map(|s| s.links).filter(|l| *l >= 5).map(|l| l as u8),
            variant: None,
            gem_level: item.gem.as_ref().map(|g| g.level.unwrap_or(1)),
            // The game leaves the quality line out at 0%. Unsaid, a gem without quality would be
            // priced as the 20% one most of them are.
            gem_quality: item.gem.as_ref().map(|_| item.quality.unwrap_or(0).max(0) as u32),
            corrupted: Some(item.flags.corrupted),
            map_tier: item.map.as_ref().and_then(|m| m.tier),
            item_level: item.item_level,
            relic: Some(item.flags.relic),
            // poe.ninja keeps no prices of Path of Exile 2's cultivated uniques.
            foulborn: item.flags.foulborn && item.game == Game::Poe1,
            // Uniques that exist in several variants are told apart by their modifier lines.
            mod_lines: item.modifiers.iter().flat_map(|m| m.text.lines().map(str::to_owned)).collect(),
        },
    }
}

/// The profile a check of `item` starts with: the one set for its kind, else the default.
pub(super) fn start_profile(pc: &crate::config::PriceCheck, item: &ParsedItem) -> Profile {
    sextant_core::CheckKind::of(item)
        .into_iter()
        .find_map(|k| pc.kind_profiles.get(k.id()).filter(|p| !p.trim().is_empty()))
        .map(|p| translate::profile_from(p))
        .unwrap_or_else(|| translate::profile_from(&pc.default_profile))
}

/// What the settings add to a fresh search.
pub(super) fn apply_preferences(pc: &crate::config::PriceCheck, item: &ParsedItem, q: &mut PriceQuery) {
    let (gear, clean) = (item.rarity.is_gear(), !item.flags.corrupted && !item.flags.mirrored);
    if pc.exclude_corrupted && clean && (gear || item.gem.is_some()) {
        q.filters.corrupted = Some(false);
        if gear {
            q.filters.mirrored = Some(false);
        }
    }
    if pc.include_item_level
        && let Some(l) = item.useful_item_level()
        && gear
        && item.rarity != Rarity::Unique
    {
        q.filters.item_level = RangeFilter::at_least(f64::from(l));
    }
}

/// What the price check settings make of a fresh search of `game`, with the site's filter list
/// and trade data when they are loaded.
pub(super) fn query_defaults(pc: &crate::config::PriceCheck, game: Game, schema: Option<&FilterSchema>, data: Option<&GameData>) -> QueryDefaults {
    let ctx = ViewCtx { schema, data, pinned: &[] };
    // A currency the game's trade site does not offer would make every search fail.
    let currency = Some(pc.price_currency.trim().to_lowercase()).filter(|c| !c.is_empty() && translate::currency_choices(game, &ctx).iter().any(|(id, _)| id == c));
    QueryDefaults {
        status: translate::status_from(&pc.status, pc.online_only, pc.instant_buyout_only),
        listed_within: translate::listed_within_from(&pc.listed_within),
        price_currency: currency,
        collapse_by_account: pc.collapse_by_account,
        quick_min_fraction: f64::from(pc.min_roll_percent) / 100.0,
        broad_min_fraction: f64::from(pc.broad_roll_percent) / 100.0,
        exact_sets_max: pc.exact_sets_max,
        exchange_have: pc.exchange_have.iter().map(|h| h.trim().to_lowercase()).filter(|h| !h.is_empty()).collect(),
    }
}

/// The search a check of `item` with `profile` starts with: the profile's suggestion, what the
/// settings add, and for Quick the modifiers that matter most.
pub(super) fn suggest_query(pc: &crate::config::PriceCheck, item: &ParsedItem, profile: Profile, defaults: &QueryDefaults) -> PriceQuery {
    let mut q = PriceQuery::suggest(item, profile, defaults);
    apply_preferences(pc, item, &mut q);
    if profile == Profile::QuickPrice {
        super::value::tick_key_rows(item, &mut q);
    }
    q
}

/// The currency small prices of a game are given in.
fn primary_currency(game: Game) -> &'static str {
    if game == Game::Poe1 { "chaos" } else { "exalted" }
}

/// A poe.ninja price in the currency people would ask for it: divines from one divine up.
fn ninja_price(entry: &PriceEntry, game: Game) -> Option<(f64, &'static str)> {
    let primary = primary_currency(game);
    let unit = |id: &str| entry.value.in_currency(id).filter(|v| *v > 0.0);
    match (unit("divine"), unit(primary)) {
        (Some(d), _) if d >= 1.0 => Some((d, "divine")),
        (_, Some(p)) => Some((p, primary)),
        (Some(d), None) => Some((d, "divine")),
        (None, None) => unit("chaos").map(|c| (c, "chaos")),
    }
}

/// What an unidentified unique can turn out to be, dearest first.
pub fn unique_candidates(item: &ParsedItem, prices: &PriceIndex) -> Vec<Candidate> {
    if item.rarity != Rarity::Unique || !item.flags.unidentified {
        return Vec::new();
    }
    prices
        .uniques_on_base(&item.base_type)
        .into_iter()
        .map(|e| Candidate { name: e.name.clone(), price: ninja_price(e, item.game).map(|(v, c)| format!("≈ {} {}", fmt_amount(v), currency_short(c))).unwrap_or_default(), unsure: e.confidence == Confidence::Low })
        .collect()
}

/// What poe.ninja thinks the item is worth, or why it has no price for it.
pub fn ninja_estimate(item: &ParsedItem, prices: &PriceIndex) -> Result<Estimate, String> {
    let found = match prices.price_item(&priced_item(item)) {
        Ok(found) => found,
        // Said of every rare there is, so in a few words.
        Err(Unpriced::RareGear) => return Err("poe.ninja does not price rare items.".into()),
        Err(Unpriced::MagicGear) => return Err("poe.ninja does not price magic items.".into()),
        Err(Unpriced::RolledTablet) => return Err("poe.ninja has one price for all rolls of this tablet, so it is left out.".into()),
        Err(Unpriced::NormalGear) => return Err("poe.ninja has no base price for this normal item.".into()),
        Err(Unpriced::UnidentifiedUnique) => return Err("poe.ninja cannot price an unidentified unique.".into()),
        Err(Unpriced::UnknownUnique) => return Err("poe.ninja has no price for this unique.".into()),
        Err(Unpriced::UnknownGem) => return Err("poe.ninja has no price for this gem.".into()),
        Err(Unpriced::UnknownMap) => return Err("poe.ninja has no price for this map.".into()),
        Err(Unpriced::UnknownClusterJewel) => return Err("poe.ninja has no price for this cluster jewel.".into()),
        Err(Unpriced::NotListed) => return Err("poe.ninja does not list this item.".into()),
    };
    let entry = found.entry;
    let primary = primary_currency(item.game);
    let count = item.stack_size.as_ref().map(|s| s.count).filter(|c| *c > 1);
    let unit = |id: &str| entry.value.in_currency(id).filter(|v| *v > 0.0);
    let (amount, currency) = ninja_price(entry, item.game).ok_or("poe.ninja lists this item without a price.")?;
    let mut detail = Vec::new();
    if let Some(n) = count {
        detail.push(format!("stack of {n} ≈ {} {}", fmt_amount(amount * n as f64), currency_short(currency)));
    }
    if currency == "divine"
        && let Some(p) = unit(primary)
    {
        detail.push(format!("{} {}", fmt_amount(p), currency_short(primary)));
    }
    if let Some(v) = entry.variant.as_deref().filter(|v| !v.is_empty()) {
        detail.push(v.to_owned());
    }
    if let Some(n) = entry.listing_count {
        detail.push(format!("{n} listed"));
    }
    let low = entry.confidence == Confidence::Low;
    if low {
        detail.push("low confidence".into());
    }
    let mut notes = Vec::new();
    if found.ambiguous {
        notes.push("poe.ninja lists several variants of this item at different prices and nothing here tells them apart. Treat this as a guess.".to_owned());
    }
    // A Watcher's Eye or The Dark Monarch is worth what its own modifiers are worth.
    if entry.mods_vary {
        notes.push("The modifiers of this unique differ from one to the next, and poe.ninja has one price for all of them. Go by the listings with yours.".to_owned());
    }
    if prices.stale {
        let why = if prices.is_refreshing() { "newer ones are being loaded" } else { "refreshing them failed" };
        notes.push(format!("These prices are {}; {why}.", prices_age(prices).unwrap_or_else(|| "of unknown age".to_owned())));
    }
    Ok(Estimate {
        source: "poe.ninja".into(),
        value: format!("≈ {} {}", fmt_amount(amount), currency_short(currency)),
        detail: detail.join(" · "),
        tone: if low || found.ambiguous || entry.mods_vary || prices.stale { Tone::Warn } else { Tone::Good },
        trend: super::extra::entry_trend(item.game, prices, entry).map(|t| t.points.into_iter().map(|v| v as f32).collect()).unwrap_or_default(),
        notes,
        parts: Vec::new(),
        note: String::new(),
    })
}

/// Whether poe.ninja's price says all there is to say about what the item costs in `league`, so
/// that a check need not search the trade site by itself. Not for anything whose worth is in its
/// own modifiers or rolls, nor where the price is old, thin or a guess.
pub(super) fn ninja_settles(item: &ParsedItem, prices: &PriceIndex, league: &str) -> bool {
    if prices.league != league || prices.stale || item.flags.unidentified {
        return false;
    }
    let priced = priced_item(item);
    let Ok(found) = prices.price_item(&priced) else { return false };
    let entry = found.entry;
    if found.ambiguous || entry.mods_vary || entry.confidence == Confidence::Low || ninja_price(entry, item.game).is_none() {
        return false;
    }
    match item.rarity {
        Rarity::DivinationCard => true,
        // Traded in bulk: one is like the next.
        Rarity::Currency | Rarity::Normal => entry.trade_id.is_some(),
        // The closest entry is found for a gem; only its own level and quality will do.
        Rarity::Gem => {
            let hints = &priced.hints;
            item.gem.as_ref().is_some_and(|g| !g.imbued) && entry.gem_level == hints.gem_level && entry.gem_quality.unwrap_or(0) == hints.gem_quality.unwrap_or(0) && entry.corrupted == item.flags.corrupted
        }
        // Ranges are only known from the advanced copy: without its annotation a modifier may
        // have rolled anything (and what was socketed or added since never has one).
        Rarity::Unique => {
            let fixed = |m: &sextant_core::Modifier| m.info.is_some() && m.ranges.iter().flatten().all(|r| r.min == r.max);
            !item.flags.corrupted && entry.links == priced.hints.links && item.modifiers.iter().all(fixed)
        }
        _ => false,
    }
}

/// The poeprices.info prediction as an estimate card, with what the service says about it.
pub fn poeprices_estimate(e: &PriceEstimate) -> Option<Estimate> {
    if e.max <= 0.0 {
        return None;
    }
    let cur = currency_short(&e.currency).to_owned();
    let low = e.is_low_confidence();
    let mut notes: Vec<String> = Vec::new();
    if let Some(w) = e.warning.as_deref().filter(|w| !w.trim().is_empty()) {
        notes.push(format!("poeprices.info warns: {}", w.trim()));
    }
    let parts = e.explanation_percent().into_iter().filter(|(_, share)| *share >= 1.0).take(5).map(|(stat, share)| (stat.trim_start_matches("(pseudo) ").to_owned(), (share / 100.0) as f32)).collect();
    Some(Estimate {
        source: "poeprices.info".into(),
        value: format!("{}–{} {cur}", fmt_amount(e.min), fmt_amount(e.max)),
        detail: format!("confidence {:.0}%{}", e.confidence, if low { " · unreliable" } else { "" }),
        tone: if low { Tone::Warn } else { Tone::Info },
        trend: Vec::new(),
        notes,
        parts,
        note: String::new(),
    })
}

/// How old prices are (`2h 5m old`, to the minute); `None` when that is unknown: they were
/// saved by a clock far ahead of this one.
fn prices_age(index: &PriceIndex) -> Option<String> {
    let age = i64::try_from(index.age().as_secs()).ok().filter(|a| *a < 365 * 24 * 3600)?;
    Some(format!("{} old", fmt_span(age - age % 60)))
}

/// The line under the price panel: where the prices come from, how old they are, and what is
/// missing from them.
pub fn price_footer(index: &PriceIndex) -> (String, Tone) {
    let age = match prices_age(index) {
        Some(_) if index.age().as_secs() < 90 => "just updated".to_owned(),
        Some(age) => age,
        None => "of unknown age".to_owned(),
    };
    let mut parts = vec![format!("poe.ninja · {} · prices {age}", index.league)];
    let mut tone = Tone::Neutral;
    if let Some(e) = index.refresh_error.as_ref().filter(|_| index.stale) {
        tone = Tone::Warn;
        parts.push(format!("out of date: refreshing failed ({e})"));
    } else if index.is_refreshing() {
        parts.push("loading newer ones".to_owned());
    }
    if !index.type_errors.is_empty() {
        tone = Tone::Warn;
        let names: Vec<&str> = index.type_errors.iter().map(|(t, _)| t.as_str()).collect();
        parts.push(format!("failed to download: {} ({})", names.join(", "), index.type_errors[0].1));
    }
    // Named as people say them (`Kalguuran Rune`), and only the first few: a league often has
    // several kinds poe.ninja lists nothing for.
    let absent: Vec<String> = index.missing_types.iter().filter(|t| !index.type_errors.iter().any(|(e, _)| e == *t)).map(|t| super::extra::category_label(t)).collect();
    const NAMED: usize = 3;
    match absent.len() {
        0 => {}
        n if n <= NAMED + 1 => parts.push(format!("no data for: {}", absent.join(", "))),
        n => parts.push(format!("no data for: {} and {} more", absent[..NAMED].join(", "), n - NAMED)),
    }
    (parts.join(" · "), tone)
}

/// How long the price service is left alone after this failure: as long as it asks for, and no less than
/// between two ordinary refreshes. Without a network nothing reaches it, so that is tried again
/// soon.
pub(super) fn price_wait(e: &NetError) -> Duration {
    if e.is_offline() { Duration::from_secs(2 * 60) } else { super::PRICE_REFRESH.max(e.retry_after().unwrap_or_default()) }
}

/// Whether no prices of `league` are loaded, only none at all or another league's.
pub(super) fn none_loaded(loaded: Option<&PriceIndex>, league: &str) -> bool {
    loaded.is_none_or(|p| p.league != league)
}

/// Lets go of old prices that were to be used during a load when the league was changed since:
/// they are not this league's.
pub(super) fn drop_other_league(loaded: &mut Option<Arc<PriceIndex>>, league: &str) {
    loaded.take_if(|p| p.is_refreshing() && p.league != league);
}

/// Whether loading `league`'s prices now would only bring `held` back unchanged: the copy on disk
/// is the same one, and it is used without asking the network for as long as it is this young.
pub(super) fn still_fresh(held: &PriceIndex, league: &str) -> bool {
    held.league == league && !held.stale && held.age() < super::PRICE_REFRESH
}

/// Loads a league's prices on a worker thread: always ends with one [`Done::Prices`]. With
/// `none_yet`, old ones on disk are posted first, so that a check need not wait for the network.
pub(super) fn load_prices(ninja: &sextant_net::NinjaClient, cache: &DataCache, game: Game, league: String, none_yet: bool, post: impl Fn(Done)) {
    let kept = |index| {
        if none_yet {
            post(Done::KeptPrices { game, index });
        }
    };
    let (result, wait) = match ninja.price_index_kept_first(cache, game, &league, kept) {
        Ok((index, failed)) => (Ok(Box::new(index)), failed.as_ref().map(price_wait)),
        Err(e) => (Err(e.to_string()), Some(price_wait(&e))),
    };
    post(Done::Prices { game, league, result, wait });
}

/// Puts what poe.ninja's prices say about the open check into the panel, in place of what
/// older prices said.
fn show_ninja(s: &mut PanelState, estimate: Result<Estimate, String>, candidates: Vec<Candidate>) {
    s.est_notes.retain(|(key, _, _)| key != "ninja");
    match estimate {
        // In front, where it is when the prices were there from the start.
        Ok(e) if s.estimates.iter().all(|x| x.source != e.source) => s.estimates.insert(0, e),
        Ok(e) => upsert(&mut s.estimates, e),
        Err(why) => {
            s.estimates.retain(|x| x.source != "poe.ninja");
            if candidates.is_empty() {
                s.set_note("ninja", why, Tone::Neutral);
            }
        }
    }
    s.candidates = candidates;
}

/// Keeps a failed price load from being started again by the next view that finds no prices.
#[derive(Default)]
pub(super) struct PriceHold(Option<(String, Instant, Duration)>);

impl PriceHold {
    /// Notes how a load of `league` ended: `wait` is [`price_wait`] of its failure.
    pub(super) fn note(&mut self, league: &str, wait: Option<Duration>, now: Instant) {
        self.0 = wait.map(|w| (league.to_owned(), now, w));
    }

    /// Whether prices of `league` may be asked for.
    pub(super) fn allows(&self, league: &str, now: Instant) -> bool {
        self.0.as_ref().is_none_or(|(l, at, wait)| l != league || now.saturating_duration_since(*at) >= *wait)
    }

    /// Whether a failed load is due again. Says so once.
    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        self.0.take_if(|(_, at, wait)| now.saturating_duration_since(*at) >= *wait).is_some()
    }

    /// `Sextant tries again in 15 minutes.`
    pub(super) fn note_text(&self) -> String {
        let wait = self.0.as_ref().map_or(super::PRICE_REFRESH, |(_, _, wait)| *wait);
        let minutes = wait.as_secs().div_ceil(60).max(1);
        format!("Sextant tries again in {minutes} {}.", if minutes == 1 { "minute" } else { "minutes" })
    }
}

impl Engine {
    pub(super) fn on_done(&mut self, done: Done) {
        match done {
            Done::SavedData { game, data } => {
                self.take_data(game, data);
                self.ensure_filters(game);
            }
            Done::Data { game, result } => {
                // Asked for along with the saved copy, and not again if that failed.
                let refreshed = result.as_ref().is_ok_and(|l| l.refreshed);
                self.on_data(game, result);
                if !refreshed {
                    self.ensure_filters(game);
                }
            }
            Done::Prices { game, league, result, wait } => self.on_prices(game, league, result, wait),
            Done::KeptPrices { game, index } => self.on_kept_prices(game, index),
            Done::Live(news) => self.on_live(news),
            Done::Icons(got) => self.on_icons(got),
            Done::Secrets(opened) => {
                self.on_secrets(opened);
                self.sync_trade_session();
            }
            Done::SignedIn(result) => {
                self.on_signed_in(result);
                self.sync_trade_session();
            }
            Done::AccountError(text) => self.on_account_error(text),
            Done::SessionChecked { session, over } => self.on_session_checked(&session, over),
            Done::TelegramStored(result) => self.on_telegram_stored(result),
            Done::DiscordStored(result) => self.on_discord_stored(result),
            Done::StashProgress(text) => self.on_stash_progress(text),
            Done::Build(result) => self.on_build(result),
            Done::BuildJob(job) => self.on_build_job(job),
            Done::TreeArt { key, result } => self.on_tree_art(key, result),
            Done::Reference { game, result } => self.on_reference(game, result),
            Done::Locale { game, language, result } => self.on_locale(game, language, result),
            Done::Tree { key, result } => self.on_tree(key, result),
            Done::Pob(news) => self.on_pob(news),
            Done::Sales { game, league, account, manual, result } => self.on_sales(game, league, account, manual, result),
            Done::UsageSent { report, at, result } => self.on_usage_sent(report, at, result),
            Done::Stash { league, result } => self.on_stash(league, result),
            Done::StashSaved(saved) => self.on_stash_saved(*saved),
            Done::StashCompared { pair, result } => self.on_stash_compared(pair, result),
            Done::Leagues { game, names } => self.ui.update_settings(move |s| s.leagues[game as usize] = names),
            Done::Filters { game, result } => self.on_filters(game, result),
            Done::DefaultLeague { game, result } => self.on_default_league(game, result),
            Done::Found { market, generation, serial, result } => self.on_found(market, generation, serial, result),
            Done::More { market, generation, search, asked, result } => self.on_more(market, generation, &search, asked, result),
            Done::Acted { market, generation, listing, seller, confirmed, result } => self.on_acted(market, generation, listing, seller, confirmed, result),
            Done::Refetched { market, generation, row, act, listing, result } => self.on_refetched(market, generation, row, act, listing, result),
            Done::Tested { alive, index, result } => self.on_tested(alive, index, result),
            Done::Similar { generation, of, found } => self.on_similar(generation, &of, &found),
            Done::Estimate { generation, result } => {
                let outcome = match result {
                    Ok(e) => poeprices_estimate(&e).ok_or_else(|| "poeprices.info has no estimate for this item.".to_owned()),
                    Err(e) if e.contains(sextant_net::SERVICE_GONE) => {
                        // Its address shows someone else's page: the item text is not sent there again.
                        self.px.poeprices_gone = true;
                        crate::status::warn("poeprices", "poeprices.info", "poeprices.info returned a web page instead of estimates, so it will not be queried again until Sextant restarts.", "Turn it off in Settings → Price check.");
                        Err("poeprices.info is not responding as a price service and has been paused until restart.".to_owned())
                    }
                    Err(e) => {
                        crate::status::warn("poeprices", "poeprices.info", format!("No estimate: {e}"), "");
                        Err(format!("poeprices.info gave no estimate: {e}"))
                    }
                };
                if outcome.is_ok() {
                    crate::status::ok("poeprices", "poeprices.info", "Working.");
                }
                self.ui.update_panel(move |s| {
                    if s.generation == generation {
                        match outcome {
                            Ok(est) => upsert(&mut s.estimates, est),
                            Err(note) => s.set_note("poeprices", note, Tone::Neutral),
                        }
                    }
                });
            }
        }
    }

    /// The rules maps of `game` are checked with: the settings' own rules (plain text, or
    /// `/…/` for a regular expression), the active build's map profile, then the built-in
    /// catalogue. Empty when the check is switched off.
    pub(super) fn danger_rules(&self, game: Game) -> Vec<DangerRule> {
        self.map_rules(game).rules
    }

    // ---- session, leagues, filter list -------------------------------------------------------

    /// Text of a network error, safe to show: the session never appears in it.
    pub(super) fn net_text(&self, e: &NetError) -> String {
        scrub_secret(error_text(e), self.session.as_ref().map(Secret::expose))
    }

    /// Gives the trade clients the stored session (or takes it away after a sign-out), so that
    /// listings carry travel and whisper tokens and private leagues can be searched.
    pub(super) fn sync_trade_session(&mut self) {
        let refused = |s: &Secret| self.px.session_refused.as_ref().is_some_and(|r| r.expose() == s.expose());
        let want = self.session.clone().filter(|s| !refused(s));
        let same = match (&want, &self.px.session_applied) {
            (None, None) => true,
            (Some(a), Some(b)) => a.expose() == b.expose(),
            _ => false,
        };
        if same {
            return;
        }
        for game in Game::ALL {
            let mut client = (*self.g(game).client).clone();
            match client.set_session(want.clone()) {
                Ok(()) => self.g_mut(game).client = Arc::new(client),
                // The error text never holds the value.
                Err(e) => crate::status::warn("trade.session", "Trade site session", format!("The stored session cannot be used for trade searches: {e}"), format!("{SIGN_IN_AGAIN_HINT}.")),
            }
        }
        if self.g(self.active).client.has_session() {
            crate::status::ok("trade.session", "Trade site session", "Signed in: you can travel to hideouts, whisper through the trade site and search private leagues.");
        } else {
            crate::status::clear("trade.session");
        }
        self.px.session_applied = want;
        // What was found before lacks the travel links of the new session, or has the old one's.
        self.px.shelf = Shelf::default();
        for r in [&mut self.check, &mut self.parked.check].into_iter().flatten().filter_map(|c| c.results.as_mut()) {
            r.origin = None;
        }
        self.live_follow_session();
        // With a session the league list also names the account's private leagues.
        self.load_leagues();
    }

    /// Stops sending a session the site has refused, without telling the player (the caller does).
    pub(super) fn drop_trade_session(&mut self) {
        if let Some(s) = self.px.session_applied.clone() {
            self.px.session_refused = Some(s);
            self.sync_trade_session();
        }
    }

    /// Loads the trade site's filter list for `game` (cached on disk for a day).
    pub(super) fn ensure_filters(&mut self, game: Game) {
        let i = game as usize;
        if self.px.schema[i].is_some() || self.px.schema_loading[i] {
            return;
        }
        let max_age = self.cache.max_age();
        self.load_filters(game, max_age);
    }

    /// Fetches the filter list again if it is in use at all.
    pub(super) fn reload_filters(&mut self, game: Game, max_age: std::time::Duration) {
        let i = game as usize;
        if self.px.schema[i].is_some() && !self.px.schema_loading[i] {
            self.load_filters(game, max_age);
        }
    }

    fn load_filters(&mut self, game: Game, max_age: std::time::Duration) {
        self.px.schema_loading[game as usize] = true;
        let (client, cache, bus) = (self.g(game).client.clone(), (*self.cache).clone().with_max_age(max_age), self.bus.clone());
        spawn("filters", move || {
            let result = cache
                .trade_data(&client, DataKind::Filters)
                .map_err(|e| error_text(&e))
                .and_then(|doc| FilterSchema::from_json(game, &doc.body).map(|s| (Box::new(s), doc.stale)).map_err(|e| e.to_string()));
            bus.post(Msg::Done(Done::Filters { game, result }));
        });
    }

    fn on_filters(&mut self, game: Game, result: Result<(Box<FilterSchema>, bool), String>) {
        let i = game as usize;
        self.px.schema_loading[i] = false;
        let key = format!("filters.{}", game.label());
        match result {
            Ok((schema, stale)) => {
                let count = schema.filters().count();
                self.px.schema[i] = Some(Arc::new(*schema));
                if stale {
                    crate::status::warn(&key, "Trade filter list", format!("{}: using an old copy of the trade site's filter list ({count} {}); refreshing it failed.", game.label(), if count == 1 { "filter" } else { "filters" }), "Sextant will try refreshing it on the next start.");
                } else {
                    crate::status::ok(&key, "Trade filter list", format!("{}: {count} {}.", game.label(), if count == 1 { "filter" } else { "filters" }));
                }
                if game == self.active {
                    self.push_filter_catalog();
                }
                // An open search gains the site's option lists (currencies, categories).
                self.rebuild_check_view(game, true);
            }
            Err(e) => {
                let e = scrub_secret(e, self.session.as_ref().map(Secret::expose));
                crate::status::warn(&key, "Trade filter list", format!("{}: the trade site's filter list could not be loaded: {e}", game.label()), "Searches still work, but adding extra filters is unavailable until this loads. Sextant will retry on the next price check.");
            }
        }
    }

    /// Hands the panel the list of filters that can be added to a search.
    pub(super) fn push_filter_catalog(&self) {
        let catalog = self.px.schema[self.active as usize].as_deref().map(translate::filter_catalog).unwrap_or_default();
        self.ui.update_panel(move |s| s.filter_catalog = catalog);
    }

    /// First run, or the league setting was emptied: find the current challenge league.
    pub(super) fn ensure_league(&mut self, game: Game) {
        if self.league(game).trim().is_empty() {
            self.pick_league(game);
        }
    }

    /// At start: a league that was looked up is looked up again, so a new challenge league (or
    /// the end of one) is followed. A league the user typed is left alone.
    pub(super) fn recheck_league(&mut self, game: Game) {
        if self.cfg.leagues.is_auto(game as usize) && !is_private_league(&self.league(game)) {
            self.pick_league(game);
        }
    }

    fn pick_league(&mut self, game: Game) {
        let i = game as usize;
        if self.px.league_pick[i] {
            return;
        }
        self.px.league_pick[i] = true;
        let (client, ninja, bus) = (self.g(game).client.clone(), self.ninja.clone(), self.bus.clone());
        spawn("league", move || {
            let result = current_league(&client, ninja.as_deref(), game);
            bus.post(Msg::Done(Done::DefaultLeague { game, result }));
        });
    }

    fn on_default_league(&mut self, game: Game, result: Result<String, String>) {
        self.px.league_pick[game as usize] = false;
        let current = self.league(game);
        let rechecked = !current.trim().is_empty();
        if rechecked && !self.cfg.leagues.is_auto(game as usize) {
            // Set by hand in the meantime.
            return;
        }
        let key = format!("league.{}", game.label());
        if rechecked {
            match &result {
                // Still the current league: nothing to say.
                Ok(name) if *name == current => return,
                Ok(name) => {
                    crate::status::ok(&key, &format!("{} league", game.label()), format!("Following the current league: {name} (was {current}). Change it in Settings → {}.", game.label()));
                    self.toast(format!("{}: {name} is the current league now; prices and searches use it.", game.label()), Tone::Info, 8);
                    self.cfg.leagues.set(game as usize, name.clone(), true);
                    self.save_config();
                    self.refresh_prices(game);
                    // A new league is where new modifiers and items come from.
                    self.data_outdated(game);
                    if game == self.active {
                        self.sync_game();
                    }
                    self.league_changed(game, &current);
                }
                // Offline or the sites are down: keep what was found last time.
                Err(_) => {}
            }
            return;
        }
        let name = match result {
            Ok(name) => {
                crate::status::ok(&key, &format!("{} league", game.label()), if name == "Standard" { format!("No challenge league is running: using Standard. Change it in Settings → {}.", game.label()) } else { format!("Using {name}, the current challenge league. Change it in Settings → {}.", game.label()) });
                self.toast(format!("{0}: prices and searches use the {name} league. Change it in Settings → {0}.", game.label()), Tone::Info, 6);
                name
            }
            Err(e) => {
                crate::status::warn(&key, &format!("{} league", game.label()), format!("The current league could not be found ({e}); using Standard."), format!("Set your league in Settings → {}.", game.label()));
                self.toast(format!("{0}: could not find the current league; using Standard. Set yours in Settings → {0}.", game.label()), Tone::Warn, 8);
                "Standard".to_owned()
            }
        };
        self.cfg.leagues.set(game as usize, name.clone(), true);
        self.save_config();
        self.refresh_prices(game);
        if game == self.active {
            self.sync_game();
        }
        // An item checked before the league was known was waiting for it.
        if let Some(c) = self.check.as_mut().filter(|c| c.game == game && c.league.trim().is_empty()) {
            c.league = name.clone();
            let generation = c.generation;
            self.ui.update_panel(move |s| {
                if s.generation == generation {
                    s.league = name;
                }
            });
            self.auto_search();
        }
    }

    // ---- price data ----------------------------------------------------------------------------

    /// Whether poe.ninja should be asked for this game's league right now. Says why not where
    /// the user looks for prices.
    pub(super) fn prices_wanted(&mut self, game: Game, league: &str) -> bool {
        if league.trim().is_empty() {
            self.ensure_league(game);
            return false;
        }
        if is_private_league(league) {
            self.px.price_error[game as usize] = Some(format!("poe.ninja has no prices for private leagues ({league}). Estimates come from the trade search only."));
            self.g_mut(game).prices = None;
            self.push_price_footer();
            return false;
        }
        true
    }

    /// Old prices came from disk while newer ones are being loaded. That load goes on: when it is
    /// due again and what became of it is noted when it ends, in `on_prices`.
    fn on_kept_prices(&mut self, game: Game, index: Arc<PriceIndex>) {
        let league = self.league(game);
        let ctx = self.g_mut(game);
        if index.league == league && none_loaded(ctx.prices.as_deref(), &league) {
            ctx.prices = Some(index);
            self.prices_changed(game, None);
        }
    }

    /// New prices arrived for `game`, or loading them failed.
    pub(super) fn prices_changed(&mut self, game: Game, error: Option<String>) {
        let key = format!("prices.{}", game.label());
        let league = self.league(game);
        let prices = self.g(game).prices.clone();
        let again = self.g(game).prices_hold.note_text();
        match (&error, &prices) {
            (Some(e), _) => {
                crate::status::warn(&key, "poe.ninja prices", format!("{} ({league}): {e}", game.label()), format!("Price estimates, market history and stash values are unavailable until this succeeds. {again}"));
                self.px.price_error[game as usize] = Some(format!("poe.ninja prices could not be loaded: {e}"));
            }
            (None, Some(index)) => {
                self.px.price_error[game as usize] = None;
                let (text, tone) = price_footer(index);
                if tone == Tone::Warn {
                    crate::status::warn(&key, "poe.ninja prices", format!("{}: {text}", game.label()), format!("Cached prices are still shown, marked as out of date. {again}"));
                } else {
                    crate::status::ok(&key, "poe.ninja prices", format!("{}: {text}", game.label()));
                }
            }
            (None, None) => {}
        }
        if game == self.active {
            self.refresh_trends();
            self.push_price_footer();
            // The crafting currencies show what they cost.
            self.refresh_modref();
        }
        if error.is_none() {
            self.keep_sale_rates(game);
        }
        // The income is added up with these rates.
        if game == self.active {
            self.refresh_sales_view();
        }
        self.estimate_open_check(game);
    }

    /// Gives the open check the estimate of the prices held now: it may have been made while they
    /// were still loading, or have been put aside with its game when they arrived.
    pub(super) fn estimate_open_check(&mut self, game: Game) {
        if let (Some(index), Some(c)) = (self.g(game).prices.clone(), &self.check)
            && c.game == game
            && c.league == index.league
        {
            let (generation, estimate, candidates) = (c.generation, ninja_estimate(&c.item, &index), unique_candidates(&c.item, &index));
            // Its line in the Recent list has no room to say how old a price is.
            if self.px.recent.note_ninja(game, generation, estimate.as_ref().ok().map(|e| e.value.clone())) {
                self.push_recent();
            }
            self.ui.update_panel(move |s| {
                if s.generation == generation {
                    show_ninja(s, estimate, candidates);
                }
            });
        }
    }

    /// What the panel says about its price data, for the active game.
    pub(super) fn price_note(&self, game: Game) -> (String, Tone) {
        if !self.cfg.price_check.ninja {
            return ("poe.ninja prices are turned off in Settings → Price check.".into(), Tone::Neutral);
        }
        match (&self.g(game).prices, &self.px.price_error[game as usize]) {
            (Some(index), _) => price_footer(index),
            (None, Some(e)) => (e.clone(), Tone::Warn),
            (None, None) if self.ninja.is_none() => ("The network client could not be started, so there are no poe.ninja prices.".into(), Tone::Warn),
            (None, None) => ("Loading prices from poe.ninja…".into(), Tone::Neutral),
        }
    }

    pub(super) fn push_price_footer(&self) {
        let note = self.price_note(self.active);
        self.ui.update_panel(move |s| s.price_footer = note);
    }

    fn query_defaults(&self, game: Game) -> QueryDefaults {
        let (schema, data) = (self.px.schema[game as usize].clone(), self.g(game).data.clone());
        query_defaults(&self.cfg.price_check, game, schema.as_deref(), data.as_deref())
    }

    fn suggest(&self, item: &ParsedItem, profile: Profile) -> PriceQuery {
        suggest_query(&self.cfg.price_check, item, profile, &self.query_defaults(item.game))
    }

    /// The view of a query with the game's filter list and data at hand.
    fn view_of(&self, game: Game, item: Option<&ParsedItem>, query: &PriceQuery, pinned: &[String]) -> QueryView {
        let (schema, data) = (self.px.schema[game as usize].clone(), self.g(game).data.clone());
        translate::query_view(item, query, &ViewCtx { schema: schema.as_deref(), data: data.as_deref(), pinned })
    }

    /// Derives the open search's view again. `same_search` says the query itself did not
    /// change (only the lists it is shown with), so edits not yet sent are kept in the panel.
    pub(super) fn rebuild_check_view(&mut self, game: Game, same_search: bool) {
        let Some(c) = self.check.as_ref().filter(|c| c.game == game) else { return };
        let view = self.view_of(game, Some(&c.item), &c.query, &c.pinned);
        let generation = c.generation;
        if let Some(c) = self.check.as_mut() {
            c.view = view.clone();
        }
        // The same search with longer option lists: what the user has typed and not sent stays.
        self.ui.update_panel(move |s| {
            if s.generation != generation {
            } else if same_search {
                s.refresh_query(view);
            } else {
                s.set_query(view);
            }
        });
        self.push_value();
    }

    /// Sends the active game's Recent list to the panel.
    pub(super) fn push_recent(&self) {
        let list = self.px.recent.view(self.active, self.check.as_ref().map(|c| c.generation));
        self.ui.update_panel(move |s| s.recent = list);
    }

    /// Checks an item from the Recent list again, as it was copied.
    pub(super) fn recheck(&mut self, id: u64) {
        let game = self.active;
        let Some(text) = self.px.recent.text(game, id).map(str::to_owned) else { return };
        self.check_item_text(&text, |e| format!("That item can no longer be read ({e})."));
    }

    /// The game's trade data, or a toast that it is still loading.
    fn data_or_toast(&mut self, game: Game) -> Option<Arc<GameData>> {
        let data = self.g(game).data.clone();
        if data.is_none() {
            self.ensure_data(game);
            self.toast(format!("Still loading {} trade data. Try again in a moment.", game.label()), Tone::Warn, 4);
        }
        data
    }

    /// Opens a price check of item text; `unreadable` words the notice when it does not parse.
    fn check_item_text(&mut self, text: &str, unreadable: impl FnOnce(ParseError) -> String) {
        let game = self.active;
        let Some(data) = self.data_or_toast(game) else { return };
        match self.read_item(text, game, &data) {
            Ok(item) => self.open_check(item, Tab::Price),
            Err(ItemError::Parse(e)) => self.notice(unreadable(e), Tone::Warn),
            Err(ItemError::Language(why)) => self.notice(why, Tone::Warn),
        }
    }

    /// Shows a one-line message in the panel instead of an item.
    fn notice(&mut self, text: String, tone: Tone) {
        self.generation += 1;
        self.shelve_check();
        let generation = self.generation;
        self.ui.update_panel(move |s| {
            s.set_notice(generation, text, tone);
            s.tab = Tab::Price;
        });
        self.push_recent();
        self.show_panel(false);
    }

    /// Price check, inspect, wiki, PoEDB and stash search all start by copying the hovered item.
    pub(super) fn item_action(&mut self, action: Action, held: Modifiers) {
        let game = self.active;
        let panel = matches!(action, Action::PriceCheck | Action::Inspect);
        let Some(data) = self.data_or_toast(game) else { return };
        let item = self.copy_item(held).and_then(|text| {
            self.read_item(&text, game, &data).map_err(|e| match e {
                ItemError::Parse(e) => format!("That does not look like an item ({e}). Hover over an item and try again."),
                ItemError::Language(why) => why,
            })
        });
        let item = match item {
            Ok(item) => item,
            Err(msg) if panel => return self.notice(msg, Tone::Warn),
            Err(msg) => return self.toast(msg, Tone::Warn, 4),
        };
        match action {
            Action::Wiki => self.ui.open_url(sextant_core::wiki_url(&item)),
            Action::PoeDb => self.ui.open_url(sextant_core::poedb_url(&item)),
            Action::StashSearch => {
                let name = if item.rarity == Rarity::Unique { item.display_name() } else { item.base_type.as_str() };
                self.paste("ctrl+f", &format!("\"{name}\""), false, held);
            }
            _ => self.open_check(item, if action == Action::Inspect { Tab::Inspect } else { Tab::Price }),
        }
    }

    /// `sextant check`: item text supplied from outside instead of copied from the game.
    pub(super) fn check_text(&mut self, text: String) {
        self.check_item_text(&text, |e| format!("That does not look like an item ({e})."));
    }

    /// Puts a parsed item into the panel and, if configured, searches for it right away.
    pub fn open_check(&mut self, item: ParsedItem, tab: Tab) {
        self.generation += 1;
        let generation = self.generation;
        let game = item.game;
        self.ensure_filters(game);
        let league = self.league(game);
        let mut item_view = translate::item_view(&item, &self.danger_rules(game));
        if let Some(map) = &mut item_view.map {
            self.label_map_check(game, map);
        }
        let query = self.suggest(&item, start_profile(&self.cfg.price_check, &item));
        let view = self.view_of(game, Some(&item), &query, &[]);
        let mut estimates = Vec::new();
        let mut notes: Vec<(String, String, Tone)> = Vec::new();
        let mut candidates = Vec::new();
        if self.cfg.price_check.ninja
            && let Some(prices) = &self.g(game).prices
        {
            candidates = unique_candidates(&item, prices);
            match ninja_estimate(&item, prices) {
                Ok(e) => estimates.push(e),
                Err(_) if !candidates.is_empty() => {}
                Err(why) => notes.push(("ninja".into(), why, Tone::Neutral)),
            }
        }
        // A modifier or item the trade tables do not know may be one they have gained since.
        if item.modifiers.iter().any(|m| m.stat.is_none()) {
            self.data_outdated(game);
        }
        if let Some(note) = self.locale.note.take() {
            notes.push(("locale".into(), note, Tone::Neutral));
        }
        if is_private_league(&league) && !self.g(game).client.has_session() {
            notes.push(("league".into(), format!("{league} is a private league: the trade site only shows it to a signed-in member. {SIGN_IN_HINT}."), Tone::Warn));
        }
        let footer = self.price_note(game);
        // A map with deadly mods is what Inspect is for; open there even on a price check.
        let tab = if tab == Tab::Price && item.map.is_some() && item_view.warnings.iter().any(|w| w.tone == Tone::Bad) { Tab::Inspect } else { tab };
        self.inspecting = tab == Tab::Inspect;
        let worth = estimates.first().map(|e| e.value.clone()).unwrap_or_default();
        {
            let (view, league) = (view.clone(), league.clone());
            self.ui.update_panel(move |s| {
                s.set_item(generation, item_view, view);
                s.estimates = estimates;
                s.candidates = candidates;
                s.est_notes = notes;
                s.price_footer = footer;
                s.tab = tab;
                s.league = league;
                s.game = if game == Game::Poe1 { "PoE 1".into() } else { "PoE 2".into() };
            });
        }
        if self.cfg.price_check.poeprices
            && !self.px.poeprices_gone
            && game == Game::Poe1
            && item.rarity == Rarity::Rare
            && !is_private_league(&league)
            && !league.trim().is_empty()
            && let Some(client) = self.poeprices.clone()
        {
            let (bus, league, text) = (self.bus.clone(), league.clone(), item.raw.clone());
            spawn("poeprices", move || {
                let result = client.estimate(&league, &text).map_err(|e| e.to_string());
                bus.post(Msg::Done(Done::Estimate { generation, result }));
            });
        }
        self.px.recent.remember(&item, generation, worth);
        self.shelve_check();
        self.check = Some(Check { generation, game, league, item, query, view, results: None, pinned: Vec::new(), searched: None, test: Default::default(), test_pending: false, similar: None, serial: 0 });
        self.push_recent();
        self.push_value();
        self.refresh_modref();
        self.refresh_compare();
        self.show_panel(false);
        self.auto_search();
    }

    /// Closes the open check. Its results stay at hand for the same search.
    fn shelve_check(&mut self) {
        let results = self.check.take().and_then(|c| c.results);
        self.px.shelf.keep(results, Instant::now());
    }

    /// The search a check starts with by itself, if it is turned on and could tell more than
    /// poe.ninja's price does.
    fn auto_search(&mut self) {
        let Some(c) = self.check.as_ref().filter(|_| self.cfg.price_check.auto_search) else { return };
        let settled = self.cfg.price_check.ninja && self.g(c.game).prices.as_ref().is_some_and(|p| ninja_settles(&c.item, p, &c.league));
        if settled {
            self.set_status(false, c.generation, SearchStatus::Skipped);
        } else {
            self.run_check_search(false);
        }
    }

    pub(super) fn set_status(&self, market: bool, generation: u64, status: SearchStatus) {
        self.ui.update_panel(move |s| {
            if market {
                s.market.status = status;
            } else if s.generation == generation {
                s.search.status = status;
            }
        });
    }

    fn fetch_count(&self) -> usize {
        usize::from(self.cfg.price_check.fetch_count).clamp(10, 100)
    }

    /// Starts a search unless the trade site told us to wait.
    fn start_search(&mut self, market: bool, generation: u64, game: Game, league: String, body: Body) {
        let slot = usize::from(market);
        self.pending[slot] = None;
        let serial = match self.check.as_mut().filter(|_| !market) {
            Some(c) => {
                c.serial += 1;
                c.serial
            }
            None => 0,
        };
        self.sync_trade_session();
        if league.trim().is_empty() {
            self.ensure_league(game);
            return self.set_status(market, generation, SearchStatus::Error(format!("Still finding the current league. Try again in a moment, or set your league in Settings → {}.", game.label())));
        }
        if is_private_league(&league) && !self.g(game).client.has_session() {
            return self.set_status(market, generation, SearchStatus::Error(format!("{league} is a private league: the trade site only shows it to a signed-in member. {SIGN_IN_HINT}.")));
        }
        let hold = self.retry[slot].map_or(0, |until| secs_left(until, Instant::now()));
        self.pending[slot] = Some(Pending { generation, game, league: league.clone(), body: body.clone(), waiting: hold > 0 });
        if hold > 0 {
            // `tick_retry` sends it when the time is up.
            return self.set_status(market, generation, SearchStatus::Waiting(hold));
        }
        self.set_status(market, generation, SearchStatus::Loading);
        let count = self.fetch_count();
        let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
        spawn("search", move || {
            let result = run_search(&client, &league, &body, count);
            bus.post(Msg::Done(Done::Found { market, generation, serial, result }));
        });
    }

    /// Searches for the open check. Unless the user asked for it (`ask`), the results of the same
    /// search a moment ago do.
    pub(super) fn run_check_search(&mut self, ask: bool) {
        let league = self.check.as_ref().map(|c| self.league(c.game)).filter(|l| !l.trim().is_empty());
        let Some(c) = self.check.as_mut() else { return };
        // The league changed since the item was checked (in Settings, or a new league followed):
        // search the one played now.
        let moved = league.filter(|l| *l != c.league).map(|l| c.league = l).is_some();
        // What was found out about another search does not hold for this one.
        let sent = (!c.query.is_exchange()).then(|| c.query.to_trade_json());
        if c.searched != sent || moved {
            c.searched = sent;
            c.test = Default::default();
            c.similar = None;
            let generation = c.generation;
            self.ui.update_panel(move |s| {
                if s.generation == generation {
                    s.estimates.retain(|e| e.source != super::value::SIMILAR);
                }
            });
        }
        let Some(c) = &self.check else { return };
        let body = if c.query.is_exchange() { c.query.to_exchange_json().map(Body::Exchange) } else { Some(Body::Search(c.query.to_trade_json())) };
        let (generation, game, league) = (c.generation, c.game, c.league.clone());
        match body {
            Some(body) => {
                // Another session makes what was found before useless.
                self.sync_trade_session();
                if ask || !self.reuse_results(game, &league, body.json()) {
                    self.start_search(false, generation, game, league, body);
                }
            }
            None => self.set_status(false, generation, SearchStatus::Error("This item cannot be searched on the trade site.".into())),
        }
    }

    /// Shows what the same search found a moment ago, on this check or an earlier one. Costs no
    /// request, so it works during a wait for the trade site's limits too.
    fn reuse_results(&mut self, game: Game, league: &str, body: &Value) -> bool {
        let (now, count) = (Instant::now(), self.fetch_count());
        let Some(c) = self.check.as_mut() else { return false };
        let shown = c.results.take_if(|r| r.can_stand_in(game, league, body, count, now));
        let Some(r) = shown.or_else(|| self.px.shelf.take(game, league, body, count, now)) else { return false };
        // An answer still on its way is to another search.
        c.serial += 1;
        self.pending[0] = None;
        self.show_found(r, None);
        true
    }

    /// Puts the results of a search on the open check.
    fn show_found(&mut self, results: Results, wait: Option<Duration>) {
        let Some(c) = self.check.as_mut() else { return };
        let generation = c.generation;
        let similar = results.origin.as_ref().and_then(|o| o.similar.clone());
        let before = c.results.replace(results);
        self.px.shelf.keep(before, Instant::now());
        // The row that was open is another listing now, whoever started the search (a
        // profile switch, the market test, the league arriving).
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.clear_open_row(false);
            }
        });
        self.push_results(false, generation, wait);
        match similar {
            Some(Some(found)) => self.show_similar(found),
            Some(None) => {}
            None => self.look_for_similar(),
        }
        if self.check.as_ref().is_some_and(|c| c.test_pending) {
            self.start_test();
        }
    }

    /// Applies what the user typed and ticked to the open check's query.
    pub(super) fn apply_check_edits(&mut self, generation: u64, edits: &QueryEdits) -> Result<(), String> {
        let Some(game) = self.check.as_ref().filter(|c| c.generation == generation).map(|c| c.game) else { return Err(String::new()) };
        let (schema, data) = (self.px.schema[game as usize].clone(), self.g(game).data.clone());
        let usual = self.query_defaults(game).exchange_have;
        let c = self.check.as_mut().expect("checked above");
        let ctx = ViewCtx { schema: schema.as_deref(), data: data.as_deref(), pinned: &c.pinned };
        translate::apply_edits(&mut c.query, &c.view, edits, &ctx, &usual)
    }

    pub(super) fn search(&mut self, generation: u64, edits: QueryEdits) {
        match self.apply_check_edits(generation, &edits) {
            Ok(()) => self.run_check_search(true),
            Err(e) if e.is_empty() => {}
            Err(e) => self.set_status(false, generation, SearchStatus::Error(e)),
        }
    }

    /// Adds or removes a stat, a stat group or a filter, keeping what the user had typed.
    pub(super) fn query_op(&mut self, generation: u64, edits: QueryEdits, op: QueryOp) {
        match self.apply_check_edits(generation, &edits) {
            Ok(()) => {}
            Err(e) if e.is_empty() => return,
            // A mistyped exchange currency must not block changing something else.
            Err(e) => self.toast(e, Tone::Warn, 4),
        }
        let Some(game) = self.check.as_ref().map(|c| c.game) else { return };
        if matches!(op, QueryOp::AddFilter { .. }) {
            self.ensure_filters(game);
        }
        let (schema, data) = (self.px.schema[game as usize].clone(), self.g(game).data.clone());
        let c = self.check.as_mut().expect("checked above");
        // Its rows are counted from the top, and some are about to move.
        c.test = Default::default();
        let mut pinned = std::mem::take(&mut c.pinned);
        let result = translate::apply_op(&mut c.query, &op, &ViewCtx { schema: schema.as_deref(), data: data.as_deref(), pinned: &[] }, &mut pinned);
        c.pinned = pinned;
        if let Err(e) = result {
            self.toast(e, Tone::Warn, 4);
        }
        self.rebuild_check_view(game, false);
        if matches!(op, QueryOp::AddStat(..)) {
            self.ui.update_panel(move |s| {
                if s.generation == generation {
                    s.clear_stat_search();
                }
            });
        }
    }

    /// The "add a stat" box: stats of the trade site whose text matches.
    pub(super) fn stat_search(&mut self, generation: u64, text: String) {
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation) else { return };
        let hits: Vec<StatHit> = match (&self.g(c.game).data, text.trim()) {
            (_, "") | (None, _) => Vec::new(),
            (Some(data), text) => data.search_stats(text, 40).into_iter().map(|e| StatHit { id: e.id.clone(), option: e.option, text: e.text.replace('\n', " · "), kind: e.id.split('.').next().unwrap_or("").to_owned() }).collect(),
        };
        let text = text.trim().to_owned();
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.set_stat_hits(text, hits);
            }
        });
    }

    /// Another profile for the open check. Broad keeps what the user chose and only widens the
    /// item's numbers (see [`PriceQuery::broaden`]); the others start over from their suggestion.
    pub(super) fn set_profile(&mut self, generation: u64, profile: usize, edits: QueryEdits) {
        let Some(profile) = Profile::ALL.get(profile).copied() else { return };
        // What was ticked and typed but not searched yet is part of what the user chose.
        match self.apply_check_edits(generation, &edits) {
            Err(e) if e.is_empty() => return,
            _ => {}
        }
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation) else { return };
        let fresh = self.suggest(&c.item, profile);
        let broaden = profile == Profile::Broad;
        let query = if broaden { PriceQuery::broaden(&c.query, fresh) } else { fresh };
        let game = c.game;
        let c = self.check.as_mut().expect("checked above");
        let kept_rows = broaden && query.profile == Profile::Broad && c.query.profile != Profile::CraftingBase;
        c.query = query;
        if !kept_rows {
            c.pinned.clear();
        }
        c.test = Default::default();
        self.rebuild_check_view(game, false);
        if self.cfg.price_check.auto_search {
            self.run_check_search(false);
        }
    }

    fn results_mut(&mut self, market: bool, generation: u64) -> Option<&mut Results> {
        if market { self.market.as_mut() } else { self.check.as_mut().filter(|c| c.generation == generation).and_then(|c| c.results.as_mut()) }
    }

    fn results_ref(&self, market: bool, generation: u64) -> Option<&Results> {
        if market { self.market.as_ref() } else { self.check.as_ref().filter(|c| c.generation == generation).and_then(|c| c.results.as_ref()) }
    }

    /// Redraws a result list from what the engine holds (new listings, a confirmation, a wait).
    fn push_results(&mut self, market: bool, generation: u64, wait: Option<std::time::Duration>) {
        let direct = self.cfg.price_check.direct_whisper;
        let stack = if market { None } else { self.check.as_ref().and_then(|c| c.item.stack_size.as_ref()).map(|s| s.count) };
        let Some(game) = self.results_ref(market, generation).map(|r| r.game) else { return };
        let prices = self.g(game).prices.clone();
        let Some(r) = self.results_mut(market, generation) else { return };
        let (mut view, summary) = results_view(r, prices.as_ref().map(|p| &p.rates), direct);
        let estimate = summary.map(|s| trade_estimate(&s, r.total, if r.bulk { stack } else { None }, r.bulk));
        if !market
            && let Some(c) = self.check.as_ref().filter(|c| c.generation == generation)
            && self.px.recent.note_trade(c.game, generation, estimate.as_ref().map(|e| e.value.clone()))
        {
            self.push_recent();
        }
        if let Some(wait) = wait {
            self.retry[usize::from(market)] = Some(Instant::now() + wait);
            view.status = SearchStatus::RateLimited(u32::try_from(wait.as_secs()).unwrap_or(u32::MAX).max(1));
        }
        self.ui.update_panel(move |s| {
            if market {
                s.market = view;
            } else if s.generation == generation {
                s.search = view;
                if let Some(e) = estimate {
                    upsert(&mut s.estimates, e);
                } else {
                    // The last search's number is not this one's.
                    s.estimates.retain(|e| e.source != TRADE);
                }
            }
        });
        if !market {
            self.push_value();
        }
    }

    fn on_found(&mut self, market: bool, generation: u64, serial: u64, result: Result<Found, NetError>) {
        let current = if market { self.market_generation == generation } else { self.check.as_ref().is_some_and(|c| c.wants(generation, serial)) };
        if !current {
            return;
        }
        let found = match result {
            Ok(found) => found,
            Err(e) => {
                let status = match e.retry_after() {
                    Some(wait) => {
                        let now = Instant::now();
                        self.retry[usize::from(market)] = Some(now + wait);
                        if let Some(p) = &mut self.pending[usize::from(market)] {
                            p.waiting = true;
                        }
                        SearchStatus::Waiting(secs_left(now + wait, now).max(1))
                    }
                    None => {
                        self.pending[usize::from(market)] = None;
                        SearchStatus::Error(self.net_text(&e))
                    }
                };
                if matches!(e, NetError::SessionExpired) {
                    self.session_refused();
                }
                if let Some(c) = self.check.as_mut().filter(|_| !market) {
                    c.test_pending = false;
                }
                return self.set_status(market, generation, status);
            }
        };
        let origin = self.pending[usize::from(market)].take().filter(|_| !market).map(|p| Origin { body: p.body.json().clone(), at: Instant::now(), similar: None });
        let (game, league) = match (&self.check, market) {
            (Some(c), false) => (c.game, c.league.clone()),
            // A change of game or league makes the Market tab's search another generation.
            _ => (self.active, self.league(self.active)),
        };
        let wait = found.fetch_error.as_ref().and_then(NetError::retry_after);
        let fetch_note = found.fetch_error.as_ref().map(|e| format!("Loading the listings stopped early: {}. Use “Load more” for the rest.", self.net_text(e).trim_end_matches('.')));
        if matches!(found.fetch_error, Some(NetError::SessionExpired)) {
            self.session_refused();
        }
        let results = Results {
            game,
            league,
            id: found.search.id.clone(),
            total: found.search.total,
            search: found.search,
            fetched: found.fetched,
            listings: found.listings,
            row_index: Vec::new(),
            exchange: found.exchange,
            bulk: found.bulk,
            wanted: found.wanted,
            confirm: None,
            fetch_note,
            body: if market { None } else { self.check.as_ref().and_then(|c| c.searched.clone()) },
            summary: None,
            more_pending: false,
            origin,
        };
        if market {
            self.market = Some(results);
            self.push_results(true, generation, wait);
        } else {
            self.show_found(results, wait);
        }
    }

    /// Loads the next listings of a search; `generation` is `u64::MAX` for the Market tab.
    pub(super) fn load_more(&mut self, generation: u64) {
        let market = generation == u64::MAX;
        self.sync_trade_session();
        let count = self.fetch_count();
        let Some(r) = self.results_mut(market, generation).filter(|r| !r.bulk && !r.more_pending) else { return };
        let ids = r.search.page(r.fetched, count).to_vec();
        if ids.is_empty() {
            return;
        }
        r.more_pending = true;
        let (game, id) = (r.game, r.id.clone());
        let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
        let generation = if market { self.market_generation } else { generation };
        self.set_status(market, generation, SearchStatus::Loading);
        spawn("fetch", move || {
            let result = client.fetch_many(&ids, &id);
            bus.post(Msg::Done(Done::More { market, generation, search: id, asked: ids.len(), result }));
        });
    }

    /// After a game switch: a "Load more" of the lists that came back whose answer was dropped
    /// while the other game was shown (or is still to come, and will be) is given up, and the
    /// list drawn again as it is, so "Load more" works again instead of waiting forever.
    pub(super) fn redraw_dropped_loads(&mut self) {
        let check = self.check.as_mut().and_then(|c| {
            let generation = c.generation;
            let r = c.results.as_mut().filter(|r| r.more_pending)?;
            r.more_pending = false;
            Some(generation)
        });
        if let Some(generation) = check {
            self.push_results(false, generation, None);
        }
        if let Some(r) = self.market.as_mut().filter(|r| r.more_pending) {
            r.more_pending = false;
            self.push_results(true, self.market_generation, None);
        }
    }

    fn on_more(&mut self, market: bool, generation: u64, search: &str, asked: usize, got: FetchMany) {
        if market && self.market_generation != generation {
            return;
        }
        let note = got.error.as_ref().map(|e| format!("Loading more listings stopped early: {}. Use “Load more” for the rest.", self.net_text(e).trim_end_matches('.')));
        let wait = got.error.as_ref().and_then(NetError::retry_after);
        let expired = matches!(got.error, Some(NetError::SessionExpired));
        // Listings of a search that has since been replaced belong to none on screen, and an
        // answer nobody waits for any more (see `redraw_dropped_loads`) is not added twice.
        let Some(r) = self.results_mut(market, generation).filter(|r| r.id == search && r.more_pending) else { return };
        r.more_pending = false;
        r.fetched += asked - got.remaining.len().min(asked);
        r.listings.extend(got.listings);
        r.fetch_note = note;
        if expired {
            self.session_refused();
        }
        self.push_results(market, generation, wait);
    }

    /// Counts the rate-limit notice down and clears it when searching is allowed again. Also
    /// keeps the age of the price data on screen honest.
    pub(super) fn tick_retry(&mut self, now: Instant) {
        self.px.footer_tick += 1;
        if self.px.footer_tick >= 30 {
            self.px.footer_tick = 0;
            if self.ui.panel_shown() {
                self.push_price_footer();
            }
        }
        for slot in 0..2 {
            let market = slot == 1;
            let generation = self.check.as_ref().map(|c| c.generation).unwrap_or(0);
            // A search for an item that was closed or replaced waits for nothing.
            let waiting = self.pending[slot].as_ref().is_some_and(|p| p.waiting && (market || p.generation == generation));
            let shown = self.ui.panel_shown();
            let step = hold_step(self.retry[slot], waiting, shown, now);
            if matches!(step, HoldStep::Send | HoldStep::Wait | HoldStep::Over) {
                self.retry[slot] = None;
            }
            match step {
                HoldStep::Free | HoldStep::Wait => {}
                HoldStep::Send => {
                    if let Some(p) = self.pending[slot].take() {
                        let generation = if market { self.market_generation } else { generation };
                        self.start_search(market, generation, p.game, p.league, p.body);
                    }
                }
                HoldStep::Over => {
                    let has_results = if market { self.market.is_some() } else { self.check.as_ref().is_some_and(|c| c.results.is_some()) };
                    self.ui.update_panel(move |s| {
                        let search = if market { &mut s.market } else { &mut s.search };
                        if matches!(search.status, SearchStatus::RateLimited(_) | SearchStatus::Waiting(_)) {
                            search.status = if has_results { SearchStatus::Done } else { SearchStatus::Idle };
                        }
                    });
                }
                HoldStep::Left(secs) if shown => self.ui.update_panel(move |s| {
                    let same = market || s.generation == generation;
                    match if market { &mut s.market.status } else { &mut s.search.status } {
                        SearchStatus::RateLimited(left) | SearchStatus::Waiting(left) if same => *left = secs,
                        _ => {}
                    }
                }),
                HoldStep::Left(_) => {}
            }
        }
    }

    /// Takes what was found in `before` off the screen when `game` is played in another league
    /// now: the panel names the new one. An open check is searched again there.
    pub(super) fn league_changed(&mut self, game: Game, before: &str) {
        let league = self.league(game);
        if league == before || league.trim().is_empty() {
            return;
        }
        let active = game == self.active;
        // The other game's searches are put aside (see `swap_workspace`).
        let (check, market, pending) = if active { (&mut self.check, &mut self.market, &mut self.pending) } else { (&mut self.parked.check, &mut self.parked.market, &mut self.parked.pending) };
        *pending = [None, None];
        let market_cleared = market.take().is_some();
        let check_cleared = check.as_mut().filter(|c| c.league != league && !c.league.trim().is_empty()).map(|c| {
            c.league = league.clone();
            (c.results, c.searched, c.similar) = (None, None, None);
            c.test = Default::default();
            c.test_pending = false;
            c.serial += 1;
            c.generation
        });
        if active {
            self.market_generation += 1;
        }
        self.ui.update_panel(move |s| {
            let Some(s) = s.of_game(game == Game::Poe2) else { return };
            if market_cleared || s.market.status != SearchStatus::Idle {
                s.market = SearchView::default();
                s.market_title.clear();
                s.clear_open_row(true);
            }
            if check_cleared.is_some_and(|generation| s.generation == generation) {
                s.league = league;
                s.search = SearchView::default();
                s.estimates.clear();
                s.clear_open_row(false);
            }
        });
        if active && check_cleared.is_some() {
            self.push_value();
            if self.ui.panel_shown() {
                self.auto_search();
            }
        }
    }

    // ---- listing actions ---------------------------------------------------------------------

    /// Does something with a listing: the row's own button (`Best`), the answer to a travel
    /// confirmation, the plain chat whisper, or the trade site. `generation` is `u64::MAX` for
    /// the Market tab; `offer` picks an offer of a bulk exchange seller.
    pub(super) fn listing_act(&mut self, generation: u64, row: usize, offer: usize, act: ListingAct) {
        let market = generation == u64::MAX;
        let generation = if market { self.market_generation } else { generation };
        self.sync_trade_session();
        self.act_on(market, generation, row, offer, act, false);
    }

    fn act_on(&mut self, market: bool, generation: u64, row: usize, offer: usize, act: ListingAct, refetched: bool) {
        let direct_ok = self.cfg.price_check.direct_whisper;
        let Some(r) = self.results_ref(market, generation) else { return };
        if act == ListingAct::Site {
            let url = site_url(r);
            return self.ui.open_url(url);
        }
        let has_session = self.g(r.game).client.has_session();
        if r.bulk {
            let Some(l) = r.exchange.get(row) else { return };
            let Some(o) = l.offers.get(offer) else { return };
            let seller = l.character.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| l.account.clone());
            // The pasted whisper names the amounts; a token whisper cannot, so it is only used
            // when the seller offers nothing else.
            let wanted = r.wanted.map(f64::from).unwrap_or(o.get_amount).max(1.0);
            match l.whisper_for_quantity(offer, wanted) {
                Some((text, lots)) => {
                    let (receive, pay) = o.totals(lots);
                    let summary = format!("{} {} for {} {}", fmt_amount(receive), currency_short(&o.get_currency), fmt_amount(pay), currency_short(&o.pay_currency));
                    if self.chat(&text, true) {
                        self.toast(format!("Whisper sent to {seller}: {summary}"), Tone::Good, 3);
                    }
                }
                None if l.whisper.is_some() => self.toast(format!("{seller}'s stock no longer covers a single lot of that offer."), Tone::Warn, 4),
                None => match l.whisper_token.clone().filter(|_| has_session && l.status != OnlineStatus::Offline) {
                    Some(token) => self.send_token(market, generation, l.id.clone(), seller, token, None),
                    None => {
                        let url = site_url(r);
                        self.toast("This offer is bought on the trade site; opening it in your browser.", Tone::Info, 3);
                        self.ui.open_url(url);
                    }
                },
            }
            return;
        }
        let Some(l) = r.row_index.get(row).and_then(|i| r.listings.get(*i)) else { return };
        let seller = l.character.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| l.account.clone());
        let id = l.id.clone();
        if act == ListingAct::Cancel {
            if let Some(r) = self.results_mut(market, generation) {
                r.confirm = None;
            }
            return self.push_results(market, generation, None);
        }
        if l.gone {
            return self.toast("That listing is gone: it was sold or removed", Tone::Warn, 3);
        }
        // What to do: the row's own choice, unless the user asked for the chat whisper.
        let choice = match act {
            ListingAct::Chat => RowAction::Whisper,
            ListingAct::Confirm if r.confirm.as_deref() == Some(id.as_str()) => RowAction::Travel,
            ListingAct::Confirm => return,
            _ => row_action(l, direct_ok),
        };
        let token = match choice {
            RowAction::Travel => l.hideout_token.clone(),
            RowAction::DirectWhisper => l.whisper_token.clone(),
            _ => None,
        };
        match (choice, token) {
            (RowAction::Whisper, _) => match l.whisper.clone() {
                Some(text) => {
                    if self.chat(&text, true) {
                        self.toast(format!("Whisper sent to {seller}"), Tone::Good, 2);
                    }
                }
                None => self.toast("This listing has no whisper: it is bought by travelling to the seller's hideout", Tone::Warn, 4),
            },
            (RowAction::Site, _) | (_, None) => {
                let url = site_url(r);
                let why = if l.instant_buyout && !has_session { format!("Instant buyout needs your session to travel from here ({SIGN_IN_HINT}); opening the trade site.") } else { "This listing is bought on the trade site; opening it in your browser.".to_owned() };
                self.toast(why, Tone::Info, 4);
                self.ui.open_url(url);
            }
            (_, Some(_)) if !has_session => self.toast(format!("This needs your pathofexile.com session. {SIGN_IN_HINT}."), Tone::Warn, 5),
            (kind, Some(token)) => {
                // Tokens live a few minutes; an expired one is refused, so get a fresh listing first.
                let expired = l.token_expires_at().is_some_and(|exp| (exp as i64) <= unix_now() + 5);
                if expired && refetched {
                    return self.toast("The trade site returned an expired listing link. Search again to refresh.", Tone::Warn, 5);
                }
                if expired {
                    let (client, bus, query) = (self.g(r.game).client.clone(), self.bus.clone(), r.id.clone());
                    self.toast("Refreshing the listing…", Tone::Neutral, 2);
                    return spawn("refetch", move || {
                        let result = client.fetch(std::slice::from_ref(&id), &query);
                        bus.post(Msg::Done(Done::Refetched { market, generation, row, act, listing: id, result }));
                    });
                }
                let confirm = (kind == RowAction::Travel).then_some(act == ListingAct::Confirm);
                self.send_token(market, generation, id, seller, token, confirm);
            }
        }
    }

    /// Sends a travel (`confirm` is `Some`) or whisper token to the trade site, off this thread.
    fn send_token(&mut self, market: bool, generation: u64, listing: String, seller: String, token: String, confirm: Option<bool>) {
        let Some(game) = self.results_ref(market, generation).map(|r| r.game) else { return };
        let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
        spawn("trade-site", move || {
            let result = match confirm {
                Some(confirm) => client.travel_to_hideout(&token, confirm).map(Acted::Travel),
                None => client.whisper(&token).map(|()| Acted::Whispered),
            };
            bus.post(Msg::Done(Done::Acted { market, generation, listing, seller, confirmed: confirm == Some(true), result }));
        });
    }

    fn on_acted(&mut self, market: bool, generation: u64, listing: String, seller: String, confirmed: bool, result: Result<Acted, NetError>) {
        match result {
            Ok(Acted::Whispered) => self.toast(format!("Whisper sent to {seller} through the trade site"), Tone::Good, 3),
            Ok(Acted::Travel(TravelOutcome::Travelling)) => {
                if let Some(r) = self.results_mut(market, generation) {
                    r.confirm = None;
                }
                self.toast(format!("Travelling to {seller}'s hideout"), Tone::Good, 4);
                self.push_results(market, generation, None);
            }
            Ok(Acted::Travel(TravelOutcome::NeedsConfirmation)) => {
                let Some(r) = self.results_mut(market, generation) else { return };
                if confirmed {
                    // Asked twice and still no: the site has nothing to send us to.
                    r.confirm = None;
                    if let Some(l) = r.listings.iter_mut().find(|l| l.id == listing) {
                        l.gone = true;
                    }
                    self.toast("Could not travel to the seller's hideout: the listing is most likely gone.", Tone::Warn, 5);
                } else {
                    r.confirm = Some(listing);
                }
                self.push_results(market, generation, None);
            }
            Err(e) => {
                if matches!(e, NetError::SessionExpired) {
                    return self.session_refused();
                }
                let text = self.net_text(&e);
                self.toast(text, Tone::Bad, 6);
            }
        }
    }

    fn on_refetched(&mut self, market: bool, generation: u64, row: usize, act: ListingAct, listing: String, result: Result<Vec<Listing>, NetError>) {
        let fresh = match result {
            Ok(list) => list.into_iter().find(|l| l.id == listing),
            Err(e) => {
                if matches!(e, NetError::SessionExpired) {
                    return self.session_refused();
                }
                let text = self.net_text(&e);
                return self.toast(format!("The listing could not be refreshed: {text}"), Tone::Bad, 5);
            }
        };
        let Some(r) = self.results_mut(market, generation) else { return };
        let Some(slot) = r.listings.iter_mut().find(|l| l.id == listing) else { return };
        match fresh {
            Some(l) => *slot = l,
            None => slot.gone = true,
        }
        let gone = slot.gone;
        self.push_results(market, generation, None);
        if gone {
            return self.toast("That listing is gone: it was sold or removed", Tone::Warn, 4);
        }
        // Merging may have moved rows; act on the row that now holds this listing.
        let row = self.results_ref(market, generation).and_then(|r| r.row_index.iter().position(|i| r.listings.get(*i).is_some_and(|l| l.id == listing))).unwrap_or(row);
        self.act_on(market, generation, row, 0, act, true);
    }

    pub(super) fn open_trade_site(&mut self, generation: u64) {
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation) else { return };
        match &c.results {
            Some(r) => {
                let url = site_url(r);
                self.ui.open_url(url);
            }
            None => self.toast("Search first, then open the results on the trade site", Tone::Neutral, 3),
        }
    }

    // ---- market tab -------------------------------------------------------------------------

    pub(super) fn open_market(&mut self) {
        self.ui.update_panel(|s| {
            s.tab = Tab::Market;
            s.market_query.focused = true;
            s.market_query.set_selection(0, s.market_query.text.len());
        });
        self.show_panel(true);
    }

    pub(super) fn market_start(&mut self, title: String, body: Body) {
        self.market_last = Some((title.clone(), body.clone()));
        self.market_generation += 1;
        self.market = None;
        let (game, league, generation) = (self.active, self.league(self.active), self.market_generation);
        self.ui.update_panel(move |s| {
            s.market_title = title;
            s.market = SearchView::default();
            s.clear_open_row(true);
        });
        self.start_search(true, generation, game, league, body);
    }

    /// Shows results that were not searched for here (a live search's finds) in the Market tab.
    pub(super) fn market_show(&mut self, title: String, results: Results) {
        self.market_generation += 1;
        self.market = Some(results);
        self.retry[1] = None;
        self.pending[1] = None;
        self.ui.update_panel(move |s| {
            s.market_title = title;
            s.clear_open_row(true);
        });
        self.push_results(true, self.market_generation, None);
    }

    fn market_error(&self, text: String) {
        self.ui.update_panel(move |s| s.market = SearchView { status: SearchStatus::Error(text), ..SearchView::default() });
    }

    /// Free-text search: something the bulk exchange lists goes there, a unique is searched by
    /// name, a base type by type, and anything else is sent as a search term.
    pub(super) fn market_search(&mut self, text: String) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if super::share::is_code(&text) {
            return self.import_saved(&text);
        }
        let game = self.active;
        if let Some(link) = parse_trade_link(&text) {
            // Searched in the league being played: that is where the player can buy.
            return match link {
                Ok(link) if link.game != game => self.market_error(format!("That is a {} search: switch to that game first.", link.game.label())),
                Ok(link) => self.market_start(link.title(), Body::Search(link.to_trade_json())),
                Err(TradeLinkError::NotASearch) => self.market_error("That is a trade site page, not an item search. Copy the address after searching there.".into()),
                Err(TradeLinkError::Opaque) => self.market_error("That link does not say what it searches for. Open it in the browser, press Search and copy the address again.".into()),
            };
        }
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            return self.market_error(format!("Still loading {} trade data. Try again in a moment.", game.label()));
        };
        let defaults = self.query_defaults(game);
        let (title, body) = market_body(&data, &text, &defaults);
        self.market_start(title, body);
    }

    /// Bulk exchange: what is wanted (name or exchange id), what it is paid with, how many.
    pub(super) fn market_exchange(&mut self, want: String, options: ExchangeOptions) {
        let game = self.active;
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            return self.market_error(format!("Still loading {} trade data. Try again in a moment.", game.label()));
        };
        let defaults = self.query_defaults(game);
        match exchange_body(&data, &want, &options, &defaults) {
            Ok((title, body)) => self.market_start(title, body),
            Err(e) => self.market_error(e),
        }
    }
}

/// The title and request for a free-text market search.
pub fn market_body(data: &GameData, text: &str, defaults: &QueryDefaults) -> (String, Body) {
    use sextant_core::MarketTarget;
    match data.market_target(text) {
        Some(target) => {
            let q = PriceQuery::for_market_target(data.game, &target, defaults);
            let title = match &target {
                MarketTarget::Exchange(e) => e.text.clone(),
                MarketTarget::Unique(e) | MarketTarget::Item(e) => e.text.clone().unwrap_or_else(|| match &e.name {
                    Some(n) => format!("{n} {}", e.base_type),
                    None => e.base_type.clone(),
                }),
            };
            match q.to_exchange_json() {
                Some(body) => (title, Body::Exchange(body)),
                None => (title, Body::Search(q.to_trade_json())),
            }
        }
        None => {
            // Not a name the game's lists know: let the trade site match the words.
            let mut body = PriceQuery::empty(data.game, defaults).to_trade_json();
            body["query"]["term"] = Value::String(text.to_owned());
            (text.to_owned(), Body::Search(body))
        }
    }
}

/// The title and request for a bulk exchange search typed into the Market tab.
pub fn exchange_body(data: &GameData, want: &str, options: &ExchangeOptions, defaults: &QueryDefaults) -> Result<(String, Body), String> {
    // An empty "pay with" is the user's usual currencies, minus anything that is being bought.
    let mut ex: ExchangeQuery = resolve_exchange_paying(data, &options.have, want, &defaults.exchange_have).map_err(|e| e.to_string())?;
    if ex.have.is_empty() {
        return Err("Enter what you pay with: the usual currencies are what you are buying.".into());
    }
    ex.want_quantity(options.quantity);
    ex.include_unfulfillable = options.include_unfulfillable;
    ex.collapse_by_account = options.collapse;
    let name = |id: &String| data.static_by_id(id).map(|e| e.text.clone()).unwrap_or_else(|| id.clone());
    let wants: Vec<String> = ex.want.iter().map(name).collect();
    let haves: Vec<String> = ex.have.iter().map(name).collect();
    let mut title = format!("{} for {}", wants.join(", "), haves.join(" or "));
    if let Some(n) = ex.quantity {
        title = format!("{n} × {title}");
    }
    let mut q = PriceQuery::empty(data.game, defaults);
    q.exchange = Some(ex);
    let body = q.to_exchange_json().ok_or("That cannot be searched on the bulk exchange.")?;
    Ok((title, Body::Exchange(body)))
}

#[cfg(test)]
#[path = "price_tests.rs"]
mod tests;
