//! The game switch, market history, saved searches and icons.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sextant_core::Game;
use sextant_net::ninja::{PriceEntry, PriceIndex, Trend};

use super::price::{Body, Done, spawn};
use super::{Engine, Msg};
use crate::config::{Config, GameChoice};
use crate::ui::icons;
use crate::ui::model::*;
use crate::ui::panel::Tab;

/// Downloads an icon (through the disk cache). `None` when it cannot be had.
pub type IconLoader = Arc<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

const TREND_ROWS: usize = 80;
const CDN: &str = "https://web.poecdn.com";

/// A search kept for later. Bodies carry no league, so a saved search follows the game's
/// current league.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Saved {
    pub id: u64,
    pub game: String,
    pub name: String,
    /// Bulk exchange rather than an item search.
    pub exchange: bool,
    pub body: Value,
}

fn saved_path() -> PathBuf {
    Config::state_dir().join("searches.json")
}

pub fn load_saved() -> Vec<Saved> {
    crate::store::load(&saved_path(), "Saved searches")
}

fn store_saved(saved: &[Saved]) -> std::io::Result<()> {
    crate::store::save(&saved_path(), saved, false)
}

/// `UniqueArmour` → `Unique Armour`.
pub fn category_label(id: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = id.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let lower_before = i > 0 && chars[i - 1].is_lowercase();
        let starts_word = i > 0 && chars[i - 1].is_uppercase() && chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        if c.is_uppercase() && (lower_before || starts_word) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// The absolute URL of an icon given as a URL or a CDN path. Only GGG's CDN and poe.ninja's
/// are accepted: icon locations come from downloaded data.
pub fn icon_url(icon: &str) -> Option<String> {
    let url = if icon.starts_with('/') { format!("{CDN}{icon}") } else { icon.to_owned() };
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let ok = host == "web.poecdn.com" || host.ends_with(".poecdn.com") || host == "poe.ninja" || host.ends_with(".poe.ninja") || host == "www.pathofexile.com";
    ok.then_some(url)
}

/// One unit's worth in the currency a player would quote it in.
pub fn entry_money(game: Game, e: &PriceEntry) -> Option<Money> {
    let primary = if game == Game::Poe1 { "chaos" } else { "exalted" };
    let unit = |id: &str| e.value.in_currency(id).filter(|v| *v > 0.0);
    let (amount, currency) = match (unit("divine"), unit(primary)) {
        (Some(d), _) if d >= 1.0 => (d, "divine"),
        (_, Some(p)) => (p, primary),
        (Some(d), None) => (d, "divine"),
        (None, None) => (unit("chaos")?, "chaos"),
    };
    Some(Money { amount, currency: currency.into() })
}

/// The currency a game's prices are added up in: Chaos Orbs, or Exalted Orbs in PoE 2.
pub(super) fn base_currency(game: Game) -> &'static str {
    if game == Game::Poe1 { "chaos" } else { "exalted" }
}

/// How the price of `e` moved, in the currency it is quoted in: "6.2 ex, +224%" is about
/// exalted, even when poe.ninja measured it in divines (see [`PriceIndex::trend_in`]). A divine
/// is followed in the game's base currency; that one itself has nothing to move against.
pub(super) fn entry_trend(game: Game, index: &PriceIndex, e: &PriceEntry) -> Option<Trend> {
    let shown = entry_money(game, e)?.currency;
    let is = |id: &str| e.trade_id.as_deref() == Some(id);
    let unit = if is(&shown) { base_currency(game) } else { &shown };
    if is(unit) { None } else { index.trend_in(e, unit) }
}

/// What one unit is worth in the game's base currency, converted with the index's own rates, so
/// rows quoted in different currencies sort on one scale. `None` when nothing converts: such a
/// row is never compared with a number in another unit.
pub(super) fn entry_worth(game: Game, index: &PriceIndex, e: &PriceEntry) -> Option<f64> {
    let base = base_currency(game);
    let unit = |id: &str| e.value.in_currency(id).filter(|v| *v > 0.0);
    unit(base).or_else(|| ["divine", "chaos", "exalted"].into_iter().find_map(|id| index.rates.convert(unit(id)?, id, base)))
}

/// The item level from which the price applies, for what poe.ninja lists once per bracket.
fn item_level_bracket(e: &PriceEntry) -> Option<u32> {
    e.level_required.filter(|_| matches!(e.category.as_str(), "ClusterJewel" | "Flask" | "Wombgift" | "BaseType"))
}

fn entry_detail(e: &PriceEntry) -> String {
    let mut d = Vec::new();
    if let Some(v) = e.variant.as_deref().filter(|v| !v.is_empty()) {
        d.push(v.to_owned());
    }
    if let Some(l) = e.links {
        d.push(format!("{l}-link"));
    }
    if let Some(l) = item_level_bracket(e) {
        d.push(format!("item level {l}+"));
    }
    if let (Some(l), None) = (e.gem_level, &e.variant) {
        d.push(format!("level {l}"));
    }
    if e.corrupted && e.variant.is_none() {
        d.push("corrupted".into());
    }
    if let Some(n) = e.listing_count {
        d.push(format!("{n} listed"));
    }
    d.join(" · ")
}

/// What a price entry is starred by: enough of it to be found again in tomorrow's data.
pub fn trend_key(e: &PriceEntry) -> String {
    let mut key = format!("{}|{}", e.category, e.name);
    // Entries that share a name and a category differ in one of these.
    let links = e.links.map(|l| format!("{l}-link"));
    let gem = e.gem_level.map(|l| format!("{l}/{}{}", e.gem_quality.unwrap_or(0), if e.corrupted { "c" } else { "" }));
    let level = item_level_bracket(e).map(|l| format!("ilvl {l}"));
    for part in [e.base_type.clone(), e.variant.clone(), links, gem, level].into_iter().flatten().filter(|p| !p.is_empty()) {
        key.push('|');
        key.push_str(&part);
    }
    key
}

/// The star an entry has or would get. Stars set before the item level was part of the key
/// (Sextant 0.1.15 and older) stand for every bracket of the entry, and can still be taken back.
fn star_of(e: &PriceEntry, stars: &[String]) -> String {
    let key = trend_key(e);
    match item_level_bracket(e).and_then(|l| key.strip_suffix(&format!("|ilvl {l}"))) {
        Some(old) if !stars.contains(&key) && stars.iter().any(|s| s == old) => old.to_owned(),
        _ => key,
    }
}

/// Builds the market history view: one category, or every category when a name is being
/// searched for (the player should not have to know which list poe.ninja files a thing under)
/// or only starred entries are wanted.
pub fn trends_view(game: Game, index: &PriceIndex, query: &TrendsQuery, stars: &[String], age_mins: u64) -> (TrendsView, Vec<String>) {
    let mut ids: Vec<&str> = Vec::new();
    for e in &index.entries {
        if !ids.contains(&e.category.as_str()) {
            ids.push(&e.category);
        }
    }
    let category = query.category.min(ids.len().saturating_sub(1));
    let needle = query.filter.to_lowercase();
    let movers = query.sort != TrendSort::Worth;
    // An entry with few listings can double or halve without anything having happened to it.
    let solid = |e: &PriceEntry| e.confidence != sextant_net::ninja::Confidence::Low;
    let starred = |e: &PriceEntry| stars.contains(&star_of(e, stars));
    let rows: Vec<&PriceEntry> = index
        .entries
        .iter()
        .filter(|e| needle.split_whitespace().all(|w| e.name.to_lowercase().contains(w)))
        .filter(|e| if query.starred { starred(e) } else { !needle.is_empty() || ids.get(category).is_some_and(|c| e.category == *c) })
        .collect();
    let selected = ids.get(category).copied().unwrap_or_default();
    // Matches in the chosen category first, then the rest, each by worth.
    let first = |e: &PriceEntry| !query.starred && e.category == selected;
    let before = rows.len();
    let mut rows: Vec<(&PriceEntry, Option<Trend>, f64)> = rows
        .into_iter()
        .map(|e| {
            let trend = entry_trend(game, index, e);
            let change = trend.as_ref().map_or(0.0, |t| t.change);
            let order = match query.sort {
                TrendSort::Worth => -entry_worth(game, index, e).unwrap_or(0.0),
                TrendSort::Rising => -change,
                TrendSort::Falling => change,
            };
            (e, trend, order)
        })
        .collect();
    // A starred entry was asked for by name: it is listed however little is known about it.
    if movers && !query.starred {
        rows.retain(|(e, trend, _)| trend.is_some() && solid(e));
    }
    let unsure = before - rows.len();
    rows.sort_by(|a, b| first(b.0).cmp(&first(a.0)).then_with(|| a.2.total_cmp(&b.2)));
    let total = rows.len();
    rows.truncate(TREND_ROWS);
    let mut urls = Vec::new();
    let rows: Vec<TrendRow> = rows
        .into_iter()
        .map(|(e, trend, _)| {
            let value = entry_money(game, e);
            let icon = e.icon.as_deref().and_then(icon_url).unwrap_or_default();
            if !icon.is_empty() {
                urls.push(icon.clone());
            }
            let key = star_of(e, stars);
            // A row quoted in another currency also says what it is in the one the list is
            // sorted by: "1 div" over "1435 ex" must not read as out of order.
            let base = base_currency(game);
            let base = match &value {
                Some(m) if m.currency != base => entry_worth(game, index, e).map(|amount| Money { amount, currency: base.into() }),
                _ => None,
            };
            TrendRow {
                name: e.name.clone(),
                value,
                base,
                change: trend.as_ref().map(|t| t.change as f32),
                trend: trend.map(|t| t.points.into_iter().map(|v| v as f32).collect()).unwrap_or_default(),
                icon,
                starred: stars.contains(&key),
                key,
                detail: if first(e) || (needle.is_empty() && !query.starred) {
                    entry_detail(e)
                } else {
                    // Found in another list: say which.
                    [category_label(&e.category), entry_detail(e)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
                },
            }
        })
        .collect();
    let sorted = match query.sort {
        TrendSort::Worth => format!("worth in {}", currency_short(base_currency(game))),
        TrendSort::Rising => "largest rise".to_owned(),
        TrendSort::Falling => "largest fall".to_owned(),
    };
    let mut note = format!("poe.ninja · {} · change over 7 days, or since the league began, in the currency shown · sorted by {sorted}", index.league);
    note.push_str(&match age_mins {
        0 => " · just updated".to_owned(),
        m @ ..120 => format!(" · updated {m} min ago"),
        m @ ..525_600 => format!(" · updated {} h ago", m / 60),
        // Over a year: the prices were saved by a clock far ahead of this one.
        _ => " · age unknown".to_owned(),
    });
    if total > rows.len() {
        note.push_str(&format!(" · top {} of {total}, type a name to narrow", rows.len()));
    }
    if unsure > 0 {
        note.push_str(&format!(" · {unsure} with too few listings or no history left out"));
    }
    if !needle.is_empty() {
        note.push_str(if query.starred { " · searching starred" } else { " · searching every category" });
    }
    (TrendsView { categories: ids.iter().map(|c| category_label(c)).collect(), category, rows, sort: query.sort, starred: query.starred, stars: stars.len(), note }, urls)
}

impl Engine {
    /// Whether a game is in use. With one game chosen in settings the other does not exist as
    /// far as the overlay is concerned: no switch, no log, no data.
    pub(super) fn plays(&self, game: Game) -> bool {
        self.cfg.general.game.plays(game)
    }

    /// Whether anything of `game` is on screen: its side of the game bar, its settings page, its
    /// rows in Settings → System. Unless both games are asked for, only the one being played is.
    pub(super) fn shows(&self, game: Game) -> bool {
        self.cfg.general.game.shows(game, self.active)
    }

    /// Whether a row of Settings → System belongs on screen: rows about a game that is not
    /// shown are left out (see [`status_game`]).
    pub(super) fn status_shown_for(&self, key: &str) -> bool {
        status_game(key).is_none_or(|game| self.shows(game))
    }

    /// A first start with neither game in front: the game whose log was written last is the
    /// one played. Once only; the game window decides from then on.
    pub(super) fn pick_game_from_logs(&mut self) {
        if self.game_settled {
            return;
        }
        self.game_settled = true;
        let latest = self.logs.located.iter().filter(|l| l.exists && self.plays(l.game)).filter_map(|l| Some((l.modified?, l.game))).max().map(|(_, game)| game);
        match latest {
            Some(game) if game != self.active => self.set_active(game),
            // The guess at start stands: now its data is wanted.
            _ => {
                let game = self.active;
                self.recheck_league(game);
                self.ensure_data(game);
                self.refresh_prices(game);
                self.sync_game();
            }
        }
    }

    /// The game bar, `sextant game`, the tray and the switch hotkey. It lasts until the other
    /// game's window takes focus.
    pub(super) fn set_game(&mut self, poe2: bool) {
        let game = if poe2 { Game::Poe2 } else { Game::Poe1 };
        if game == self.active {
            return;
        }
        if !self.plays(game) {
            return self.toast(format!("{} is turned off under Settings → General → Games.", game.label()), Tone::Warn, 4);
        }
        self.set_active(game);
        // The game bar says it when the panel is up; otherwise say it once.
        if !self.ui.panel_shown() {
            self.toast(game.label(), Tone::Neutral, 2);
        }
    }

    /// Sets the outgoing game's searches aside and brings back the incoming game's. Each game
    /// keeps its own price check, market results and history view, as two programs would.
    pub(super) fn swap_workspace(&mut self) {
        std::mem::swap(&mut self.check, &mut self.parked.check);
        std::mem::swap(&mut self.market, &mut self.parked.market);
        std::mem::swap(&mut self.market_last, &mut self.parked.market_last);
        std::mem::swap(&mut self.trends_query, &mut self.parked.trends_query);
        std::mem::swap(&mut self.retry, &mut self.parked.retry);
        std::mem::swap(&mut self.pending, &mut self.parked.pending);
        // Answers still on their way belong to the game that was left; they are dropped. So a
        // market test of the check put aside stops (and stops spending the rate limit), and a
        // test waiting for its search will not start.
        if let Some(c) = self.parked.check.as_mut() {
            c.test.interrupt();
            c.test_pending = false;
        }
        self.generation += 1;
        self.market_generation += 1;
    }

    /// Makes every overlay speak for the active game: skin, game bar, league, saved searches,
    /// currency art, market history, stash.
    pub(super) fn sync_game(&mut self) {
        let game = self.active;
        let poe2 = game == Game::Poe2;
        icons::set_game(poe2);
        crate::ui::theme::set_game(poe2);
        let leagues = [self.league(Game::Poe1), self.league(Game::Poe2)];
        let single = self.cfg.general.game != GameChoice::Both;
        self.ui.update_panel(move |s| {
            s.switch_game(poe2);
            s.game = if poe2 { "PoE 2".into() } else { "PoE 1".into() };
            s.league = leagues[usize::from(poe2)].clone();
            s.leagues = leagues;
            s.single = single;
            if !crate::ui::panel_tools::tab_exists(s.tab, poe2) {
                s.tab = Tab::Market;
            }
        });
        self.ui.update_trades(|_| {});
        let choice = self.cfg.general.game;
        self.ui.update_settings(move |s| s.set_games(choice.shows(Game::Poe1, game), choice.shows(Game::Poe2, game)));
        // The status rows of a game that is not shown are not shown either.
        self.status_shown = u64::MAX;
        self.push_saved();
        self.preload_icons();
        self.refresh_trends();
        self.refresh_stash_view();
        self.refresh_sales_view();
        self.push_filter_catalog();
        self.push_price_footer();
        self.refresh_modref();
        // A fresh install has no league yet: find the current one (once the game is known).
        if self.game_settled {
            self.ensure_league(game);
        }
    }

    /// Opens the panel on one of the tabs that need no hovered item.
    pub(super) fn show_tab(&mut self, tab: &str) {
        let poe2 = self.active == Game::Poe2;
        let tab = match tab {
            "history" => Tab::Trends,
            "build" => Tab::Build,
            "tools" => Tab::Tools,
            "stash" if poe2 => return self.toast("Path of Exile 2 has no stash tracker: the game has no stash API. Sales shows what sold.", Tone::Warn, 4),
            "stash" => Tab::Stash,
            "sales" => Tab::Sales,
            "account" => {
                self.ui.update_settings(|s| s.show_account());
                return self.ui.open_settings();
            }
            _ => return self.open_market(),
        };
        self.ui.update_panel(move |s| s.tab = tab);
        match tab {
            Tab::Trends => self.refresh_trends(),
            Tab::Build => self.build_open(),
            Tab::Tools => self.tools_open(),
            Tab::Sales => self.sales(1, String::new()),
            _ => self.stash_open(),
        }
        self.show_panel(false);
    }

    // ---- market history ---------------------------------------------------------------------

    pub(super) fn trends(&mut self, query: TrendsQuery) {
        self.trends_query = query;
        self.refresh_trends();
    }

    pub(super) fn trend_star(&mut self, key: String) {
        let stars = &mut self.stars[self.active as usize];
        match stars.iter().position(|k| *k == key) {
            Some(at) => {
                stars.remove(at);
            }
            None => stars.push(key),
        }
        self.refresh_trends();
    }

    pub(super) fn refresh_trends(&mut self) {
        let game = self.active;
        let query = self.trends_query.clone();
        let view = match &self.g(game).prices {
            Some(index) => {
                // The age of the data itself, not of the last attempt to load it.
                let age = index.age().as_secs() / 60;
                let (mut view, urls) = trends_view(game, index, &query, &self.stars[game as usize], age);
                if index.is_refreshing() {
                    view.note.push_str(" · Loading newer ones");
                } else if index.stale {
                    view.note.push_str(" · Out of date: refresh failed");
                    if let Some(e) = &index.refresh_error {
                        view.note.push_str(&format!(" ({e})"));
                    }
                }
                if !index.type_errors.is_empty() {
                    let names: Vec<&str> = index.type_errors.iter().map(|(t, _)| t.as_str()).collect();
                    view.note.push_str(&format!(" · failed to download: {}", names.join(", ")));
                }
                self.want_icons(urls.into_iter().map(|u| (u.clone(), u)).collect());
                view
            }
            None => {
                self.refresh_prices(game);
                TrendsView { sort: query.sort, starred: query.starred, note: self.price_note(game).0, ..TrendsView::default() }
            }
        };
        self.ui.update_panel(move |s| s.trends = view);
    }

    // ---- saved searches ---------------------------------------------------------------------

    fn saved_rows(&self) -> Vec<SavedRow> {
        let game = self.active.short();
        self.saved.iter().filter(|s| s.game == game).map(|s| SavedRow { id: s.id, name: s.name.clone(), exchange: s.exchange, live: self.live_row(s.id) }).collect()
    }

    /// The rows alone: a rename in progress is left as it is.
    pub(super) fn push_saved_rows(&self) {
        let list = self.saved_rows();
        self.ui.update_panel(move |s| {
            if s.saved != list {
                s.saved = list;
            }
        });
    }

    pub(super) fn push_saved(&self) {
        let game = self.active.short();
        let list = self.saved_rows();
        let undo = self.saved_deleted.as_ref().filter(|(_, s)| s.game == game).map(|(_, s)| s.name.clone());
        self.ui.update_panel(move |s| {
            s.saved = list;
            s.saved_undo = undo;
            s.saved_edit = None;
        });
    }

    pub(super) fn save_search(&mut self, market: bool, edits: Option<(u64, crate::ui::model::QueryEdits)>) {
        // What is in the editor is what gets saved, whether or not it was searched for yet.
        if let (false, Some((generation, edits))) = (market, &edits) {
            match self.apply_check_edits(*generation, edits) {
                Ok(()) => {}
                // The item on screen is not the one the engine holds any more.
                Err(e) if e.is_empty() => return self.toast("Nothing to save yet: run a search first", Tone::Warn, 3),
                Err(e) => return self.toast(format!("Not saved: {e}"), Tone::Warn, 4),
            }
        }
        let found = if market {
            self.market_last.clone()
        } else {
            self.check.as_ref().filter(|c| c.game == self.active).and_then(|c| {
                let body = if c.query.is_exchange() { c.query.to_exchange_json().map(Body::Exchange) } else { Some(Body::Search(c.query.to_trade_json())) };
                Some((c.item.display_name().to_owned(), body?))
            })
        };
        let Some((name, body)) = found else {
            return self.toast("Nothing to save yet: run a search first", Tone::Warn, 3);
        };
        let (exchange, body) = match body {
            Body::Exchange(b) => (true, b),
            Body::Search(b) => (false, b),
        };
        let game = self.active.short().to_owned();
        if self.saved.iter().any(|s| s.game == game && s.body == body) {
            return self.toast("That search is already saved", Tone::Neutral, 2);
        }
        let unique = self.add_saved(game, name, exchange, body);
        self.persist_saved();
        self.toast(format!("Saved “{unique}” to the Market tab"), Tone::Good, 3);
    }

    /// Adds a search under a name no other of the game's has, and says which.
    fn add_saved(&mut self, game: String, name: String, exchange: bool, body: Value) -> String {
        let taken = |n: &str| self.saved.iter().any(|s| s.game == game && s.name == n);
        let mut unique = name.clone();
        let mut n = 2;
        while taken(&unique) {
            unique = format!("{name} ({n})");
            n += 1;
        }
        // Past the one deleted last, which can still be put back.
        let id = self.saved.iter().chain(self.saved_deleted.iter().map(|(_, s)| s)).map(|s| s.id).max().unwrap_or(0) + 1;
        self.saved.push(Saved { id, game, name: unique.clone(), exchange, body });
        unique
    }

    /// Copies one saved search, or all of this game's, as a code (see [`super::share`]).
    pub(super) fn share_saved(&mut self, id: Option<u64>) {
        let game = self.active;
        let chosen: Vec<&Saved> = self.saved.iter().filter(|s| s.game == game.short() && id.is_none_or(|id| s.id == id)).collect();
        if chosen.is_empty() {
            return;
        }
        let Some((code, held)) = super::share::encode_fitting(game, &chosen) else {
            return self.toast(format!("“{}” is too large for a code.", chosen[0].name), Tone::Warn, 4);
        };
        let what = match (chosen.len(), held) {
            (1, _) => format!("“{}”", chosen[0].name),
            (all, held) if held < all => format!("the first {held} of {all} searches (as many as one code holds)"),
            (all, _) => format!("{all} searches"),
        };
        match self.clipboard.as_ref().map(|cb| cb.set_text(&code)) {
            Some(Ok(())) => self.toast(format!("Copied {what} as a code. Anyone can paste it into the Market search box."), Tone::Good, 4),
            Some(Err(e)) => self.toast(format!("Could not copy: {e}"), Tone::Bad, 4),
            None => self.toast("Clipboard is unavailable. See Settings → System for details.", Tone::Bad, 4),
        }
    }

    pub(super) fn paste_saved(&mut self) {
        match self.clipboard.as_ref().and_then(|cb| cb.get_text().ok().flatten()) {
            Some(text) if super::share::is_code(&text) => self.import_saved(&text),
            _ => self.toast("No search code found on the clipboard; search codes start with “sextant-search:”.", Tone::Warn, 4),
        }
    }

    pub(super) fn import_saved(&mut self, code: &str) {
        let (game, searches, left_out) = match super::share::decode(code) {
            Ok(read) => read,
            Err(e) => return self.toast(e, Tone::Warn, 5),
        };
        let mut added = Vec::new();
        for s in searches {
            if !self.saved.iter().any(|k| k.game == game.short() && k.body == s.body) {
                added.push(self.add_saved(game.short().to_owned(), s.name, s.exchange, s.body));
            }
        }
        let place = if game == self.active { String::new() } else { format!(" for {}", game.label()) };
        let skipped = match left_out {
            0 => String::new(),
            1 => "; 1 search in it could not be read".to_owned(),
            n => format!("; {n} searches in it could not be read"),
        };
        match added.as_slice() {
            [] => return self.toast(format!("Every search in that code is saved already{skipped}"), Tone::Neutral, 3),
            [one] => self.toast(format!("Saved “{one}”{place}{skipped}"), Tone::Good, 4),
            many => self.toast(format!("Saved {} searches{place}{skipped}", many.len()), Tone::Good, 4),
        }
        self.persist_saved();
    }

    pub(super) fn run_saved(&mut self, id: u64) {
        let Some(s) = self.saved.iter().find(|s| s.id == id && s.game == self.active.short()).cloned() else { return };
        let body = if s.exchange { Body::Exchange(s.body) } else { Body::Search(s.body) };
        self.ui.update_panel(|p| p.tab = Tab::Market);
        self.market_start(s.name, body);
    }

    pub(super) fn delete_saved(&mut self, id: u64) {
        let Some(at) = self.saved.iter().position(|s| s.id == id) else { return };
        self.live_stop(id);
        self.saved_deleted = Some((at, self.saved.remove(at)));
        self.persist_saved();
    }

    pub(super) fn restore_saved(&mut self) {
        let Some((at, saved)) = self.saved_deleted.take() else { return };
        self.saved.insert(at.min(self.saved.len()), saved);
        self.persist_saved();
    }

    pub(super) fn rename_saved(&mut self, id: u64, name: String) {
        let name = name.trim().to_owned();
        let Some(at) = self.saved.iter().position(|s| s.id == id) else { return };
        if name.is_empty() || self.saved[at].name == name {
            return self.push_saved();
        }
        let game = self.saved[at].game.clone();
        if self.saved.iter().any(|s| s.id != id && s.game == game && s.name == name) {
            self.toast(format!("Another saved search is already called “{name}”"), Tone::Warn, 3);
            return self.push_saved();
        }
        self.saved[at].name = name;
        self.persist_saved();
    }

    /// Moves a search within its own game's list; the other game's entries keep their places.
    pub(super) fn move_saved(&mut self, id: u64, by: i32) {
        let Some(at) = self.saved.iter().position(|s| s.id == id) else { return };
        let game = self.saved[at].game.clone();
        let same: Vec<usize> = self.saved.iter().enumerate().filter(|(_, s)| s.game == game).map(|(i, _)| i).collect();
        let Some(pos) = same.iter().position(|i| *i == at) else { return };
        let target = pos as i64 + i64::from(by.signum());
        if target < 0 || target as usize >= same.len() {
            return;
        }
        self.saved.swap(at, same[target as usize]);
        self.persist_saved();
    }

    /// A saved search holds the query, not a result id, so the trade site is given the query.
    pub(super) fn open_saved(&mut self, id: u64) {
        let Some(s) = self.saved.iter().find(|s| s.id == id).cloned() else { return };
        let game = self.active;
        let league = self.league(game);
        let base = if s.exchange { sextant_core::trade_exchange_url(game, &league, "") } else { sextant_core::trade_site_url(game, &league, "") };
        let query = serde_json::to_string(&s.body).unwrap_or_default();
        let mut url = base.trim_end_matches('/').to_owned();
        url.push_str("?q=");
        for b in query.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(b as char),
                _ => url.push_str(&format!("%{b:02X}")),
            }
        }
        self.ui.open_url(url);
    }

    pub(super) fn open_market_site(&mut self) {
        match &self.market {
            Some(r) => {
                let url = if r.bulk { sextant_core::trade_exchange_url(r.game, &r.league, &r.id) } else { sextant_core::trade_site_url(r.game, &r.league, &r.id) };
                self.ui.open_url(url);
            }
            None => self.toast("Search first, then open the results on the trade site", Tone::Neutral, 3),
        }
    }

    fn persist_saved(&mut self) {
        if let Err(e) = store_saved(&self.saved) {
            self.toast(format!("Could not save searches: {e}"), Tone::Bad, 5);
        }
        self.push_saved();
    }

    // ---- icons ------------------------------------------------------------------------------

    /// Currency art for the active game, so prices show the orb instead of its name.
    pub(super) fn preload_icons(&mut self) {
        let game = self.active;
        let Some(data) = self.g(game).data.clone() else { return };
        let wanted: Vec<(String, String)> = data
            .statics
            .iter()
            .filter(|s| s.group == "Currency")
            .filter_map(|s| Some((icons::currency_key(game == Game::Poe2, &s.id), icon_url(s.image.as_deref()?)?)))
            .collect();
        self.want_icons(wanted);
    }

    /// Fetches the icons not yet known, off the engine thread. `(registry key, url)`.
    pub(super) fn want_icons(&mut self, wanted: Vec<(String, String)>) {
        let Some(loader) = self.icon_loader.clone() else { return };
        let todo: Vec<(String, String)> = wanted.into_iter().filter(|(key, _)| !icons::has(key) && self.icon_pending.insert(key.clone())).collect();
        if todo.is_empty() {
            return;
        }
        let bus = self.bus.clone();
        spawn("icons", move || {
            // A few at a time, so the first rows fill in before the whole list is down.
            for chunk in todo.chunks(8) {
                let got: Vec<(String, Option<Vec<u8>>)> = chunk.iter().map(|(key, url)| (key.clone(), loader(url))).collect();
                bus.post(Msg::Done(Done::Icons(got)));
            }
        });
    }

    pub(super) fn on_icons(&mut self, got: Vec<(String, Option<Vec<u8>>)>) {
        let mut any = false;
        for (key, bytes) in got {
            // Failures stay pending: one attempt per run is enough for a decoration.
            any |= bytes.is_some_and(|b| icons::put(&key, &b));
        }
        if any {
            self.ui.update_panel(|_| {});
            self.ui.update_trades(|_| {});
        }
    }
}

/// The game a status row is about, read from its key: `log.Path of Exile 2`,
/// `prices.Path of Exile`, `sales.poe1`, `state.log-state-poe2.json`. The stash tracker and
/// poeprices.info exist only for Path of Exile.
pub(super) fn status_game(key: &str) -> Option<Game> {
    if matches!(key, "stash.read" | "poeprices") {
        return Some(Game::Poe1);
    }
    key.split(['.', '-']).find_map(|part| Game::ALL.into_iter().find(|g| part == g.label() || part == g.short()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rows_are_told_apart_by_game() {
        assert_eq!(status_game("log.Path of Exile"), Some(Game::Poe1));
        assert_eq!(status_game("log.Path of Exile 2.language"), Some(Game::Poe2));
        assert_eq!(status_game("prices.Path of Exile 2"), Some(Game::Poe2));
        assert_eq!(status_game("sales.poe1"), Some(Game::Poe1));
        assert_eq!(status_game("state.log-state-poe2.json"), Some(Game::Poe2));
        assert_eq!(status_game("stash.read"), Some(Game::Poe1));
        for shared in ["hotkeys", "keys", "clipboard", "focus", "trade.session", "hotkey.command:hideout"] {
            assert_eq!(status_game(shared), None, "{shared}");
        }
    }

    #[test]
    fn categories_read_as_words() {
        assert_eq!(category_label("UniqueArmour"), "Unique Armour");
        assert_eq!(category_label("Currency"), "Currency");
        assert_eq!(category_label("DivinationCard"), "Divination Card");
        assert_eq!(category_label("LineageSupportGems"), "Lineage Support Gems");
    }

    #[test]
    fn icons_only_come_from_known_hosts() {
        assert_eq!(icon_url("/image/Art/x.png").as_deref(), Some("https://web.poecdn.com/image/Art/x.png"));
        assert!(icon_url("https://web.poecdn.com/gen/image/abc.png").is_some());
        assert!(icon_url("http://web.poecdn.com/x.png").is_none());
        assert!(icon_url("https://evil.example/web.poecdn.com/x.png").is_none());
        assert!(icon_url("https://web.poecdn.com.evil.example/x.png").is_none());
        assert!(icon_url("file:///etc/passwd").is_none());
    }

    #[test]
    fn trends_sort_by_worth_and_filter() {
        let mut index = PriceIndex::new(Game::Poe1, "Standard");
        let mk = |name: &str, chaos: f64, cat: &str| PriceEntry {
            name: name.into(),
            base_type: None,
            category: cat.into(),
            variant: None,
            links: None,
            gem_level: None,
            gem_quality: None,
            corrupted: false,
            trade_id: None,
            value: sextant_net::ninja::PriceValue { chaos: Some(chaos), divine: Some(chaos / 200.0), exalted: None },
            change_7d: Some(4.0),
            sparkline: vec![Some(0.0), None, Some(4.0)],
            trend_currency: "chaos".into(),
            listing_count: None,
            confidence: sextant_net::ninja::Confidence::High,
            icon: None,
            ..PriceEntry::default()
        };
        index.entries = vec![mk("Cheap Orb", 1.0, "Currency"), mk("Dear Orb", 400.0, "Currency"), mk("Some Card", 9.0, "DivinationCard")];
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { category: 0, filter: "".into(), ..TrendsQuery::default() }, &[], 3);
        assert_eq!(v.categories, ["Currency", "Divination Card"]);
        assert_eq!(v.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Dear Orb", "Cheap Orb"]);
        assert_eq!(v.rows[0].value, Some(Money { amount: 2.0, currency: "divine".into() }));
        // Quoted in divines, measured in chaos, and no divine here to convert with.
        assert_eq!((v.rows[0].change, v.rows[0].trend.len()), (None, 0));
        assert_eq!((v.rows[1].change, v.rows[1].trend.as_slice()), (Some(4.0), [0.0, 4.0].as_slice()));
        assert!(v.note.ends_with("updated 3 min ago"), "{}", v.note);
        let note = |mins| trends_view(Game::Poe1, &index, &TrendsQuery::default(), &[], mins).0.note;
        assert!(note(185).ends_with("updated 3 h ago"));
        assert!(note(u64::MAX / 60).ends_with("age unknown"));
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { category: 0, filter: "cheap".into(), ..TrendsQuery::default() }, &[], 0);
        assert_eq!(v.rows.len(), 1);
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { category: 9, filter: "".into(), ..TrendsQuery::default() }, &[], 0);
        assert_eq!(v.category, 1);
    }

    #[test]
    fn trends_list_the_movers_and_the_starred() {
        use sextant_net::ninja::Confidence;
        let mut index = PriceIndex::new(Game::Poe1, "Standard");
        let mk = |name: &str, cat: &str, change: Option<f64>, confidence: Confidence, variant: Option<&str>| PriceEntry {
            name: name.into(),
            category: cat.into(),
            variant: variant.map(str::to_owned),
            value: sextant_net::ninja::PriceValue { chaos: Some(10.0), ..Default::default() },
            change_7d: change,
            sparkline: change.map(|c| vec![Some(0.0), Some(c)]).unwrap_or_default(),
            trend_currency: "chaos".into(),
            confidence,
            ..PriceEntry::default()
        };
        index.entries = vec![
            mk("Steady Orb", "Currency", Some(1.0), Confidence::High, None),
            mk("Rising Orb", "Currency", Some(60.0), Confidence::Medium, None),
            mk("Falling Orb", "Currency", Some(-40.0), Confidence::High, None),
            mk("Noise Orb", "Currency", Some(900.0), Confidence::Low, None),
            mk("New Orb", "Currency", None, Confidence::High, None),
            mk("Some Card", "DivinationCard", Some(5.0), Confidence::High, None),
            mk("Doublet", "UniqueArmour", Some(5.0), Confidence::High, Some("3 passives")),
            mk("Doublet", "UniqueArmour", Some(6.0), Confidence::High, Some("5 passives")),
        ];
        let names = |q: TrendsQuery, stars: &[String]| trends_view(Game::Poe1, &index, &q, stars, 0).0.rows.into_iter().map(|r| r.name).collect::<Vec<_>>();
        assert_eq!(names(TrendsQuery { sort: TrendSort::Rising, ..Default::default() }, &[]), ["Rising Orb", "Steady Orb", "Falling Orb"], "a jump on a handful of listings is noise");
        assert_eq!(names(TrendsQuery { sort: TrendSort::Falling, ..Default::default() }, &[]), ["Falling Orb", "Steady Orb", "Rising Orb"]);
        // Starred entries come from every category, and one variant is not the other.
        let stars = [trend_key(&index.entries[3]), trend_key(&index.entries[5]), trend_key(&index.entries[7])];
        let starred = TrendsQuery { starred: true, sort: TrendSort::Rising, ..Default::default() };
        assert_eq!(names(starred.clone(), &stars), ["Noise Orb", "Doublet", "Some Card"]);
        assert_eq!(names(TrendsQuery { filter: "card".into(), ..starred.clone() }, &stars), ["Some Card"]);
        assert!(names(starred, &[]).is_empty());
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { category: 2, ..Default::default() }, &stars, 0);
        assert_eq!(v.rows.iter().filter(|r| r.starred).count(), 1);
        assert_eq!(v.stars, 3);
    }

    /// What each row says about the last days is about the price printed beside it.
    #[test]
    fn changes_are_about_the_currency_the_row_is_quoted_in() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/net");
        let mut index = PriceIndex::new(Game::Poe2, "Conquerors of Wraeclast");
        index.add_exchange_overview("Currency", &std::fs::read_to_string(root.join("ninja_poe2_exchange_currency_conquerors.json")).unwrap()).unwrap();
        let all = |sort| trends_view(Game::Poe2, &index, &TrendsQuery { sort, ..Default::default() }, &[], 0).0;
        let v = all(TrendSort::Worth);
        let row = |name: &str| v.rows.iter().find(|r| r.name == name).map(|r| (r.value.clone().unwrap().currency, r.change.map(f32::round))).unwrap();
        // poe.ninja measures this one in divines, where it fell by 44%.
        assert_eq!(row("Chaos Orb"), ("exalted".into(), Some(224.0)));
        assert_eq!(row("Mirror of Kalandra"), ("divine".into(), Some(454.0)));
        // One divine is always one divine: it is followed in exalted, which is what "1 div" is
        // followed by in its row.
        assert_eq!(row("Divine Orb"), ("divine".into(), Some(477.0)));
        assert_eq!(row("Exalted Orb"), ("exalted".into(), None));
        assert!(v.note.contains("in the currency shown"), "{}", v.note);
        let changes: Vec<f32> = all(TrendSort::Rising).rows.iter().map(|r| r.change.unwrap()).collect();
        assert!(changes.len() > 20 && changes.windows(2).all(|w| w[0] >= w[1]), "{changes:?}");
    }

    /// poe.ninja lists a cluster jewel once for each item level bracket, at very different prices.
    #[test]
    fn cluster_jewel_brackets_are_told_apart() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/net");
        let mut index = PriceIndex::new(Game::Poe1, "Covens");
        index.add_item_overview("ClusterJewel", &std::fs::read_to_string(root.join("ninja_poe1_item_clusterjewel.json")).unwrap()).unwrap();
        let keys: std::collections::BTreeSet<String> = index.entries.iter().map(trend_key).collect();
        assert_eq!(keys.len(), index.entries.len(), "every line has a star of its own");
        let bow: Vec<&PriceEntry> = index.entries.iter().filter(|e| e.name.contains("Damage with Bows") && e.variant.as_deref() == Some("8 passives")).collect();
        assert!(bow.len() > 1 && bow.iter().all(|e| entry_detail(e).contains(&format!("item level {}+", e.level_required.unwrap()))), "{bow:?}");
        // A star of an older version, without the item level, still stands for all of them and
        // is the one that is taken back.
        let old = trend_key(bow[0]).split("|ilvl ").next().unwrap().to_owned();
        assert_eq!(star_of(bow[0], &[]), trend_key(bow[0]));
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { starred: true, ..Default::default() }, std::slice::from_ref(&old), 0);
        assert_eq!(v.rows.len(), bow.len());
        assert!(v.rows.iter().all(|r| r.starred && r.key == old));
        let (v, _) = trends_view(Game::Poe1, &index, &TrendsQuery { starred: true, ..Default::default() }, &[trend_key(bow[1])], 0);
        assert_eq!(v.rows.len(), 1);
    }

    fn poe2_entry(name: &str, divine: f64, per_divine: f64) -> PriceEntry {
        PriceEntry {
            name: name.into(),
            category: "Currency".into(),
            value: sextant_net::ninja::PriceValue { chaos: None, divine: Some(divine), exalted: Some(divine * per_divine) },
            ..PriceEntry::default()
        }
    }

    #[test]
    fn poe2_history_names_its_units_and_sorts_on_one_scale() {
        // What the tester saw: one Divine Orb above 1435 Exalted Orbs. Right while a divine is
        // worth more than that, and then the row says so in exalts.
        for (per_divine, first) in [(1500.0, "Divine Orb"), (300.0, "Perfect Jeweller's Orb")] {
            let mut index = PriceIndex::new(Game::Poe2, "Standard");
            index.rates = sextant_net::ninja::Rates { primary: "divine".into(), per_primary: [("exalted".to_owned(), per_divine)].into() };
            index.entries = vec![poe2_entry("Divine Orb", 1.0, per_divine), poe2_entry("Perfect Jeweller's Orb", 1435.0 / per_divine, per_divine)];
            let (v, _) = trends_view(Game::Poe2, &index, &TrendsQuery { category: 0, filter: "".into(), ..TrendsQuery::default() }, &[], 0);
            assert_eq!(v.rows[0].name, first, "at {per_divine} ex a divine");
            let divine = v.rows.iter().find(|r| r.name == "Divine Orb").unwrap();
            assert_eq!(divine.value, Some(Money { amount: 1.0, currency: "divine".into() }));
            assert_eq!(divine.base, Some(Money { amount: per_divine, currency: "exalted".into() }), "a row in divines gives its worth in exalts");
            assert!(v.note.contains("sorted by worth in ex"), "{}", v.note);
        }
        let mut index = PriceIndex::new(Game::Poe2, "Standard");
        index.entries = vec![poe2_entry("Perfect Jeweller's Orb", 0.5, 300.0)];
        let (v, _) = trends_view(Game::Poe2, &index, &TrendsQuery { category: 0, filter: "".into(), ..TrendsQuery::default() }, &[], 0);
        assert_eq!(v.rows[0].value, Some(Money { amount: 150.0, currency: "exalted".into() }));
        assert_eq!(v.rows[0].base, None, "already in the currency the list is sorted by");
    }

    #[test]
    fn poe2_history_from_real_ninja_data_is_in_order() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/net");
        let json = std::fs::read_to_string(root.join("ninja_poe2_exchange_currency.json")).unwrap();
        let mut index = PriceIndex::new(Game::Poe2, "Standard");
        index.add_exchange_overview("Currency", &json).unwrap();
        let per_divine = index.rates.exalted_per_divine().unwrap();
        let (v, _) = trends_view(Game::Poe2, &index, &TrendsQuery { category: 0, filter: "".into(), ..TrendsQuery::default() }, &[], 0);
        assert!(v.rows.len() > 20);
        let in_exalts = |r: &TrendRow| {
            let m = r.value.as_ref().unwrap();
            match m.currency.as_str() {
                "exalted" => m.amount,
                "divine" => m.amount * per_divine,
                other => panic!("{} is quoted in {other}", r.name),
            }
        };
        for pair in v.rows.windows(2) {
            assert!(in_exalts(&pair[0]) >= in_exalts(&pair[1]) * 0.999, "{} before {}", pair[0].name, pair[1].name);
        }
        for r in &v.rows {
            let m = r.value.as_ref().unwrap();
            match &r.base {
                Some(b) => {
                    assert_eq!((m.currency.as_str(), b.currency.as_str()), ("divine", "exalted"), "{}", r.name);
                    assert!((b.amount - m.amount * per_divine).abs() < 1e-6 * b.amount.max(1.0), "{}", r.name);
                }
                None => assert_eq!(m.currency, "exalted", "{}", r.name),
            }
        }
        let divine = v.rows.iter().position(|r| r.name == "Divine Orb").unwrap();
        let architect = v.rows.iter().position(|r| r.name == "Architect's Orb").unwrap();
        assert!(architect < divine, "7.2 divines come before one");
    }
}
