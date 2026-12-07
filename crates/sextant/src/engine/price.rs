//! Price checking: copy the hovered item, suggest a search, run it against the trade site, and
//! show listings and estimates. Also the market tab's free search and bulk exchange.

use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sextant_core::{DangerRule, Game, GameData, ParsedItem, PriceQuery, Profile, QueryDefaults, Rarity, Severity, default_danger_rules, parse_item};
use sextant_net::{Confidence, ExchangeListing, Listing, LookupHints, NetError, PriceEstimate, PriceIndex, Rates, TradeClient};
use sextant_platform::Modifiers;

use super::listing::{Summary, exchange_rows, listing_rows, summarize};
use super::{Engine, translate};
use crate::action::Action;
use crate::bus::Msg;
use crate::ui::model::*;
use crate::ui::panel::Tab;

/// A finished background job.
pub enum Done {
    Data { game: Game, result: Result<(Box<GameData>, bool), String> },
    Prices { game: Game, league: String, result: Result<Box<PriceIndex>, String> },
    Found { market: bool, generation: u64, result: Result<Found, NetError> },
    More { generation: u64, ids: Vec<String>, result: Result<Vec<Listing>, NetError> },
    Estimate { generation: u64, result: Result<PriceEstimate, String> },
    Leagues { game: Game, names: Vec<String> },
    /// Downloaded icons: registry key, PNG bytes.
    Icons(Vec<(String, Option<Vec<u8>>)>),
    Secrets(super::stash::Opened),
    SignedIn(Result<super::stash::SignedIn, String>),
    AccountError(String),
    TelegramStored(Result<sextant_net::secrets::Secret, String>),
    StashProgress(String),
    Stash { league: String, result: Result<Box<sextant_net::stash::StashFetch>, super::stash::StashError> },
}

/// Runs `job` on a short-lived worker thread.
pub fn spawn(name: &str, job: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(format!("sextant-{name}")).spawn(job) {
        eprintln!("sextant: cannot start a worker thread: {e}");
    }
}

#[derive(Clone)]
pub enum Body {
    Search(Value),
    Exchange(Value),
}

/// What a search worker brings back.
pub struct Found {
    pub id: String,
    pub total: u64,
    /// Result ids not fetched yet.
    pub remaining: Vec<String>,
    pub listings: Vec<Listing>,
    pub exchange: Vec<ExchangeListing>,
    pub bulk: bool,
}

/// The result set behind a list in the panel.
pub struct Results {
    pub game: Game,
    pub league: String,
    pub id: String,
    pub total: u64,
    pub remaining: Vec<String>,
    pub listings: Vec<Listing>,
    /// For each displayed row, the listing a whisper should use.
    pub row_index: Vec<usize>,
    pub exchange: Vec<ExchangeListing>,
    pub bulk: bool,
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
}

fn run_search(client: &TradeClient, league: &str, body: &Body, count: usize) -> Result<Found, NetError> {
    match body {
        Body::Exchange(body) => {
            let r = client.exchange(league, body)?;
            Ok(Found { id: r.id, total: r.total, remaining: Vec::new(), listings: Vec::new(), exchange: r.listings, bulk: true })
        }
        Body::Search(body) => {
            let r = client.search(league, body)?;
            let mut remaining = r.result;
            let mut listings = Vec::new();
            while listings.len() < count && !remaining.is_empty() {
                let batch: Vec<String> = remaining.drain(..remaining.len().min(sextant_net::trade::FETCH_BATCH)).collect();
                match client.fetch(&batch, &r.id) {
                    Ok(mut more) => listings.append(&mut more),
                    // Keep what we have; the rest can be loaded once the limit clears.
                    Err(e) if !listings.is_empty() => {
                        eprintln!("sextant: fetching more listings: {e}");
                        remaining.splice(0..0, batch);
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(Found { id: r.id, total: r.total, remaining, listings, exchange: Vec::new(), bulk: false })
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn error_text(e: &NetError) -> String {
    match e {
        NetError::Offline(_) => "The trade site is unreachable. Check your connection.".into(),
        NetError::Api { message, .. } => message.clone(),
        NetError::Http { status: 400, message } => format!("The trade site rejected this search: {message}"),
        NetError::Http { status: 403, .. } => "The trade site refused the request (403). It may be down for maintenance.".into(),
        other => other.to_string(),
    }
}

/// Rows, the price summary and the "more" flag for a result set.
fn results_view(r: &mut Results, rates: Option<&Rates>) -> (SearchView, Option<Summary>) {
    let now = unix_now();
    let (rows, prices): (Vec<ListingRow>, Vec<Money>) = if r.bulk {
        let rows = exchange_rows(&r.exchange, now);
        let prices = rows.iter().filter_map(|row| row.price.clone()).collect();
        (rows, prices)
    } else {
        let (rows, index) = listing_rows(&r.listings, now);
        r.row_index = index;
        let prices = r.listings.iter().filter_map(|l| l.price.as_ref()).map(|p| Money { amount: p.amount, currency: p.currency.clone() }).collect();
        (rows, prices)
    };
    let summary = summarize(&prices, rates);
    let view = SearchView {
        status: SearchStatus::Done,
        total: r.total.min(u32::MAX as u64) as u32,
        listings: rows,
        histogram: summary.as_ref().map(|s| s.histogram.clone()).unwrap_or_default(),
        can_load_more: !r.remaining.is_empty(),
    };
    (view, summary)
}

fn trade_estimate(s: &Summary, total: u64) -> Estimate {
    let cur = currency_short(&s.median.currency).to_owned();
    Estimate {
        source: "Trade".into(),
        value: format!("≈ {} {cur}", fmt_amount(s.median.amount)),
        detail: if s.low == s.high {
            format!("{} of {total} listings", s.sample)
        } else {
            format!("{}–{} {cur} · {} of {total} listings", fmt_amount(s.low), fmt_amount(s.high), s.sample)
        },
        tone: Tone::Accent,
        trend: Vec::new(),
    }
}

fn upsert(list: &mut Vec<Estimate>, e: Estimate) {
    match list.iter_mut().find(|x| x.source == e.source) {
        Some(slot) => *slot = e,
        None => list.push(e),
    }
}

/// What poe.ninja thinks the item is worth.
fn ninja_estimate(item: &ParsedItem, prices: &PriceIndex) -> Option<Estimate> {
    let name = match item.rarity {
        Rarity::Unique => item.name.as_deref()?,
        Rarity::Rare | Rarity::Magic => return None,
        _ => item.display_name(),
    };
    let hints = LookupHints {
        links: item.sockets.as_ref().map(|s| s.links).filter(|l| *l >= 5).map(|l| l as u8),
        variant: None,
        gem_level: item.gem.as_ref().and_then(|g| g.level),
        gem_quality: item.gem.as_ref().and(item.quality).map(|q| q.max(0) as u32),
        corrupted: Some(item.flags.corrupted),
    };
    let entry = prices.lookup(name, Some(&item.base_type), &hints)?;
    let primary = if item.game == Game::Poe1 { "chaos" } else { "exalted" };
    let count = item.stack_size.as_ref().map(|s| s.count).filter(|c| *c > 1);
    let unit = |id: &str| entry.value.in_currency(id).filter(|v| *v > 0.0);
    let (amount, currency) = match (unit("divine"), unit(primary)) {
        (Some(d), _) if d >= 1.0 => (d, "divine"),
        (_, Some(p)) => (p, primary),
        (Some(d), None) => (d, "divine"),
        (None, None) => (unit("chaos")?, "chaos"),
    };
    let mut detail = Vec::new();
    if let Some(n) = count {
        detail.push(format!("stack of {n} ≈ {} {}", fmt_amount(amount * n as f64), currency_short(currency)));
    }
    if currency == "divine"
        && let Some(p) = unit(primary)
    {
        detail.push(format!("{} {}", fmt_amount(p), currency_short(primary)));
    }
    if let Some(n) = entry.listing_count {
        detail.push(format!("{n} listed"));
    }
    let low = entry.confidence == Confidence::Low;
    if low {
        detail.push("low confidence".into());
    }
    Some(Estimate {
        source: "poe.ninja".into(),
        value: format!("≈ {} {}", fmt_amount(amount), currency_short(currency)),
        detail: detail.join(" · "),
        tone: if low { Tone::Warn } else { Tone::Good },
        trend: entry.sparkline.iter().flatten().map(|v| *v as f32).collect(),
    })
}

impl Engine {
    pub(super) fn on_done(&mut self, done: Done) {
        match done {
            Done::Data { game, result } => self.on_data(game, result),
            Done::Prices { game, league, result } => self.on_prices(game, league, result),
            Done::Icons(got) => self.on_icons(got),
            Done::Secrets(opened) => self.on_secrets(opened),
            Done::SignedIn(result) => self.on_signed_in(result),
            Done::AccountError(text) => self.on_account_error(text),
            Done::TelegramStored(result) => self.on_telegram_stored(result),
            Done::StashProgress(text) => self.on_stash_progress(text),
            Done::Stash { league, result } => self.on_stash(league, result),
            Done::Leagues { game, names } => self.ui.update_settings(move |s| s.leagues[game as usize] = names),
            Done::Found { market, generation, result } => self.on_found(market, generation, result),
            Done::More { generation, ids, result } => self.on_more(generation, ids, result),
            Done::Estimate { generation, result } => {
                let Ok(e) = result.map_err(|e| eprintln!("sextant: poeprices.info: {e}")) else { return };
                if e.max <= 0.0 {
                    return;
                }
                let cur = currency_short(&e.currency).to_owned();
                let est = Estimate {
                    source: "poeprices.info".into(),
                    value: format!("{}–{} {cur}", fmt_amount(e.min), fmt_amount(e.max)),
                    detail: format!("confidence {:.0}%", e.confidence),
                    tone: if e.confidence < 60.0 { Tone::Warn } else { Tone::Info },
                    trend: Vec::new(),
                };
                self.ui.update_panel(move |s| {
                    if s.generation == generation {
                        upsert(&mut s.estimates, est);
                    }
                });
            }
        }
    }

    fn danger_rules(&self, game: Game) -> Vec<DangerRule> {
        let mc = &self.cfg.map_check;
        if !mc.enabled {
            return Vec::new();
        }
        let ignored = |r: &DangerRule| mc.ignore.iter().any(|i| i.eq_ignore_ascii_case(&r.pattern) || i.eq_ignore_ascii_case(&r.label));
        let mut rules: Vec<DangerRule> = mc
            .rules
            .iter()
            .map(|r| {
                let severity = match r.severity.to_ascii_lowercase().as_str() {
                    "deadly" | "danger" => Severity::Deadly,
                    "info" => Severity::Info,
                    _ => Severity::Warning,
                };
                DangerRule::substring(&r.pattern, severity, &r.note)
            })
            .collect();
        rules.extend(default_danger_rules(game).into_iter().filter(|r| !ignored(r)));
        rules
    }

    fn query_defaults(&self) -> QueryDefaults {
        use sextant_core::ListingStatus;
        let pc = &self.cfg.price_check;
        QueryDefaults {
            status: if pc.instant_buyout_only {
                ListingStatus::Securable
            } else if pc.online_only {
                ListingStatus::Online
            } else {
                ListingStatus::Any
            },
            listed_within: translate::listed_within_from(&pc.listed_within),
            quick_min_fraction: f64::from(pc.min_roll_percent) / 100.0,
            ..QueryDefaults::default()
        }
    }

    fn suggest(&self, item: &ParsedItem, profile: Profile) -> PriceQuery {
        let mut q = PriceQuery::suggest(item, profile, &self.query_defaults());
        let pc = &self.cfg.price_check;
        if pc.exclude_corrupted && !item.flags.corrupted && q.filters.corrupted.is_none() && item.rarity.is_gear() {
            q.filters.corrupted = Some(false);
        }
        if pc.include_item_level
            && let Some(l) = item.item_level
            && item.rarity.is_gear()
            && item.rarity != Rarity::Unique
        {
            q.filters.item_level.enabled = true;
            q.filters.item_level.min = Some(f64::from(l));
        }
        q
    }

    /// Shows a one-line message in the panel instead of an item.
    fn notice(&mut self, text: String, tone: Tone) {
        self.generation += 1;
        self.check = None;
        let generation = self.generation;
        self.ui.update_panel(move |s| {
            s.set_notice(generation, text, tone);
            s.tab = Tab::Price;
        });
        self.show_panel(false);
    }

    /// Price check, inspect, wiki, PoEDB and stash search all start by copying the hovered item.
    pub(super) fn item_action(&mut self, action: Action, held: Modifiers) {
        let game = self.active;
        let panel = matches!(action, Action::PriceCheck | Action::Inspect);
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            self.toast(format!("Still loading {} trade data, try again in a moment", game.label()), Tone::Warn, 4);
            return;
        };
        let item = self.copy_item(held).and_then(|text| parse_item(&text, game, &data).map_err(|e| format!("That does not look like an item ({e}). Hover an item and try again.")));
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
        let game = self.active;
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            return self.toast(format!("Still loading {} trade data, try again in a moment", game.label()), Tone::Warn, 4);
        };
        match parse_item(&text, game, &data) {
            Ok(item) => self.open_check(item, Tab::Price),
            Err(e) => self.notice(format!("That does not look like an item ({e})."), Tone::Warn),
        }
    }

    /// Puts a parsed item into the panel and, if configured, searches for it right away.
    pub fn open_check(&mut self, item: ParsedItem, tab: Tab) {
        self.generation += 1;
        let generation = self.generation;
        let game = item.game;
        let league = self.league(game);
        let item_view = translate::item_view(&item, &self.danger_rules(game));
        let query = self.suggest(&item, translate::profile_from(&self.cfg.price_check.default_profile));
        let view = translate::query_view(&item, &query);
        let mut estimates = Vec::new();
        if self.cfg.price_check.ninja
            && let Some(prices) = &self.g(game).prices
            && let Some(e) = ninja_estimate(&item, prices)
        {
            estimates.push(e);
        }
        // A map with deadly mods is what Inspect is for; open there even on a price check.
        let tab = if tab == Tab::Price && item.map.is_some() && item_view.warnings.iter().any(|w| w.tone == Tone::Bad) { Tab::Inspect } else { tab };
        {
            let (view, league) = (view.clone(), league.clone());
            self.ui.update_panel(move |s| {
                s.set_item(generation, item_view, view);
                s.estimates = estimates;
                s.tab = tab;
                s.league = league;
                s.game = if game == Game::Poe1 { "PoE 1".into() } else { "PoE 2".into() };
            });
        }
        if self.cfg.price_check.poeprices
            && game == Game::Poe1
            && item.rarity == Rarity::Rare
            && let Some(client) = self.poeprices.clone()
        {
            let (bus, league, text) = (self.bus.clone(), league.clone(), item.raw.clone());
            spawn("poeprices", move || {
                let result = client.estimate(&league, &text).map_err(|e| e.to_string());
                bus.post(Msg::Done(Done::Estimate { generation, result }));
            });
        }
        self.check = Some(Check { generation, game, league, item, query, view, results: None });
        self.show_panel(false);
        if self.cfg.price_check.auto_search {
            self.run_check_search();
        }
    }

    fn set_status(&self, market: bool, generation: u64, status: SearchStatus) {
        self.ui.update_panel(move |s| {
            if market {
                s.market.status = status;
            } else if s.generation == generation {
                s.search.status = status;
            }
        });
    }

    /// Starts a search unless the trade site told us to wait.
    fn start_search(&mut self, market: bool, generation: u64, game: Game, league: String, body: Body) {
        let slot = usize::from(market);
        if let Some(until) = self.retry[slot] {
            let secs = until.saturating_duration_since(Instant::now()).as_secs() as u32;
            if secs > 0 {
                return self.set_status(market, generation, SearchStatus::RateLimited(secs));
            }
        }
        self.set_status(market, generation, SearchStatus::Loading);
        let count = usize::from(self.cfg.price_check.fetch_count).clamp(10, 40);
        let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
        spawn("search", move || {
            let result = run_search(&client, &league, &body, count);
            bus.post(Msg::Done(Done::Found { market, generation, result }));
        });
    }

    fn run_check_search(&mut self) {
        let Some(c) = &self.check else { return };
        let body = if c.query.is_exchange() { c.query.to_exchange_json().map(Body::Exchange) } else { Some(Body::Search(c.query.to_trade_json())) };
        let (generation, game, league) = (c.generation, c.game, c.league.clone());
        match body {
            Some(body) => self.start_search(false, generation, game, league, body),
            None => self.set_status(false, generation, SearchStatus::Error("This item cannot be searched on the trade site.".into())),
        }
    }

    pub(super) fn search(&mut self, generation: u64, edits: QueryEdits) {
        let Some(c) = self.check.as_mut().filter(|c| c.generation == generation) else { return };
        translate::apply_edits(&mut c.query, &c.view, &edits);
        self.run_check_search();
    }

    pub(super) fn set_profile(&mut self, generation: u64, profile: usize) {
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation) else { return };
        let Some(profile) = Profile::ALL.get(profile).copied() else { return };
        let query = self.suggest(&c.item, profile);
        let view = translate::query_view(&c.item, &query);
        let c = self.check.as_mut().expect("checked above");
        c.query = query;
        c.view = view.clone();
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.set_query(view);
            }
        });
        if self.cfg.price_check.auto_search {
            self.run_check_search();
        }
    }

    fn on_found(&mut self, market: bool, generation: u64, result: Result<Found, NetError>) {
        let current = if market { self.market_generation == generation } else { self.check.as_ref().is_some_and(|c| c.generation == generation) };
        if !current {
            return;
        }
        let found = match result {
            Ok(found) => found,
            Err(e) => {
                let status = match e.retry_after() {
                    Some(wait) => {
                        self.retry[usize::from(market)] = Some(Instant::now() + wait);
                        SearchStatus::RateLimited(wait.as_secs().max(1) as u32)
                    }
                    None => SearchStatus::Error(error_text(&e)),
                };
                return self.set_status(market, generation, status);
            }
        };
        let (game, league) = match (&self.check, market) {
            (Some(c), false) => (c.game, c.league.clone()),
            _ => (self.active, self.league(self.active)),
        };
        let mut results = Results {
            game,
            league,
            id: found.id,
            total: found.total,
            remaining: if market { Vec::new() } else { found.remaining },
            listings: found.listings,
            row_index: Vec::new(),
            exchange: found.exchange,
            bulk: found.bulk,
        };
        let prices = self.g(game).prices.clone();
        let (view, summary) = results_view(&mut results, prices.as_ref().map(|p| &p.rates));
        let estimate = summary.map(|s| trade_estimate(&s, results.total));
        if market {
            self.market = Some(results);
            self.ui.update_panel(move |s| s.market = view);
        } else {
            if let Some(c) = self.check.as_mut() {
                c.results = Some(results);
            }
            self.ui.update_panel(move |s| {
                if s.generation == generation {
                    s.search = view;
                    if let Some(e) = estimate {
                        upsert(&mut s.estimates, e);
                    }
                }
            });
        }
    }

    pub(super) fn load_more(&mut self, generation: u64) {
        let Some(c) = self.check.as_mut().filter(|c| c.generation == generation) else { return };
        let Some(r) = c.results.as_mut().filter(|r| !r.remaining.is_empty()) else { return };
        let ids: Vec<String> = r.remaining.drain(..r.remaining.len().min(sextant_net::trade::FETCH_BATCH)).collect();
        let (game, id) = (r.game, r.id.clone());
        let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
        self.set_status(false, generation, SearchStatus::Loading);
        spawn("fetch", move || {
            let result = client.fetch(&ids, &id);
            bus.post(Msg::Done(Done::More { generation, ids, result }));
        });
    }

    fn on_more(&mut self, generation: u64, ids: Vec<String>, result: Result<Vec<Listing>, NetError>) {
        let Some(c) = self.check.as_mut().filter(|c| c.generation == generation) else { return };
        let Some(r) = c.results.as_mut() else { return };
        let game = r.game;
        let mut wait = None;
        match result {
            Ok(mut more) => r.listings.append(&mut more),
            Err(e) => {
                r.remaining.splice(0..0, ids);
                wait = e.retry_after();
                if wait.is_none() {
                    eprintln!("sextant: loading more listings: {e}");
                }
            }
        }
        let prices = self.ctx_prices(game);
        let Some(r) = self.check.as_mut().and_then(|c| c.results.as_mut()) else { return };
        let (mut view, summary) = results_view(r, prices.as_ref().map(|p| &p.rates));
        let estimate = summary.map(|s| trade_estimate(&s, r.total));
        if let Some(wait) = wait {
            self.retry[0] = Some(Instant::now() + wait);
            view.status = SearchStatus::RateLimited(wait.as_secs().max(1) as u32);
        }
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.search = view;
                if let Some(e) = estimate {
                    upsert(&mut s.estimates, e);
                }
            }
        });
    }

    fn ctx_prices(&self, game: Game) -> Option<Arc<PriceIndex>> {
        self.g(game).prices.clone()
    }

    /// Counts the rate-limit notice down and clears it when searching is allowed again.
    pub(super) fn tick_retry(&mut self, now: Instant) {
        for slot in 0..2 {
            let Some(until) = self.retry[slot] else { continue };
            let secs = until.saturating_duration_since(now).as_secs() as u32;
            let market = slot == 1;
            let generation = self.check.as_ref().map(|c| c.generation).unwrap_or(0);
            if secs == 0 {
                self.retry[slot] = None;
                let has_results = if market { self.market.is_some() } else { self.check.as_ref().is_some_and(|c| c.results.is_some()) };
                self.ui.update_panel(move |s| {
                    let search = if market { &mut s.market } else { &mut s.search };
                    if matches!(search.status, SearchStatus::RateLimited(_)) {
                        search.status = if has_results { SearchStatus::Done } else { SearchStatus::Idle };
                    }
                });
            } else if self.ui.panel_shown() {
                self.ui.update_panel(move |s| {
                    let search = if market { &mut s.market } else { &mut s.search };
                    if matches!(search.status, SearchStatus::RateLimited(_)) && (market || s.generation == generation) {
                        search.status = SearchStatus::RateLimited(secs);
                    }
                });
            }
        }
    }

    /// Sends the seller's whisper through game chat.
    pub(super) fn whisper(&mut self, generation: u64, row: usize) {
        let market = generation == u64::MAX;
        let results = if market { self.market.as_ref() } else { self.check.as_ref().filter(|c| c.generation == generation).and_then(|c| c.results.as_ref()) };
        let Some(r) = results else { return };
        let (text, seller) = if r.bulk {
            let Some(l) = r.exchange.get(row) else { return };
            (l.whisper_text(0, 1.0), l.account.clone())
        } else {
            let Some(l) = r.row_index.get(row).and_then(|i| r.listings.get(*i)) else { return };
            (l.whisper.clone(), l.character.clone().unwrap_or_else(|| l.account.clone()))
        };
        match text {
            Some(text) => {
                if self.chat(&text, true) {
                    self.toast(format!("Whisper sent to {seller}"), Tone::Good, 2);
                }
            }
            None => {
                // Instant-buyout and token-only listings are bought on the site itself.
                let url = if r.bulk { sextant_core::trade_exchange_url(r.game, &r.league, &r.id) } else { sextant_core::trade_site_url(r.game, &r.league, &r.id) };
                self.toast("This listing is bought on the trade site; opening it", Tone::Info, 3);
                self.ui.open_url(url);
            }
        }
    }

    pub(super) fn open_trade_site(&mut self, generation: u64) {
        let Some(c) = self.check.as_ref().filter(|c| c.generation == generation) else { return };
        match &c.results {
            Some(r) => {
                let url = if r.bulk { sextant_core::trade_exchange_url(r.game, &r.league, &r.id) } else { sextant_core::trade_site_url(r.game, &r.league, &r.id) };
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
        });
        self.start_search(true, generation, game, league, body);
    }

    fn market_error(&self, text: String) {
        self.ui.update_panel(move |s| s.market = SearchView { status: SearchStatus::Error(text), ..SearchView::default() });
    }

    /// Free-text search: a currency name goes to the bulk exchange, an item name to an exact
    /// search, and anything else is sent as a search term.
    pub(super) fn market_search(&mut self, text: String) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let game = self.active;
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            return self.market_error(format!("Still loading {} trade data, try again in a moment.", game.label()));
        };
        let online = self.cfg.price_check.online_only;
        if let Some(entry) = data.static_by_name(&text) {
            let pay = default_currencies(game, &entry.id);
            let body = sextant_net::trade::exchange_body(&pay, &[entry.id.as_str()], online);
            return self.market_start(entry.text.clone(), Body::Exchange(body));
        }
        let (title, body) = match data.item_by_text(&text) {
            Some(entry) => (entry.text.clone().unwrap_or_else(|| text.clone()), sextant_net::trade::simple_search_body(entry.name.as_deref(), Some(&entry.base_type), online)),
            None => {
                let status = if online { "online" } else { "any" };
                (text.clone(), json!({ "query": { "status": { "option": status }, "term": text }, "sort": { "price": "asc" } }))
            }
        };
        self.market_start(title, Body::Search(body));
    }

    /// Bulk exchange: what you pay with (`have`) for what you want, by name or exchange id.
    pub(super) fn market_exchange(&mut self, have: String, want: String) {
        let game = self.active;
        let Some(data) = self.g(game).data.clone() else {
            self.ensure_data(game);
            return self.market_error(format!("Still loading {} trade data, try again in a moment.", game.label()));
        };
        let resolve = |name: &str| {
            let name = name.trim();
            data.static_by_id(&name.to_lowercase()).or_else(|| data.static_by_name(name)).map(|e| (e.id.clone(), e.text.clone()))
        };
        let Some((want_id, want_text)) = resolve(&want) else {
            return self.market_error(format!("“{}” is not something the bulk exchange knows. Use the name shown in game.", want.trim()));
        };
        let (have_id, have_text) = if have.trim().is_empty() {
            let id = default_currencies(game, &want_id)[0];
            (id.to_owned(), data.static_by_id(id).map(|e| e.text.clone()).unwrap_or_else(|| id.to_owned()))
        } else {
            match resolve(&have) {
                Some(found) => found,
                None => return self.market_error(format!("“{}” is not something the bulk exchange knows. Use the name shown in game.", have.trim())),
            }
        };
        let body = sextant_net::trade::exchange_body(&[have_id.as_str()], &[want_id.as_str()], self.cfg.price_check.online_only);
        self.market_start(format!("{want_text} for {have_text}"), Body::Exchange(body));
    }
}

/// The currencies prices are usually quoted in, most common first, without the wanted item.
fn default_currencies(game: Game, want: &str) -> Vec<&'static str> {
    let all: &[&str] = if game == Game::Poe1 { &["chaos", "divine"] } else { &["exalted", "divine", "chaos"] };
    all.iter().copied().filter(|c| *c != want).collect()
}
