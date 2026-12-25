//! The tools `sextant mcp` offers an AI assistant (the protocol is in `crate::mcp`): the
//! overlay's own checks, run on item text and builds handed in instead of copied from the game.
//!
//! Every tool goes the same way as the panel does: the same parsers, the same search the price
//! check starts with, the same modifier and crafting tables, the same caches on disk and the same
//! clients with their rate limits. Nothing here signs in: the pathofexile.com session is never
//! read, so private leagues, live searches, stash and account features are not offered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use sextant_core::build::Build;
use sextant_core::modref::ModTable;
use sextant_core::tree::PassiveTree;
use sextant_core::{FilterSchema, Game, GameData, MapProfile, ParsedItem, Profile, Rarity, parse_item};
use sextant_log::campaign::{self, Bandit, RouteOptions};
use sextant_net::builds::BuildFetcher;
use sextant_net::repoe::RepoeClient;
use sextant_net::treedata::TreeClient;
use sextant_net::{ClientConfig, DataCache, DataKind, NetError, NinjaClient, PriceIndex, TradeClient, is_private_league};

use super::build::{Library, Shown, build_view_with, tree_spec};
use super::craft::CraftOp;
use super::listing::fmt_span;
use super::mcp_review::{self, PobDesk};
use super::price::{Body, Found, Results, current_league, error_text, ninja_estimate, query_defaults, results_view, run_search, start_profile, suggest_query, trade_estimate, unique_candidates};
use super::reference::modref_view;
use super::tools::{ToolsState, build_rules, check_item};
use super::translate::{self, ViewCtx};
use super::tree::{TreeShown, tree_view_with};
use crate::config::{Config, GameChoice};
use crate::ui::model::{CraftView, Estimate, MapCheckView, MapLineView, ModFamily, Money, Tone, TreeList, currency_short, fmt_amount};

/// The most item text a tool reads: what `sextant check` accepts.
const MAX_TEXT: usize = crate::ipc::CHECK_MAX_BYTES as usize;
/// Listings a price check returns by default, and at most.
const LISTINGS: usize = 10;
const LISTINGS_MAX: usize = 40;
/// Rows of a sheet returned at most; the rest is said to be there.
const SHEET_ROWS: usize = 150;
/// Rows of one passive list returned at most.
const TREE_ROWS: usize = 80;
/// The trade site's tables are loaded again once they are this old, as the app does.
const DATA_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
/// A build's own notes are cut here.
const NOTES_MAX: usize = 4000;

/// Where the tools get their data. The live one downloads and caches like the app; tests use
/// recorded files.
pub trait Sources: Send + Sync {
    /// The user's settings, as the app reads them.
    fn settings(&self) -> &Config;
    /// The game played last, when nothing else says which.
    fn last_game(&self) -> Option<Game>;
    fn trade_data(&self, game: Game) -> Result<Arc<GameData>, String>;
    /// The trade site's filter list; searches work without it.
    fn filters(&self, game: Game) -> Option<Arc<FilterSchema>>;
    fn mod_table(&self, game: Game) -> Result<Arc<ModTable>, String>;
    /// The league set in the settings, or the current one when it is set to follow it.
    fn league(&self, game: Game) -> Result<String, String>;
    fn prices(&self, game: Game, league: &str) -> Result<Arc<PriceIndex>, String>;
    fn search(&self, game: Game, league: &str, body: &Body, count: usize) -> Result<Found, NetError>;
    /// A build from a code, a document or a link.
    fn fetch_build(&self, input: &str) -> Result<Build, String>;
    fn tree(&self, game: Game, version: &str) -> Result<(Arc<PassiveTree>, String), String>;
    /// The saved builds and which is active.
    fn library(&self) -> Library;
    fn map_profile(&self, build: u64) -> Option<MapProfile>;
    /// Path of Building's numbers for a build (as [`sextant_pob::Pob::load_build`] takes it),
    /// and what an item would change in one slot or all.
    fn pob(&self, game: Game, build: String, item: Option<(String, Option<String>)>) -> Result<(sextant_pob::Baseline, Option<sextant_pob::Comparison>), String>;
}

/// A tool call that went wrong in a way the assistant can act on: it is returned as the tool's
/// result, marked as an error, not as a protocol error.
pub type ToolResult = Result<Value, String>;

pub struct Tools {
    src: Arc<dyn Sources>,
}

impl Tools {
    pub fn new(src: Arc<dyn Sources>) -> Tools {
        Tools { src }
    }

    /// Runs a tool; `None` when there is no tool of that name.
    pub fn call(&self, name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
        let a = Args(args);
        let s = &*self.src;
        Some(match name {
            "price_check" => price_check(s, &a),
            "inspect_item" => inspect_item(s, &a),
            "craft_odds" => craft_odds(s, &a),
            "map_warnings" => map_warnings(s, &a),
            "build_summary" => build_summary(s, &a),
            "passive_plan" => passive_plan(s, &a),
            "saved_builds" => mcp_review::saved_builds(s, &a),
            "compare_builds" => mcp_review::compare_builds(s, &a),
            "simulate_item" => mcp_review::simulate_item(s, &a),
            "reference_sheet" => reference_sheet(&a, default_game(s)),
            "campaign_step" => campaign_step(&a, default_game(s)),
            _ => return None,
        })
    }
}

/// The tools that need no data from anywhere (sheets and the campaign guide), for tests of the
/// protocol.
#[cfg(test)]
pub fn offline_call(name: &str, args: &Map<String, Value>) -> Option<ToolResult> {
    let a = Args(args);
    match name {
        "reference_sheet" => Some(reference_sheet(&a, Game::Poe1)),
        "campaign_step" => Some(campaign_step(&a, Game::Poe1)),
        _ => None,
    }
}

/// The tools' definitions for `tools/list`, in a fixed order.
pub fn definitions() -> Vec<Value> {
    let game = json!({ "type": "string", "enum": ["poe1", "poe2"], "description": "Path of Exile 1 (poe1) or Path of Exile 2 (poe2). Defaults to the game chosen in Sextant's settings, else the one played last." });
    let item = json!({ "type": "string", "description": "The item's text exactly as the game copies it with Ctrl+C (Ctrl+Alt+C for modifier tiers). English client text only." });
    let build = json!({ "type": "string", "description": "A Path of Building code, a build link (pobb.in, poe.ninja, Mobalytics, Maxroll /pob/, pastebin, Solved Exile), Path of Building XML, a Path of Exile 2 .build file, or the name of a build saved in Sextant. Leave out to use the build active in Sextant for the game." });
    let read_only = |open: bool| json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": open });
    let mut tools = vec![
        json!({
            "name": "price_check",
            "title": "Price check an item",
            "description": "Prices an item the way Sextant's Ctrl+D panel does: the poe.ninja estimate where poe.ninja has one, and a search of the official trade site with the filters Sextant's price check starts with, giving the asking prices of the cheapest listings. Uses the league set in Sextant. Public listings only: this tool never signs in, so it cannot search private leagues. The trade site limits how often it may be asked; when Sextant must wait, the result says for how long.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_text": item,
                    "game": game,
                    "league": { "type": "string", "description": "Trade league to search (for example Standard). Defaults to the league set in Sextant." },
                    "profile": { "type": "string", "enum": ["quick", "exact", "broad", "base"], "description": "Which filters the search starts with: quick (the modifiers that matter most), exact (every modifier with tight ranges), broad (fewer filters at about 90% of the rolls), base (base type, item level and influences only). Defaults to the profile set in Sextant for this kind of item." },
                    "listings": { "type": "integer", "minimum": 0, "maximum": LISTINGS_MAX, "description": "How many of the cheapest listings to return (default 10)." }
                },
                "required": ["item_text"],
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "inspect_item",
            "title": "Modifier tiers and what can roll",
            "description": "Reads an item like Sextant's Inspect tab (Alt+V): its properties, each modifier with its tier and roll range where the copied text gives them, and for magic, rare and normal gear every modifier family the base can roll, with its tiers and the item level each needs. In Path of Exile 1 each family also gets its share of the prefix or suffix pool. Game data comes from RePoE.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_text": item,
                    "game": game,
                    "tiers": { "type": "boolean", "description": "List every tier of every family that can roll (long). Default false: the best tier, how many tiers there are and the lowest item level." }
                },
                "required": ["item_text"],
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "craft_odds",
            "title": "Crafting odds",
            "description": "What a crafting currency can do to an item, as Sextant's Inspect tab shows it under Craft with: which modifiers it can add or remove, the chance of each and what can happen. Path of Exile 1 chances use the game's own spawn weights; Path of Exile 2 chances are community measurements as poe2db lists them and are estimates. Leave out currency to list what can be used on the item.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_text": item,
                    "game": game,
                    "currency": { "type": "string", "description": "The currency or craft, as the game names it or by Sextant's short label: Exalted Orb, Greater Exalted Orb, Chaos, Regal, Annul, Essence, Fossil, Harvest reforge, Bench, Bone and so on." },
                    "with": { "type": "array", "items": { "type": "string" }, "description": "Omens (Path of Exile 2) or fossils (Path of Exile 1) used along with it, by name or by what they do (Prefix only, Two at once…)." },
                    "tiers": { "type": "boolean", "description": "Also list the chance of each tier of every modifier that can be added. Default false." }
                },
                "required": ["item_text"],
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "map_warnings",
            "title": "Map and waystone warnings",
            "description": "Checks a map, waystone, tablet, contract, blueprint or logbook for modifiers a build cannot run, as Sextant's map check does: the player's own rules from Sextant's settings, then the map profile of the build, then Sextant's built-in catalogue. Modifiers no rule recognises are listed separately: unchecked is not the same as safe.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_text": item,
                    "game": game,
                    "build": { "type": "string", "description": "Name of a build saved in Sextant whose map profile to rate with. Defaults to the build active in Sextant." }
                },
                "required": ["item_text"],
                "additionalProperties": false
            },
            "annotations": read_only(false)
        }),
        json!({
            "name": "build_summary",
            "title": "Build summary",
            "description": "Reads a build like Sextant's Build tab: class, level, headline numbers from Path of Building, skill groups with their gems, gear, passive tree stages and the numbers behind them. Links are downloaded from the build site; codes and documents are read without any request.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build": build,
                    "game": game
                },
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "passive_plan",
            "title": "Passives to take next",
            "description": "The passive tree lists of a build, as Sextant's tree viewer shows them: what to take next from a character's level (Path of Building saves no order, so this is a route Sextant works out), keystones, notables, jewel sockets and, for a later stage, what changes from the stage before. The passive tree data is downloaded once and cached.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "build": build,
                    "game": game,
                    "level": { "type": "integer", "minimum": 1, "maximum": 100, "description": "The character's level: steps its passive points already cover are left out." },
                    "stage": { "type": "string", "description": "Which passive tree stage of the build to use, by its title or its number from 1. Defaults to the stage for the level, else the author's." }
                },
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "reference_sheet",
            "title": "Reference sheets",
            "description": "Sextant's built-in reference sheets (Tools tab): vendor recipes, bandits, labyrinth, Betrayal, Sanctum relics, anoints, quest rewards and more, for both games. Search them by words, open one by id, or leave both out to list the sheets of a game.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to look for in every sheet's title and rows." },
                    "id": { "type": "string", "description": "A sheet's id, from a listing or a search, to return the whole sheet." },
                    "game": game
                },
                "additionalProperties": false
            },
            "annotations": read_only(false)
        }),
        json!({
            "name": "campaign_step",
            "title": "Campaign guide step",
            "description": "What Sextant's campaign guide says to do in a zone: the tasks in order with their hints, the area level, the recommended character level where the guide has one, quest rewards, and the zone that comes next. Zones visited twice return each visit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "zone": { "type": "string", "description": "The zone's name as the game shows it (The Coast, Clearfell…) or its area id (1_1_2)." },
                    "game": game,
                    "league_start": { "type": "boolean", "description": "true (default): the full league-start route with every waypoint, trial and quest reward. false: a quicker rerun with twink gear." },
                    "bandit": { "type": "string", "enum": ["kill_all", "alira", "kraityn", "oak"], "description": "Path of Exile 1 bandit choice (default kill_all)." }
                },
                "required": ["zone"],
                "additionalProperties": false
            },
            "annotations": read_only(false)
        }),
    ];
    tools.extend(mcp_review::definitions(&build, &game, &item, &read_only));
    tools
}

// ---- arguments ---------------------------------------------------------------------------------

pub(super) struct Args<'a>(pub(super) &'a Map<String, Value>);

impl Args<'_> {
    pub(super) fn text(&self, key: &str) -> Result<Option<&str>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
            Some(Value::String(s)) if s.len() > MAX_TEXT => Err(format!("“{key}” is too long to be what the game copies.")),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(format!("“{key}” must be text.")),
        }
    }

    pub(super) fn required(&self, key: &str) -> Result<&str, String> {
        self.text(key)?.ok_or_else(|| format!("“{key}” is required."))
    }

    fn flag(&self, key: &str) -> Result<Option<bool>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(format!("“{key}” must be true or false.")),
        }
    }

    pub(super) fn number(&self, key: &str, range: std::ops::RangeInclusive<u64>) -> Result<Option<u64>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => match v.as_u64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| f as u64)) {
                Some(n) if range.contains(&n) => Ok(Some(n)),
                _ => Err(format!("“{key}” must be a whole number from {} to {}.", range.start(), range.end())),
            },
        }
    }

    fn list(&self, key: &str) -> Result<Vec<String>, String> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_owned).ok_or_else(|| format!("“{key}” must be a list of names."))).collect(),
            Some(Value::String(s)) => Ok(vec![s.clone()]),
            Some(_) => Err(format!("“{key}” must be a list of names.")),
        }
    }

    fn asked_game(&self) -> Result<Option<Game>, String> {
        self.text("game")?.map(|g| parse_game(g).ok_or_else(|| format!("“game” is poe1 or poe2, not “{g}”."))).transpose()
    }

    /// The game asked for, or the one Sextant would use.
    pub(super) fn game(&self, src: &dyn Sources) -> Result<Game, String> {
        Ok(self.asked_game()?.unwrap_or_else(|| default_game(src)))
    }
}

fn parse_game(s: &str) -> Option<Game> {
    match s.trim().to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "poe1" | "1" | "poe" | "pathofexile" | "pathofexile1" => Some(Game::Poe1),
        "poe2" | "2" | "pathofexile2" => Some(Game::Poe2),
        _ => None,
    }
}

/// The game set in the settings, else the one played last, else Path of Exile 1.
fn default_game(src: &dyn Sources) -> Game {
    match src.settings().general.game {
        GameChoice::Poe1 => Game::Poe1,
        GameChoice::Poe2 => Game::Poe2,
        GameChoice::Auto | GameChoice::Both => src.last_game().unwrap_or(Game::Poe1),
    }
}

/// Reads item text of `game`.
fn item(src: &dyn Sources, a: &Args, game: Game) -> Result<(ParsedItem, Arc<GameData>), String> {
    let text = a.required("item_text")?;
    let data = src.trade_data(game).map_err(|e| format!("The {} trade data could not be loaded: {e}", game.label()))?;
    let item = parse_item(text, game, &data).map_err(|e| {
        format!("That does not look like a {} item ({e}). Pass the text exactly as the game copies it, in English; if it is from the other game, say so with “game”.", game.label())
    })?;
    Ok((item, data))
}

fn rarity(r: &Rarity) -> String {
    match r {
        Rarity::DivinationCard => "Divination Card".into(),
        Rarity::Other(s) => s.clone(),
        other => format!("{other:?}"),
    }
}

fn money(m: &Money) -> String {
    format!("{} {}", fmt_amount(m.amount), currency_short(&m.currency))
}

fn tone(t: Tone) -> &'static str {
    match t {
        Tone::Bad => "bad",
        Tone::Warn => "warning",
        Tone::Good => "good",
        Tone::Info => "info",
        Tone::Accent => "notable",
        Tone::Neutral => "neutral",
    }
}

fn header(item: &ParsedItem) -> Value {
    let mut v = json!({ "name": item.display_name(), "base": item.base_type, "rarity": rarity(&item.rarity) });
    if let Some(l) = item.item_level {
        v["item_level"] = json!(l);
    }
    if let Some(c) = &item.item_class {
        v["class"] = json!(c);
    }
    if item.flags.corrupted {
        v["corrupted"] = json!(true);
    }
    v
}

fn estimate(e: &Estimate) -> Value {
    let mut v = json!({ "source": e.source, "value": e.value });
    if !e.detail.is_empty() {
        v["detail"] = json!(e.detail);
    }
    if !e.notes.is_empty() {
        v["notes"] = json!(e.notes);
    }
    if !e.note.is_empty() {
        v["price_note"] = json!(e.note);
    }
    if !e.parts.is_empty() {
        v["drivers"] = json!(e.parts.iter().map(|(s, w)| json!({ "stat": s, "share": w })).collect::<Vec<_>>());
    }
    v
}

// ---- price check -------------------------------------------------------------------------------

fn price_check(src: &dyn Sources, a: &Args) -> ToolResult {
    let game = a.game(src)?;
    let want = a.number("listings", 0..=LISTINGS_MAX as u64)?.map_or(LISTINGS, |n| n as usize);
    let asked_profile = match a.text("profile")? {
        Some(p) if ["quick", "exact", "broad", "base"].contains(&p.trim().to_lowercase().as_str()) => Some(translate::profile_from(p)),
        Some(p) => return Err(format!("“profile” is quick, exact, broad or base, not “{p}”.")),
        None => None,
    };
    let (item, data) = item(src, a, game)?;
    let profile = asked_profile.unwrap_or_else(|| start_profile(&src.settings().price_check, &item));
    let league = match a.text("league")? {
        Some(l) => l.trim().to_owned(),
        None => src.league(game).map_err(|e| format!("The current {} league could not be found ({e}). Say which with “league”.", game.label()))?,
    };
    if is_private_league(&league) {
        return Err(format!("{league} is a private league: the trade site only shows it to signed-in members, and Sextant's MCP server never signs in."));
    }
    let pc = &src.settings().price_check;
    let mut notes: Vec<String> = Vec::new();
    let mut estimates: Vec<Value> = Vec::new();
    let mut candidates: Vec<Value> = Vec::new();
    let prices = if pc.ninja {
        match src.prices(game, &league) {
            Ok(p) => Some(p),
            Err(e) => {
                notes.push(format!("poe.ninja's prices could not be loaded: {e}"));
                None
            }
        }
    } else {
        notes.push("poe.ninja prices are switched off in Sextant's settings.".into());
        None
    };
    if let Some(index) = &prices {
        candidates = unique_candidates(&item, index).iter().map(|c| json!({ "name": c.name, "price": c.price, "unsure": c.unsure })).collect();
        match ninja_estimate(&item, index) {
            Ok(e) => estimates.push(estimate(&e)),
            Err(_) if !candidates.is_empty() => {}
            Err(why) => notes.push(why),
        }
    }

    let schema = src.filters(game);
    let defaults = query_defaults(pc, game, schema.as_deref(), Some(&data));
    let query = suggest_query(pc, &item, profile, &defaults);
    let view = translate::query_view(Some(&item), &query, &ViewCtx { schema: schema.as_deref(), data: Some(&data), pinned: &[] });
    let filters: Vec<Value> = view
        .stats
        .iter()
        .filter(|s| s.enabled)
        .map(|s| json!({ "stat": s.text, "min": s.min, "max": s.max }))
        .chain(view.ranges.iter().filter(|r| r.enabled).map(|r| json!({ "filter": r.label, "min": r.min, "max": r.max })))
        .chain(view.toggles.iter().filter_map(|t| t.state.map(|on| json!({ "filter": t.label, "is": on }))))
        .collect();
    let profiles = translate::profile_names();
    let mut search = json!({ "profile": profiles.get(Profile::ALL.iter().position(|p| *p == profile).unwrap_or(0)).cloned().unwrap_or_default(), "filters": filters });
    if item.modifiers.iter().any(|m| m.stat.is_none()) {
        notes.push("Some of the item's modifiers are not in the trade site's tables, so the search leaves them out.".into());
    }

    let body = if query.is_exchange() { query.to_exchange_json().map(Body::Exchange) } else { Some(Body::Search(query.to_trade_json())) };
    let mut listings: Vec<Value> = Vec::new();
    match body {
        None => notes.push("This item cannot be searched on the trade site.".into()),
        Some(body) => {
            let sent = match &body {
                Body::Search(b) => Some(b.clone()),
                Body::Exchange(_) => None,
            };
            let count = usize::from(pc.fetch_count).clamp(10, 100).max(want);
            match src.search(game, &league, &body, count) {
                Err(e) => match e.retry_after() {
                    Some(wait) => {
                        let sent = if matches!(e, NetError::RateLimited { local: true, .. }) { "Nothing was sent." } else { "The site refused this search." };
                        return Err(format!("The trade site's rate limit is reached: Sextant may search again in {}. {sent}", fmt_span(wait.as_secs().max(1) as i64)));
                    }
                    None => notes.push(format!("The trade search failed: {}", error_text(&e))),
                },
                Ok(found) => {
                    let mut r = Results {
                        game,
                        league: league.clone(),
                        id: found.search.id.clone(),
                        total: found.search.total,
                        fetched: found.fetched,
                        listings: found.listings,
                        row_index: Vec::new(),
                        exchange: found.exchange,
                        bulk: found.bulk,
                        wanted: found.wanted,
                        confirm: None,
                        fetch_note: found.fetch_error.as_ref().map(|e| format!("Not every listing could be loaded: {}", error_text(e))),
                        body: sent,
                        summary: None,
                        more_pending: false,
                        origin: None,
                        search: found.search,
                    };
                    let (rows, summary) = results_view(&mut r, prices.as_ref().map(|p| &p.rates), false);
                    if let Some(s) = &summary {
                        let stack = item.stack_size.as_ref().map(|s| s.count);
                        estimates.push(estimate(&trade_estimate(s, r.total, if r.bulk { stack } else { None }, r.bulk)));
                    }
                    notes.extend(rows.notes.iter().map(|(n, _)| n.clone()));
                    search["total"] = json!(r.total);
                    search["url"] = json!(if r.bulk { sextant_core::trade_exchange_url(game, &league, &r.id) } else { sextant_core::trade_site_url(game, &league, &r.id) });
                    listings = rows
                        .listings
                        .iter()
                        .filter(|row| !row.gone)
                        .take(want)
                        .map(|row| {
                            let mut v = json!({ "price": row.price.as_ref().map(money), "listed": row.age, "instant_buyout": row.instant });
                            if row.count > 1 {
                                v["same_seller_and_price"] = json!(row.count);
                            }
                            if !row.detail.is_empty() {
                                v["detail"] = json!(row.detail);
                            }
                            if let Some(o) = row.offers.first() {
                                v["unit_price"] = json!(money(&o.unit));
                                v["ratio"] = json!(o.ratio);
                                v["stock"] = json!(o.stock);
                            }
                            v
                        })
                        .collect();
                }
            }
        }
    }
    Ok(json!({
        "game": game.short(),
        "league": league,
        "item": header(&item),
        "estimates": estimates,
        "unique_candidates": candidates,
        "search": search,
        "listings": listings,
        "notes": notes,
    }))
}

// ---- inspect -----------------------------------------------------------------------------------

fn family(f: &ModFamily, all: bool) -> Value {
    let mut v = json!({ "text": f.text, "tiers": f.tiers.len() });
    if !f.chance.is_empty() {
        v["chance"] = json!(f.chance);
    }
    if f.have {
        v["on_item"] = json!(true);
        if let Some((best, worst)) = f.have_tiers {
            let label = |i: usize| f.tiers.get(i).map(|t| t.0.clone()).unwrap_or_default();
            v["item_tier"] = json!(if best == worst { label(best) } else { format!("{}–{}", label(best), label(worst)) });
        }
    }
    if all {
        v["tiers"] = json!(f.tiers.iter().map(|(label, level, text, reachable)| json!({ "tier": label, "item_level": level, "text": text, "reachable": reachable })).collect::<Vec<_>>());
    } else if let Some(min) = f.tiers.iter().map(|t| t.1).min() {
        v["lowest_item_level"] = json!(min);
        if let Some(best) = f.tiers.first() {
            v["best_tier"] = json!(best.0);
        }
    }
    v
}

fn inspect_item(src: &dyn Sources, a: &Args) -> ToolResult {
    let game = a.game(src)?;
    let all = a.flag("tiers")?.unwrap_or(false);
    let (item, _) = item(src, a, game)?;
    let view = translate::item_view(&item, &[]);
    let mods: Vec<Value> = view
        .mods
        .iter()
        .map(|m| {
            let mut v = json!({ "text": m.text, "kind": m.kind });
            if !m.tier.is_empty() {
                v["tier"] = json!(m.tier);
            }
            if !m.range.is_empty() {
                v["range"] = json!(m.range);
            }
            if let Some(r) = m.roll {
                v["roll_percent"] = json!((r * 100.0).round());
            }
            v
        })
        .collect();
    let mut out = json!({
        "game": game.short(),
        "item": header(&item),
        "tags": view.tags.iter().map(|t| t.text.clone()).collect::<Vec<_>>(),
        "properties": view.props.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
        "modifiers": mods,
    });
    if !view.links.is_empty() {
        out["links"] = json!(view.links.iter().map(|(k, v)| json!({ "name": k, "url": v })).collect::<Vec<_>>());
    }
    if super::reference::has_affixes(&item) {
        match src.mod_table(game) {
            Ok(table) => match modref_view(&table, &item) {
                Some(r) => {
                    out["can_roll"] = json!({
                        "prefixes": r.prefixes.iter().map(|f| family(f, all)).collect::<Vec<_>>(),
                        "suffixes": r.suffixes.iter().map(|f| family(f, all)).collect::<Vec<_>>(),
                        "item_has": { "prefixes": r.have.0, "suffixes": r.have.1 },
                        "not_from_base": r.others.iter().map(|(t, k)| json!({ "text": t, "kind": k })).collect::<Vec<_>>(),
                        "note": r.note,
                    });
                }
                None => out["can_roll_note"] = json!("Nothing in the game data rolls on this item."),
            },
            Err(e) => out["can_roll_note"] = json!(format!("The game's modifier data could not be loaded: {e}")),
        }
    }
    Ok(out)
}

// ---- crafting ----------------------------------------------------------------------------------

/// A name as it is compared: lower case, letters and digits only, words apart.
fn norm(s: &str) -> String {
    s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The crafting view with one currency picked and its omens or fossils on, both chosen by name.
struct CraftBench<'a> {
    table: &'a ModTable,
    item: &'a ParsedItem,
    data: Option<&'a GameData>,
    prices: Option<&'a PriceIndex>,
    poe2: Option<sextant_core::craft::Choice>,
    poe1: super::craft_poe1::Picked,
}

impl CraftBench<'_> {
    fn apply(&mut self, op: CraftOp) {
        match self.item.game {
            Game::Poe1 => super::craft_poe1::apply(&mut self.poe1, op),
            Game::Poe2 => self.poe2 = super::craft::apply(self.poe2.take(), op),
        }
    }

    fn view(&mut self) -> CraftView {
        match self.item.game {
            Game::Poe1 => super::craft_poe1::craft_view(self.table, self.item, &mut self.poe1, self.data, self.prices).0,
            Game::Poe2 => super::craft::craft_view(self.table, self.item, &mut self.poe2, self.data, self.prices).0,
        }
    }

    fn clear(&mut self) {
        self.poe2 = None;
        self.poe1 = Default::default();
    }

    /// Picks the currency called `name`: a grade's full name first (Greater Exalted Orb), then
    /// the short label (Exalt), then a name that contains the words.
    fn pick(&mut self, name: &str) -> Result<CraftView, String> {
        let want = norm(name);
        let orbs = self.view().orbs;
        let short = |s: &str| norm(s).trim_end_matches(" orb").trim_start_matches("orb of ").to_owned();
        for pass in 0..3 {
            for (i, orb) in orbs.iter().enumerate() {
                self.clear();
                self.apply(CraftOp::Pick(i));
                let view = self.view();
                let Some(chosen) = &view.chosen else { continue };
                let grade_names: Vec<String> = chosen.grades.iter().map(|g| g.help.split(" · ").next().unwrap_or_default().to_owned()).collect();
                let grade = match pass {
                    0 => grade_names.iter().position(|g| norm(g) == want).or_else(|| (norm(&chosen.name) == want).then_some(usize::MAX)),
                    1 => (norm(&orb.label) == want || short(&orb.label) == short(name) || short(&chosen.name) == short(name)).then_some(usize::MAX),
                    _ => grade_names.iter().position(|g| norm(g).contains(&want)).or_else(|| (norm(&orb.label).contains(&want) || norm(&chosen.name).contains(&want)).then_some(usize::MAX)),
                };
                match grade {
                    Some(usize::MAX) => return Ok(view),
                    Some(g) => {
                        self.apply(CraftOp::Grade(g));
                        return Ok(self.view());
                    }
                    None => {}
                }
            }
        }
        self.clear();
        Err(format!("“{name}” is none of the currencies Sextant knows for this item: {}.", orbs.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", ")))
    }

    /// Turns on the omen or fossil called `name`.
    fn with(&mut self, view: CraftView, name: &str) -> Result<CraftView, String> {
        let want = norm(name);
        let chosen = view.chosen.as_ref().ok_or("No currency is picked.")?;
        let at = chosen
            .omens
            .iter()
            .position(|o| norm(&o.label) == want || norm(&o.name) == want || norm(o.name.split(':').next().unwrap_or_default()) == want)
            .or_else(|| chosen.omens.iter().position(|o| norm(&o.name).contains(&want) || norm(&o.label).contains(&want)));
        match at {
            Some(i) if chosen.omens[i].on => Ok(view),
            Some(i) => {
                self.apply(CraftOp::Extra(i));
                Ok(self.view())
            }
            None if chosen.omens.is_empty() => Err(format!("Nothing is used together with {}.", chosen.name)),
            None => Err(format!("“{name}” cannot be used with {}. These can: {}.", chosen.name, chosen.omens.iter().map(|o| o.name.split(':').next().unwrap_or_default().to_owned()).collect::<Vec<_>>().join(", "))),
        }
    }
}

fn craft_odds(src: &dyn Sources, a: &Args) -> ToolResult {
    let game = a.game(src)?;
    let all = a.flag("tiers")?.unwrap_or(false);
    let extras = a.list("with")?;
    let (item, data) = item(src, a, game)?;
    let table = src.mod_table(game).map_err(|e| format!("The game's modifier data could not be loaded: {e}"))?;
    // Prices make the costs; without poe.ninja the odds are still there.
    let prices = if src.settings().price_check.ninja { src.league(game).and_then(|league| src.prices(game, &league)).ok() } else { None };
    let mut bench = CraftBench { table: &table, item: &item, data: Some(&data), prices: prices.as_deref(), poe2: None, poe1: Default::default() };
    let bare = bench.view();
    if bare.orbs.is_empty() {
        return Err("Sextant has no crafting odds for this item: it is not gear whose base the game data knows (uniques, currency and gems have none).".into());
    }
    let usable = |v: &CraftView| v.orbs.iter().map(|o| if o.blocked.is_empty() { json!({ "currency": o.label }) } else { json!({ "currency": o.label, "cannot": o.blocked }) }).collect::<Vec<_>>();
    let Some(currency) = a.text("currency")? else {
        return Ok(json!({ "game": game.short(), "item": header(&item), "currencies": usable(&bare), "note": "Pass one of these as “currency” for its odds." }));
    };
    let mut view = bench.pick(currency)?;
    for name in &extras {
        view = bench.with(view, name)?;
    }
    let chosen = view.chosen.ok_or("No currency is picked.")?;
    let mut out = json!({
        "game": game.short(),
        "item": header(&item),
        "currency": chosen.name,
    });
    if let Some(p) = &chosen.price {
        out["price"] = json!(money(p));
    }
    if !chosen.blocked.is_empty() {
        out["cannot"] = json!(chosen.blocked);
    }
    if !chosen.grades.is_empty() {
        out["grades"] = json!(chosen.grades.iter().map(|g| json!({ "grade": g.label, "name": g.help, "chosen": g.on })).collect::<Vec<_>>());
    }
    if !chosen.omens.is_empty() {
        out[chosen.omens_title.to_lowercase()] = json!(chosen.omens.iter().map(|o| json!({ "name": o.name, "does": o.label, "used": o.on })).collect::<Vec<_>>());
    }
    if !chosen.results.is_empty() {
        out["outcomes"] = json!(chosen.results.iter().map(|(what, p)| if p.is_empty() { json!({ "result": what }) } else { json!({ "result": what, "chance": p }) }).collect::<Vec<_>>());
    }
    if !chosen.targets.is_empty() {
        out["acts_on"] = json!({ "title": chosen.targets_title, "modifiers": chosen.targets.iter().map(|(t, p)| json!({ "text": t, "chance": p })).collect::<Vec<_>>() });
    }
    if !chosen.sides.is_empty() {
        out["can_add"] = json!(chosen
            .sides
            .iter()
            .map(|s| json!({
                "title": s.title,
                "modifiers": s.rows.iter().map(|r| {
                    let mut v = json!({ "text": r.text, "chance": r.chance, "tiers": r.span });
                    if !r.mark.is_empty() {
                        v["kind"] = json!(r.mark);
                    }
                    if all {
                        v["by_tier"] = json!(r.tiers.iter().map(|t| json!({ "tier": t.label, "level": t.level, "text": t.text, "chance": t.chance })).collect::<Vec<_>>());
                    }
                    v
                }).collect::<Vec<_>>()
            }))
            .collect::<Vec<_>>());
    }
    if !chosen.essences.is_empty() {
        out["guaranteed"] = json!(chosen
            .essences
            .iter()
            .map(|e| {
                let mut v = json!({ "name": e.name, "adds": e.text, "side": e.side });
                if !e.cost.is_empty() {
                    v["cost"] = json!(e.cost);
                } else if let Some(p) = &e.price {
                    v["price"] = json!(money(p));
                }
                if !e.blocked.is_empty() {
                    v["cannot"] = json!(e.blocked);
                }
                v
            })
            .collect::<Vec<_>>());
    }
    out["notes"] = json!(chosen.notes);
    Ok(out)
}

// ---- maps --------------------------------------------------------------------------------------

fn map_line(l: &MapLineView) -> Value {
    let mut v = json!({ "text": l.text, "label": l.label, "severity": match l.tone { Tone::Bad => "cannot run", Tone::Warn => "warning", Tone::Good => "wanted", _ => "note" } });
    if !l.note.is_empty() {
        v["note"] = json!(l.note);
    }
    if !l.rule.is_empty() {
        v["rule"] = json!(l.rule);
    }
    v
}

fn map_view(m: &MapCheckView) -> Value {
    json!({
        "headline": m.headline,
        "verdict": tone(m.tone),
        "dangers": m.dangers.iter().map(map_line).collect::<Vec<_>>(),
        "wanted": m.good.iter().map(map_line).collect::<Vec<_>>(),
        "recognised_harmless": m.recognised,
        "not_checked": m.unknown,
        "rated_with": m.profile,
        "broken_rules": m.broken_rules,
    })
}

fn map_warnings(src: &dyn Sources, a: &Args) -> ToolResult {
    let game = a.game(src)?;
    let (item, _) = item(src, a, game)?;
    if !super::tools::is_checked(&item) {
        return Err("This is not a map, waystone, tablet, contract, blueprint or logbook with modifiers.".into());
    }
    let library = src.library();
    let stored = match a.text("build")? {
        Some(name) => Some(saved_build(&library, game, name).ok_or_else(|| format!("No {} build called “{name}” is saved in Sextant.", game.label()))?),
        None => library.active(game),
    };
    let profile = stored.and_then(|s| src.map_profile(s.id));
    let cfg = src.settings();
    let rules = build_rules(&cfg.map_check, profile.as_ref(), game);
    let mut view = check_item(&item, &rules.rules).ok_or("Sextant has no rules to check this item with.")?;
    view.profile = match (stored.map(|s| s.name()), &profile) {
        (Some(name), Some(_)) => format!("Rated with the map profile for “{name}”"),
        (Some(name), None) => format!("Rated with general settings (“{name}” has no map profile; Tools → Map check in Sextant creates one)"),
        (None, _) => "Rated with general settings".to_owned(),
    };
    view.broken_rules = rules.errors;
    if let Some(p) = &profile {
        view.broken_rules.extend(p.validate(game).iter().map(|e| format!("Map profile: {e}")));
    }
    let mut out = json!({ "game": game.short(), "item": header(&item) });
    out["check"] = map_view(&view);
    if !cfg.map_check.enabled {
        out["note"] = json!("The map check is switched off in Sextant's settings, so the overlay does not show this; these are the rules it would use.");
    }
    Ok(out)
}

// ---- builds ------------------------------------------------------------------------------------

/// A saved build of `game` by name, ignoring case.
fn saved_build<'a>(library: &'a Library, game: Game, name: &str) -> Option<&'a super::build::Stored> {
    let want = name.trim();
    library.builds.iter().filter(|b| b.build.game == game).find(|b| b.name().eq_ignore_ascii_case(want))
}

/// The build asked for: a saved one by name, one from a code, document or link, or the active one.
pub(super) fn which_build(src: &dyn Sources, a: &Args) -> Result<(Build, String), String> {
    match a.text("build")? {
        Some(input) => named_build(src, a, input),
        None => {
            let game = a.game(src)?;
            src.library().active(game).map(|s| (s.build.clone(), s.name())).ok_or_else(|| format!("No {} build is active in Sextant. Pass one with “build”.", game.label()))
        }
    }
}

/// A saved build by name, or one from a code, document or link.
pub(super) fn named_build(src: &dyn Sources, a: &Args, input: &str) -> Result<(Build, String), String> {
    let game = a.game(src)?;
    let library = src.library();
    let explicit = a.text("game")?.is_some();
    let saved = saved_build(&library, game, input).or_else(|| (!explicit).then(|| Game::ALL.iter().find_map(|g| saved_build(&library, *g, input))).flatten());
    match saved {
        Some(s) => Ok((s.build.clone(), s.name())),
        None => {
            let b = src.fetch_build(input)?;
            let name = b.name.trim().to_owned();
            Ok((b, name))
        }
    }
}

fn build_summary(src: &dyn Sources, a: &Args) -> ToolResult {
    let (build, name) = which_build(src, a)?;
    let table = src.mod_table(build.game).ok();
    let v = build_view_with(&build, &Shown::default(), table.as_deref());
    let mut notes = v.notes.trim().to_owned();
    if notes.chars().count() > NOTES_MAX {
        notes = notes.chars().take(NOTES_MAX).collect::<String>() + "…";
    }
    let pairs = |list: &[(String, String)]| list.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>();
    Ok(json!({
        "game": build.game.short(),
        "name": if name.is_empty() { v.subtitle.split(" · ").next().unwrap_or_default().to_owned() } else { name },
        "summary": v.subtitle,
        "author": v.author,
        "link": v.link,
        "headline": pairs(&v.summary),
        "skills": v.skills.iter().map(|s| json!({
            "group": s.label,
            "detail": s.detail,
            "main": s.main,
            "disabled": s.disabled,
            "gems": s.gems.iter().map(|(name, detail, on)| json!({ "name": name, "detail": detail, "enabled": on })).collect::<Vec<_>>(),
            "notes": s.notes,
        })).collect::<Vec<_>>(),
        "gear_set": v.sets.get(v.set).cloned().unwrap_or_default(),
        "gear": v.items.iter().map(|i| json!({ "slot": i.slot, "name": i.name, "base": i.base, "modifiers": i.mods })).collect::<Vec<_>>(),
        "tree_stages": v.trees.iter().map(|(t, d, n)| json!({ "title": t, "detail": d, "notes": n })).collect::<Vec<_>>(),
        "stats": v.stats.iter().map(|(title, rows)| json!({ "group": title, "values": pairs(rows) })).collect::<Vec<_>>(),
        "source": pairs(&v.source),
        "notes": notes,
    }))
}

fn tree_list(l: &TreeList) -> Value {
    let rows: Vec<Value> = l.rows.iter().take(TREE_ROWS).map(|r| if r.detail.is_empty() { json!({ "name": r.name }) } else { json!({ "name": r.name, "detail": r.detail }) }).collect();
    let mut v = json!({ "list": l.title, "rows": rows });
    if l.rows.len() > TREE_ROWS {
        v["more"] = json!(l.rows.len() - TREE_ROWS);
    }
    if !l.note.is_empty() {
        v["note"] = json!(l.note);
    }
    v
}

fn passive_plan(src: &dyn Sources, a: &Args) -> ToolResult {
    let level = a.number("level", 1..=100)?.map(|l| l as u32);
    let (build, name) = which_build(src, a)?;
    if build.trees.is_empty() {
        return Err("This build has no passive tree.".into());
    }
    let titles: Vec<String> = build.trees.iter().enumerate().map(|(i, t)| if t.title.trim().is_empty() { format!("Stage {}", i + 1) } else { t.title.trim().to_owned() }).collect();
    let spec = match a.text("stage")? {
        Some(s) => match s.trim().parse::<usize>() {
            Ok(n) if (1..=titles.len()).contains(&n) => n - 1,
            _ => titles.iter().position(|t| t.eq_ignore_ascii_case(s.trim())).ok_or_else(|| format!("The build has no stage “{s}”. Its stages: {}.", titles.join(", ")))?,
        },
        None => tree_spec(&build, &Shown { level, ..Shown::default() }).0,
    };
    let version = build.trees[spec].version.clone();
    let (tree, label) = src.tree(build.game, &version).map_err(|e| format!("The passive tree could not be loaded: {e}"))?;
    let view = tree_view_with(&build, &TreeShown { spec, compare: None, level, art: false }, &tree, &label);
    let mut out = json!({
        "game": build.game.short(),
        "build": name,
        "stages": titles,
        "stage": titles[spec],
        "points": view.points,
        "lists": view.lists.iter().map(tree_list).collect::<Vec<_>>(),
    });
    let notes: Vec<&String> = std::iter::once(&view.note).filter(|n| !n.is_empty()).chain(view.notes.iter().filter(|n| **n != view.note)).collect();
    if !notes.is_empty() {
        out["notes"] = json!(notes);
    }
    Ok(out)
}

// ---- sheets and the campaign -------------------------------------------------------------------

fn reference_sheet(a: &Args, fallback: Game) -> ToolResult {
    let game = a.asked_game()?;
    if let Some(id) = a.text("id")? {
        let found = match game {
            Some(g) => sextant_core::sheet(g, id.trim()),
            None => sextant_core::sheet(fallback, id.trim()).or_else(|| Game::ALL.iter().find_map(|g| sextant_core::sheet(*g, id.trim()))),
        };
        let s = found.ok_or_else(|| format!("There is no sheet “{id}”. Leave out “id” to list them."))?;
        let rows: Vec<Value> = s.rows.iter().take(SHEET_ROWS).map(|r| {
            let mut v = json!({ "label": r.label, "cells": r.cells });
            if let Some(t) = &r.tag {
                v["tag"] = json!(t);
            }
            v
        }).collect();
        let mut out = json!({
            "game": s.game.short(),
            "id": s.id,
            "title": s.title,
            "category": s.category,
            "columns": s.columns,
            "rows": rows,
            "notes": s.notes,
            "source": s.source,
            "source_url": s.source_url,
            "licence": s.license,
            "version": s.version_note,
        });
        if s.rows.len() > SHEET_ROWS {
            out["more_rows"] = json!(s.rows.len() - SHEET_ROWS);
        }
        return Ok(out);
    }
    if let Some(q) = a.text("query")? {
        let mut hits = sextant_core::search_all_sheets(game.unwrap_or(fallback), q, 40);
        if let Some(g) = game {
            hits.retain(|h| h.game == g);
        }
        return Ok(json!({
            "query": q,
            "hits": hits.iter().map(|h| {
                let column = sextant_core::sheet(h.game, &h.sheet_id).and_then(|s| s.columns.get(h.column)).cloned().unwrap_or_default();
                json!({ "game": h.game.short(), "sheet_id": h.sheet_id, "sheet": h.sheet_title, "row": h.label, "column": column, "text": h.snippet })
            }).collect::<Vec<_>>(),
        }));
    }
    let g = game.unwrap_or(fallback);
    Ok(json!({
        "game": g.short(),
        "sheets": sextant_core::sheets(g).iter().map(|s| json!({ "id": s.id, "title": s.title, "category": s.category })).collect::<Vec<_>>(),
    }))
}

fn campaign_step(a: &Args, fallback: Game) -> ToolResult {
    let game = a.asked_game()?.unwrap_or(fallback);
    let zone = a.required("zone")?;
    let bandit = match a.text("bandit")?.map(|b| b.trim().to_ascii_lowercase()) {
        None => Bandit::KillAll,
        Some(b) => match b.as_str() {
            "kill_all" | "kill all" | "killall" | "none" => Bandit::KillAll,
            "alira" => Bandit::Alira,
            "kraityn" => Bandit::Kraityn,
            "oak" => Bandit::Oak,
            _ => return Err(format!("“bandit” is kill_all, alira, kraityn or oak, not “{b}”.")),
        },
    };
    let options = RouteOptions { bandit, league_start: a.flag("league_start")?.unwrap_or(true) };
    let steps = campaign::steps_for(game, options);
    let want = norm(zone.trim_start_matches("The ").trim_start_matches("the "));
    let matches = |s: &campaign::CampaignStep| {
        s.area_id.eq_ignore_ascii_case(zone.trim()) || norm(s.zone.trim_start_matches("The ")) == want
    };
    let found: Vec<usize> = steps.iter().enumerate().filter(|(_, s)| matches(s.step)).map(|(i, _)| i).collect();
    if found.is_empty() {
        return Err(format!("The {} campaign guide has no zone “{zone}” on this route.", game.label()));
    }
    let visits: Vec<Value> = found
        .iter()
        .map(|&i| {
            let s = steps[i].step;
            let mut v = json!({
                "act": steps[i].act,
                "zone": s.zone,
                "area_id": s.area_id,
                "objective": s.objective,
                "tasks": s.tasks.iter().map(|t| {
                    let mut v = json!({ "do": t.text });
                    if t.optional {
                        v["optional"] = json!(true);
                    }
                    if !t.hints.is_empty() {
                        v["hints"] = json!(t.hints);
                    }
                    v
                }).collect::<Vec<_>>(),
            });
            if let Some(l) = s.level {
                v["area_level"] = json!(l);
            }
            if let Some((enter, leave)) = s.recommended {
                v["recommended_level"] = json!({ "enter": enter, "leave": leave });
            }
            let facts: Vec<&str> = [(s.town, "town"), (s.waypoint, "take the waypoint"), (s.trial, "ascendancy trial"), (s.lab, "labyrinth"), (s.boss, "boss"), (s.quest_reward, "quest reward"), (s.optional, "can be skipped")]
                .into_iter()
                .filter_map(|(on, what)| on.then_some(what))
                .collect();
            if !facts.is_empty() {
                v["facts"] = json!(facts);
            }
            let rewards: Vec<Value> = s.quest_rewards().iter().map(|(q, o)| json!({ "quest": q.name, "offer": o.id })).collect();
            if !rewards.is_empty() {
                v["quest_rewards"] = json!(rewards);
            }
            if !s.recipes.is_empty() {
                v["bench_recipes"] = json!(s.recipes);
            }
            if let Some(next) = steps.get(i + 1) {
                v["next_zone"] = json!(next.step.zone);
            }
            v
        })
        .collect();
    Ok(json!({ "game": game.short(), "route": if options.league_start { "league start" } else { "rerun" }, "visits": visits }))
}

// ---- the live sources --------------------------------------------------------------------------

/// What is loaded and kept while the server runs.
#[derive(Default)]
struct Loaded {
    data: [Option<(Arc<GameData>, Instant)>; 2],
    filters: [Option<(Arc<FilterSchema>, Instant)>; 2],
    tables: [Option<Arc<ModTable>>; 2],
    leagues: [Option<(String, Instant)>; 2],
    prices: HashMap<(Game, String), Arc<PriceIndex>>,
    trees: HashMap<(Game, String), (Arc<PassiveTree>, String)>,
}

/// Data from the network and Sextant's caches, through the same clients as the app.
pub struct Live {
    cfg: Config,
    net: ClientConfig,
    cache: DataCache,
    price_cache: DataCache,
    clients: [Arc<TradeClient>; 2],
    ninja: Option<NinjaClient>,
    /// One lock for all of it: a second call waits for a download the first one started.
    loaded: Mutex<Loaded>,
    pob: PobDesk,
}

impl Live {
    pub fn new(cfg: Config) -> Live {
        let net = ClientConfig { proxy: cfg.general.proxy.clone().filter(|p| !p.trim().is_empty()), ..ClientConfig::default() };
        let client = |game: Game| {
            let c = TradeClient::new(game, net.clone()).or_else(|e| {
                crate::status::log(&format!("the proxy setting was rejected ({e}); connecting directly"));
                TradeClient::new(game, ClientConfig::default())
            });
            Arc::new(c.expect("HTTP client"))
        };
        Live {
            clients: Game::ALL.map(client),
            ninja: NinjaClient::new(&net).ok(),
            cache: DataCache::new(Config::cache_dir()),
            price_cache: DataCache::for_prices(Config::cache_dir()),
            net,
            cfg,
            loaded: Mutex::new(Loaded::default()),
            pob: PobDesk::default(),
        }
    }

    fn loaded(&self) -> std::sync::MutexGuard<'_, Loaded> {
        self.loaded.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Sources for Live {
    fn settings(&self) -> &Config {
        &self.cfg
    }

    fn last_game(&self) -> Option<Game> {
        super::keep::kept_game()
    }

    fn trade_data(&self, game: Game) -> Result<Arc<GameData>, String> {
        let mut l = self.loaded();
        if let Some((d, at)) = &l.data[game as usize]
            && at.elapsed() < DATA_REFRESH
        {
            return Ok(d.clone());
        }
        let (client, cache) = (&self.clients[game as usize], self.cache.clone().with_max_age(DATA_REFRESH));
        let doc = |kind| cache.trade_data(client, kind).map_err(|e| error_text(&e));
        let (stats, items, statics) = (doc(DataKind::Stats)?, doc(DataKind::Items)?, doc(DataKind::Static)?);
        let data = Arc::new(GameData::from_json(game, &stats.body, &items.body, &statics.body).map_err(|e| e.to_string())?);
        l.data[game as usize] = Some((data.clone(), Instant::now()));
        Ok(data)
    }

    fn filters(&self, game: Game) -> Option<Arc<FilterSchema>> {
        let mut l = self.loaded();
        let i = game as usize;
        if l.filters[i].as_ref().is_none_or(|(_, at)| at.elapsed() >= DATA_REFRESH) {
            let doc = self.cache.clone().with_max_age(DATA_REFRESH).trade_data(&self.clients[i], DataKind::Filters).ok();
            if let Some(schema) = doc.and_then(|doc| FilterSchema::from_json(game, &doc.body).ok()) {
                l.filters[i] = Some((Arc::new(schema), Instant::now()));
            }
        }
        l.filters[i].as_ref().map(|(schema, _)| schema.clone())
    }

    fn mod_table(&self, game: Game) -> Result<Arc<ModTable>, String> {
        let mut l = self.loaded();
        if let Some(t) = &l.tables[game as usize] {
            return Ok(t.clone());
        }
        let table = RepoeClient::new(game, &self.net).and_then(|c| c.mod_table(&self.cache)).map_err(|e| e.to_string())?;
        let table = Arc::new(table.table);
        l.tables[game as usize] = Some(table.clone());
        Ok(table)
    }

    fn league(&self, game: Game) -> Result<String, String> {
        let set = match game {
            Game::Poe1 => &self.cfg.leagues.poe1,
            Game::Poe2 => &self.cfg.leagues.poe2,
        };
        let set = set.trim();
        // One the app looked up is looked up again, as the app does; one the user chose is not.
        if !set.is_empty() && (!self.cfg.leagues.is_auto(game as usize) || is_private_league(set)) {
            return Ok(set.to_owned());
        }
        let mut l = self.loaded();
        let kept = &mut l.leagues[game as usize];
        if let Some((league, at)) = kept
            && at.elapsed() < super::LEAGUE_RECHECK
        {
            return Ok(league.clone());
        }
        let last = kept.take().map(|(league, _)| league).or_else(|| Some(set.to_owned()).filter(|s| !s.is_empty()));
        // Offline or the sites are down: what was found last time stays.
        let league = current_league(&self.clients[game as usize], self.ninja.as_ref(), game).or_else(|e| last.ok_or(e))?;
        *kept = Some((league.clone(), Instant::now()));
        Ok(league)
    }

    fn prices(&self, game: Game, league: &str) -> Result<Arc<PriceIndex>, String> {
        let key = (game, league.to_owned());
        if let Some(p) = self.loaded().prices.get(&key).filter(|p| p.age() < sextant_net::DEFAULT_PRICE_MAX_AGE) {
            return Ok(p.clone());
        }
        let ninja = self.ninja.as_ref().ok_or("the poe.ninja client could not be set up")?;
        let (index, _) = ninja.price_index_cached(&self.price_cache, game, league).map_err(|e| e.to_string())?;
        let index = Arc::new(index);
        self.loaded().prices.insert(key, index.clone());
        Ok(index)
    }

    fn search(&self, game: Game, league: &str, body: &Body, count: usize) -> Result<Found, NetError> {
        run_search(&self.clients[game as usize], league, body, count)
    }

    fn fetch_build(&self, input: &str) -> Result<Build, String> {
        BuildFetcher::new(&self.net).and_then(|f| f.fetch(input)).map_err(|e| e.to_string())
    }

    fn tree(&self, game: Game, version: &str) -> Result<(Arc<PassiveTree>, String), String> {
        let key = (game, version.to_owned());
        if let Some(t) = self.loaded().trees.get(&key) {
            return Ok(t.clone());
        }
        let wanted = Some(version).filter(|v| !v.trim().is_empty());
        let (tree, label) = TreeClient::new(&self.net).and_then(|c| c.fetch(game, wanted, &self.cache)).map_err(|e| e.to_string())?;
        let found = (Arc::new(tree), label);
        self.loaded().trees.insert(key, found.clone());
        Ok(found)
    }

    fn library(&self) -> Library {
        Library::load()
    }

    fn map_profile(&self, build: u64) -> Option<MapProfile> {
        ToolsState::load().profile(build).cloned()
    }

    fn pob(&self, game: Game, build: String, item: Option<(String, Option<String>)>) -> Result<(sextant_pob::Baseline, Option<sextant_pob::Comparison>), String> {
        self.pob.ask(game, self.cfg.builds.pob_dir(game).map(Into::into), build, item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(path)).unwrap()
    }

    /// Recorded answers in place of the network; searches are counted so a test can tell none went out.
    struct Fixtures {
        cfg: Config,
        data: [Arc<GameData>; 2],
        tables: Mutex<[Option<Arc<ModTable>>; 2]>,
        searches: Mutex<Vec<Value>>,
        /// How many listings each search asked for.
        counts: Mutex<Vec<usize>>,
        /// The rate limit refuses searches: here (`true`) or on the site.
        limited: Option<bool>,
        no_league: bool,
        /// The leagues prices were asked for.
        priced: Mutex<Vec<String>>,
        library: Library,
        pob: bool,
    }

    impl Fixtures {
        fn new() -> Fixtures {
            let data = |game: Game, prefix: &str| {
                let f = |what: &str| read(&format!("api/{prefix}_data_{what}.json"));
                Arc::new(GameData::from_json(game, &f("stats"), &f("items"), &f("static")).unwrap())
            };
            let mut cfg = Config::default();
            cfg.leagues.poe1 = "Standard".into();
            cfg.leagues.poe2 = "Standard".into();
            Fixtures { cfg, data: [data(Game::Poe1, "trade"), data(Game::Poe2, "trade2")], tables: Mutex::new([None, None]), searches: Mutex::new(Vec::new()), counts: Mutex::new(Vec::new()), limited: None, no_league: false, priced: Mutex::new(Vec::new()), library: Library::default(), pob: false }
        }
    }

    impl Sources for Fixtures {
        fn settings(&self) -> &Config {
            &self.cfg
        }
        fn last_game(&self) -> Option<Game> {
            None
        }
        fn trade_data(&self, game: Game) -> Result<Arc<GameData>, String> {
            Ok(self.data[game as usize].clone())
        }
        fn filters(&self, _: Game) -> Option<Arc<FilterSchema>> {
            None
        }
        fn mod_table(&self, game: Game) -> Result<Arc<ModTable>, String> {
            let mut t = self.tables.lock().unwrap();
            if let Some(t) = &t[game as usize] {
                return Ok(t.clone());
            }
            let f = |what: &str| read(&format!("reference/{}_{what}.json", game.short()));
            let table = match game {
                Game::Poe1 => {
                    let recipes = [f("crafting_bench_options"), f("essences"), f("fossils")];
                    ModTable::from_repoe_with(game, &f("base_items"), Some([&recipes[0], &recipes[1], &recipes[2]]), &f("mods"), &[&f("stat_translations")]).unwrap()
                }
                Game::Poe2 => ModTable::from_repoe(game, &f("base_items"), &f("mods"), &[&f("stat_translations")]).unwrap(),
            };
            let table = Arc::new(table);
            t[game as usize] = Some(table.clone());
            Ok(table)
        }
        fn league(&self, _: Game) -> Result<String, String> {
            if self.no_league {
                return Err("offline".into());
            }
            Ok("Standard".into())
        }
        fn prices(&self, game: Game, league: &str) -> Result<Arc<PriceIndex>, String> {
            self.priced.lock().unwrap().push(league.to_owned());
            let mut index = PriceIndex::new(game, league);
            if game == Game::Poe1 {
                index.add_exchange_overview("Currency", &read("net/ninja_poe1_exchange_currency.json")).unwrap();
                index.add_item_overview("UniqueArmour", &read("net/ninja_poe1_item_uniquearmour.json")).unwrap();
            }
            Ok(Arc::new(index))
        }
        fn search(&self, _: Game, _: &str, body: &Body, count: usize) -> Result<Found, NetError> {
            self.counts.lock().unwrap().push(count);
            if let Some(local) = self.limited {
                return Err(NetError::RateLimited { retry_after: Duration::from_secs(42), policy: None, local });
            }
            let Body::Search(b) = body else { panic!("an item search") };
            self.searches.lock().unwrap().push(b.clone());
            let listings = sextant_net::trade::parse_fetch(&read("net/poe1_fetch.json")).unwrap();
            let search = sextant_net::SearchResult { id: "Abc123".into(), total: 37, result: listings.iter().map(|l| l.id.clone()).collect(), ..Default::default() };
            Ok(Found { fetched: listings.len(), search, listings, fetch_error: None, exchange: Vec::new(), bulk: false, wanted: None })
        }
        fn fetch_build(&self, input: &str) -> Result<Build, String> {
            assert!(!input.starts_with("https://"), "no build is downloaded in the tests");
            sextant_core::build::parse_build(input).map_err(|e| e.to_string())
        }
        fn tree(&self, game: Game, _: &str) -> Result<(Arc<PassiveTree>, String), String> {
            let file = if game == Game::Poe1 { "poe1_3.30.0_trimmed.json" } else { "poe2_1.0.0_trimmed.json" };
            Ok((Arc::new(PassiveTree::from_json(game, &read(&format!("tree/{file}"))).unwrap()), if game == Game::Poe1 { "3.30.0".into() } else { "1.0.0".into() }))
        }
        fn library(&self) -> Library {
            self.library.clone()
        }
        fn map_profile(&self, _: u64) -> Option<MapProfile> {
            None
        }
        fn pob(&self, _: Game, build: String, item: Option<(String, Option<String>)>) -> Result<(sextant_pob::Baseline, Option<sextant_pob::Comparison>), String> {
            use sextant_pob::{Baseline, Comparison, SlotComparison, Stats};
            if !self.pob {
                return Err("No Path of Building was found.".into());
            }
            let before = Stats { life: Some(build.len() as f64), fire_res: Some(75.0), ..Stats::default() };
            let base = Baseline { pob_version: "9".into(), main_skill: Some("Spark".into()), stats: before.clone(), ..Baseline::default() };
            let compared = item.map(|(_, slot)| Comparison {
                item: "Ring".into(),
                slots: vec![SlotComparison { slot: slot.unwrap_or("Ring 1".into()), after: Stats { fire_res: Some(60.0), ..before.clone() }, ..SlotComparison::default() }],
                before,
            });
            Ok((base, compared))
        }
    }

    fn call(src: Fixtures, name: &str, args: Value) -> (ToolResult, Arc<Fixtures>) {
        let src = Arc::new(src);
        let tools = Tools::new(src.clone());
        (tools.call(name, args.as_object().unwrap()).expect("a known tool"), src)
    }

    #[test]
    fn every_tool_is_defined_once_with_an_object_schema() {
        let defs = definitions();
        let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["price_check", "inspect_item", "craft_odds", "map_warnings", "build_summary", "passive_plan", "reference_sheet", "campaign_step", "saved_builds", "compare_builds", "simulate_item"]);
        let tools = Tools::new(Arc::new(Fixtures::new()));
        for d in &defs {
            assert_eq!(d["inputSchema"]["type"], "object", "{d}");
            assert!(d["description"].as_str().unwrap().len() > 80);
            assert_eq!(d["annotations"]["readOnlyHint"], true);
            assert!(tools.call(d["name"].as_str().unwrap(), &Map::new()).is_some());
        }
        assert!(tools.call("rm_rf", &Map::new()).is_none());
        // Signed-in features are not offered, and the price check says so.
        assert!(defs[0]["description"].as_str().unwrap().contains("never signs in"));
    }

    #[test]
    fn a_price_check_searches_as_the_panel_does_and_adds_poe_ninja() {
        let text = read("items/poe1/bodyarmour_carcass_jack.txt");
        let (out, src) = call(Fixtures::new(), "price_check", json!({ "item_text": text, "game": "poe1", "listings": 3 }));
        let out = out.unwrap();
        assert_eq!(out["league"], "Standard");
        assert_eq!(out["item"]["name"], "Carcass Jack");
        let sources: Vec<&str> = out["estimates"].as_array().unwrap().iter().map(|e| e["source"].as_str().unwrap()).collect();
        assert!(sources.contains(&"Trade"), "{out:#}");
        // poe.ninja prices it, or the result says why not.
        assert!(sources.contains(&"poe.ninja") || out["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("poe.ninja")), "{out:#}");
        let trade = out["estimates"].as_array().unwrap().iter().find(|e| e["source"] == "Trade").unwrap();
        assert!(trade["value"].as_str().unwrap().starts_with("≈ ") && trade["price_note"].as_str().unwrap().starts_with("~b/o "), "{trade}");
        assert_eq!(out["listings"].as_array().unwrap().len(), 3);
        assert!(out["listings"][0]["price"].as_str().is_some_and(|p| !p.is_empty()));
        assert_eq!(out["search"]["total"], 37);
        assert!(out["search"]["url"].as_str().unwrap().ends_with("/Standard/Abc123"));
        // The search sent is the one the panel would start with, for the item's own name.
        let sent = src.searches.lock().unwrap()[0].clone();
        assert_eq!(sent["query"]["name"], "Carcass Jack");
    }

    #[test]
    fn a_price_check_never_waits_on_the_rate_limit_or_signs_in() {
        let text = read("items/poe1/bodyarmour_carcass_jack.txt");
        let mut f = Fixtures::new();
        f.limited = Some(true);
        let (out, _) = call(f, "price_check", json!({ "item_text": text, "game": "poe1" }));
        let e = out.unwrap_err();
        assert!(e.contains("may search again in 42s") && e.contains("Nothing was sent"), "{e}");
        // The site's own refusal comes after the search was sent.
        let mut f = Fixtures::new();
        f.limited = Some(false);
        let (out, _) = call(f, "price_check", json!({ "item_text": text, "game": "poe1" }));
        let e = out.unwrap_err();
        assert!(e.contains("may search again in 42s") && !e.contains("Nothing was sent"), "{e}");
        let (out, src) = call(Fixtures::new(), "price_check", json!({ "item_text": text, "game": "poe1", "league": "My League (PL12345)" }));
        assert!(out.unwrap_err().contains("never signs in"));
        assert!(src.searches.lock().unwrap().is_empty());
    }

    #[test]
    fn as_many_listings_are_loaded_as_were_asked_for() {
        let text = read("items/poe1/bodyarmour_carcass_jack.txt");
        for (listings, loaded) in [(5, 10), (40, 40)] {
            let (_, src) = call(Fixtures::new(), "price_check", json!({ "item_text": text, "game": "poe1", "listings": listings }));
            assert_eq!(*src.counts.lock().unwrap(), [loaded]);
        }
    }

    #[test]
    fn craft_odds_ask_for_prices_only_when_they_are_on_and_the_league_is_known() {
        let args = json!({ "item_text": RING, "game": "poe2", "currency": "chaos" });
        let (out, src) = call(Fixtures::new(), "craft_odds", args.clone());
        assert!(out.is_ok());
        assert_eq!(*src.priced.lock().unwrap(), ["Standard"]);
        let mut off = Fixtures::new();
        off.cfg.price_check.ninja = false;
        let mut lost = Fixtures::new();
        lost.no_league = true;
        for f in [off, lost] {
            let (out, src) = call(f, "craft_odds", args.clone());
            assert!(out.is_ok());
            assert!(src.priced.lock().unwrap().is_empty());
        }
    }

    /// The trade site's data documents, as many as are up.
    #[derive(Default)]
    struct Site {
        bodies: Mutex<HashMap<&'static str, String>>,
        asked: Mutex<Vec<String>>,
    }

    impl sextant_net::http::Transport for Site {
        fn execute(&self, req: &sextant_net::http::HttpRequest) -> Result<sextant_net::http::HttpResponse, NetError> {
            let what = req.url.rsplit('/').next().unwrap_or_default();
            self.asked.lock().unwrap().push(what.to_owned());
            let body = self.bodies.lock().unwrap().get(what).cloned().ok_or_else(|| NetError::Offline("down".into()))?;
            Ok(sextant_net::http::HttpResponse { status: 200, headers: Vec::new(), body })
        }
    }

    /// The live sources on that site, with an empty cache folder of their own.
    fn live(name: &str, cfg: Config) -> (Live, Arc<Site>, std::path::PathBuf) {
        use sextant_net::ratelimit::{LimiterConfig, RateLimiter};
        let dir = std::env::temp_dir().join(format!("sextant-mcp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let site = Arc::new(Site::default());
        let live = Live {
            clients: Game::ALL.map(|game| Arc::new(TradeClient::with_parts(game, ClientConfig::default(), site.clone(), Arc::new(RateLimiter::new(LimiterConfig::default()))))),
            ninja: None,
            cache: DataCache::new(&dir),
            price_cache: DataCache::for_prices(&dir),
            net: ClientConfig::default(),
            cfg,
            loaded: Mutex::new(Loaded::default()),
            pob: PobDesk::default(),
        };
        (live, site, dir)
    }

    #[test]
    fn trade_tables_older_than_the_refresh_are_downloaded_again() {
        let (live, site, dir) = live("tables", Config::default());
        for what in ["stats", "items", "static"] {
            let body = read(&format!("api/trade_data_{what}.json"));
            let key = format!("poe1_{what}");
            live.cache.write(&key, &body).unwrap();
            let old = std::time::SystemTime::now() - DATA_REFRESH - Duration::from_secs(60);
            std::fs::File::options().write(true).open(live.cache.path(&key)).unwrap().set_modified(old).unwrap();
            site.bodies.lock().unwrap().insert(what, body);
        }
        live.trade_data(Game::Poe1).unwrap();
        assert_eq!(*site.asked.lock().unwrap(), ["stats", "items", "static"]);
        live.trade_data(Game::Poe1).unwrap();
        assert_eq!(site.asked.lock().unwrap().len(), 3, "fresh tables are kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_filter_list_that_failed_to_load_is_tried_again() {
        let (live, site, dir) = live("filters", Config::default());
        assert!(live.filters(Game::Poe1).is_none());
        site.bodies.lock().unwrap().insert("filters", r#"{"result":[{"id":"type_filters","title":"Type Filters","filters":[{"id":"ilvl","text":"Item Level","minMax":true}]}]}"#.into());
        assert!(live.filters(Game::Poe1).is_some());
        let asked = site.asked.lock().unwrap().len();
        assert!(live.filters(Game::Poe1).is_some());
        assert_eq!(site.asked.lock().unwrap().len(), asked, "a loaded list is kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_league_that_was_looked_up_is_followed() {
        let mut cfg = Config::default();
        cfg.leagues.set(0, "Old League".into(), true);
        cfg.leagues.set(1, "Hardcore".into(), false);
        let (live, site, _) = live("league", cfg);
        assert_eq!(live.league(Game::Poe2).unwrap(), "Hardcore", "a chosen league stays");
        assert!(site.asked.lock().unwrap().is_empty());
        assert_eq!(live.league(Game::Poe1).unwrap(), "Old League", "nothing newer was found");
        // Twenty minutes later the site answers.
        let expire = |live: &Live| {
            let mut loaded = live.loaded();
            let at = &mut loaded.leagues[0].as_mut().unwrap().1;
            *at = at.checked_sub(super::super::LEAGUE_RECHECK).expect("a clock that has run for a while");
        };
        site.bodies.lock().unwrap().insert("leagues", read("api/trade_data_leagues.json"));
        assert_eq!(live.league(Game::Poe1).unwrap(), "Old League", "not asked again at once");
        expire(&live);
        assert_eq!(live.league(Game::Poe1).unwrap(), "Covens");
        site.bodies.lock().unwrap().clear();
        expire(&live);
        assert_eq!(live.league(Game::Poe1).unwrap(), "Covens", "a failed look keeps the last one");
    }

    #[test]
    fn bad_arguments_are_explained() {
        let (out, _) = call(Fixtures::new(), "price_check", json!({ "game": "poe3", "item_text": "x" }));
        assert_eq!(out.unwrap_err(), "“game” is poe1 or poe2, not “poe3”.");
        let (out, _) = call(Fixtures::new(), "inspect_item", json!({}));
        assert_eq!(out.unwrap_err(), "“item_text” is required.");
        let (out, _) = call(Fixtures::new(), "inspect_item", json!({ "item_text": "hello", "game": "poe1" }));
        assert!(out.unwrap_err().starts_with("That does not look like a Path of Exile item"));
        let (out, _) = call(Fixtures::new(), "price_check", json!({ "item_text": "x", "listings": 500 }));
        assert!(out.unwrap_err().contains("from 0 to 40"));
    }

    const RING: &str = "Item Class: Rings\nRarity: Rare\nDoom Loop\nSapphire Ring\n--------\nItem Level: 80\n--------\n{ Prefix Modifier \"Hale\" (Tier: 10) — Life }\n+12(10-19) to maximum Life\n";

    #[test]
    fn inspect_shows_tiers_and_what_the_base_rolls() {
        let (out, _) = call(Fixtures::new(), "inspect_item", json!({ "item_text": RING, "game": "poe2" }));
        let out = out.unwrap();
        assert_eq!(out["modifiers"][0]["tier"], "T10");
        assert_eq!(out["modifiers"][0]["range"], "10–19");
        let prefixes = out["can_roll"]["prefixes"].as_array().unwrap();
        assert!(prefixes.iter().any(|f| f["on_item"] == true), "{out:#}");
        assert!(prefixes.iter().all(|f| f.get("best_tier").is_some() && f["tiers"].is_u64()));
        let (all, _) = call(Fixtures::new(), "inspect_item", json!({ "item_text": RING, "game": "poe2", "tiers": true }));
        assert!(all.unwrap()["can_roll"]["prefixes"][0]["tiers"].is_array());
    }

    #[test]
    fn craft_odds_pick_a_currency_and_its_omens_by_name() {
        let (out, _) = call(Fixtures::new(), "craft_odds", json!({ "item_text": RING, "game": "poe2" }));
        let listed = out.unwrap();
        assert!(listed["currencies"].as_array().unwrap().iter().any(|c| c["currency"] == "Exalt"));
        let (out, _) = call(Fixtures::new(), "craft_odds", json!({ "item_text": RING, "game": "poe2", "currency": "Greater Exalted Orb", "with": ["Prefix only"] }));
        let out = out.unwrap();
        assert_eq!(out["currency"], "Greater Exalted Orb", "{out:#}");
        assert!(out["omens"].as_array().unwrap().iter().any(|o| o["used"] == true && o["does"] == "Prefix only"), "{out:#}");
        assert!(out["can_add"].as_array().unwrap().iter().all(|s| s["title"].as_str().unwrap().starts_with("Prefixes")), "{out:#}");
        let (out, _) = call(Fixtures::new(), "craft_odds", json!({ "item_text": RING, "game": "poe2", "currency": "chaos" }));
        assert_eq!(out.unwrap()["currency"], "Chaos Orb");
        let (out, _) = call(Fixtures::new(), "craft_odds", json!({ "item_text": RING, "game": "poe2", "currency": "Mirror of Kalandra" }));
        assert!(out.unwrap_err().contains("none of the currencies"));
    }

    #[test]
    fn craft_odds_of_path_of_exile_1_use_its_own_crafts() {
        let text = "Item Class: Rings\nRarity: Rare\nDoom Loop\nPaua Ring\n--------\nItem Level: 80\n--------\n+20 to maximum Mana (implicit)\n--------\n+12 to maximum Life\n";
        let (out, _) = call(Fixtures::new(), "craft_odds", json!({ "item_text": text, "game": "poe1", "currency": "Exalted Orb" }));
        let out = out.unwrap();
        assert_eq!(out["currency"], "Exalted Orb");
        assert!(out["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("spawn weights")), "{out:#}");
    }

    #[test]
    fn map_warnings_rate_a_waystone() {
        let text = read("items/poe2/waystone_barren_frontier.txt");
        let (out, _) = call(Fixtures::new(), "map_warnings", json!({ "item_text": text, "game": "poe2" }));
        let out = out.unwrap();
        assert!(out["check"]["headline"].as_str().is_some_and(|h| !h.is_empty()), "{out:#}");
        assert_eq!(out["check"]["rated_with"], "Rated with general settings");
        let (out, _) = call(Fixtures::new(), "map_warnings", json!({ "item_text": RING, "game": "poe2" }));
        assert!(out.unwrap_err().starts_with("This is not a map"));
    }

    #[test]
    fn builds_are_read_from_codes_and_documents() {
        let xml = read("builds/pob_poe1.xml");
        let (out, _) = call(Fixtures::new(), "build_summary", json!({ "build": xml }));
        let out = out.unwrap();
        assert_eq!(out["game"], "poe1");
        assert!(!out["skills"].as_array().unwrap().is_empty(), "{out:#}");
        let code = read("builds/pob_poe2.code.txt");
        let (out, _) = call(Fixtures::new(), "build_summary", json!({ "build": code.trim() }));
        assert_eq!(out.unwrap()["game"], "poe2");
        let (out, _) = call(Fixtures::new(), "build_summary", json!({ "game": "poe1" }));
        assert!(out.unwrap_err().contains("No Path of Exile build is active"));
    }

    #[test]
    fn a_passive_plan_lists_what_to_take() {
        let xml = read("builds/pob_poe1.xml");
        let (out, _) = call(Fixtures::new(), "passive_plan", json!({ "build": xml, "level": 30 }));
        let out = out.unwrap();
        assert!(!out["stages"].as_array().unwrap().is_empty());
        assert!(out.get("lists").is_some() && out.get("points").is_some(), "{out:#}");
        let (out, _) = call(Fixtures::new(), "passive_plan", json!({ "build": xml, "stage": "nope" }));
        assert!(out.unwrap_err().starts_with("The build has no stage"));
    }

    fn imported_character() -> Build {
        let items = json!({
            "character": { "name": "Zap", "league": "Standard", "class": "Marauder", "level": 71 },
            "items": [{ "inventoryId": "Helm", "x": 0, "y": 0, "frameType": 3, "name": "Abyssus", "typeLine": "Ezomyte Burgonet", "ilvl": 80, "explicitMods": ["+25 to all Attributes"] }]
        });
        sextant_core::build::parse_character(Game::Poe1, Some(&items.to_string()), Some(r#"{"hashes":[47175],"items":[]}"#), None).unwrap()
    }

    #[test]
    fn a_character_is_set_beside_a_better_build() {
        let guide = read("builds/pob_poe1.xml");
        let mut src = Fixtures::new();
        src.library.add(imported_character(), "character:Zap".into());
        // The guide is the active build: the character is still the one compared.
        src.library.add(sextant_core::build::parse_build(&guide).unwrap(), String::new());
        src.pob = true;
        let (out, src) = call(src, "compare_builds", json!({ "target": guide }));
        let out = out.unwrap();
        assert_eq!(out["yours"]["name"], "Zap");
        assert_eq!(out["numbers"]["calculated_by"], "Path of Building 9");
        assert!(!out["skills"]["only_target"].as_array().unwrap().is_empty(), "{out:#}");
        let gear = out["gear"].as_array().unwrap();
        assert!(gear.iter().any(|g| g["slot"] == "Helmet" && g["yours"]["name"] == "Abyssus"), "{out:#}");
        // The target's items go straight into the other tools.
        let data = src.trade_data(Game::Poe1).unwrap();
        let texts: Vec<&str> = gear.iter().filter_map(|g| g["target"]["item_text"].as_str()).collect();
        assert!(!texts.is_empty());
        for t in texts {
            parse_item(t, Game::Poe1, &data).unwrap_or_else(|e| panic!("{e}: {t}"));
        }
        assert!(out["passives"]["target_points"].as_u64().unwrap() > 0, "{out:#}");
        assert!(out["notes"].to_string().contains("official site"));

        let tools = Tools::new(src);
        let run = |name: &str, args: Value| tools.call(name, args.as_object().unwrap()).unwrap();
        // A build beside itself has nothing to add.
        let same = run("compare_builds", json!({ "target": guide, "build": guide })).unwrap();
        assert!(same["skills"]["only_target"].as_array().unwrap().is_empty() && same["gear"].as_array().unwrap().iter().all(|g| g["same"] == true), "{same:#}");
        assert!(run("compare_builds", json!({ "target": guide, "stage": "nope" })).unwrap_err().contains("no stage"));
        assert!(run("compare_builds", json!({ "target": read("builds/pob_poe2.xml"), "build": "Zap" })).unwrap_err().contains("Path of Exile 2"));
        let list = run("saved_builds", json!({})).unwrap();
        assert_eq!(list["builds"].as_array().unwrap().len(), 2);
        assert!(list["builds"][1]["own_character"] == true && list["builds"][1]["path_of_building_can_load_it"] == true, "{list:#}");
        let sim = run("simulate_item", json!({ "item_text": "Rarity: Rare", "game": "poe1", "slot": "Ring 2" })).unwrap();
        assert_eq!((sim["build"].as_str(), sim["slots"][0]["slot"].as_str()), (Some("Zap"), Some("Ring 2")));
        assert_eq!(sim["slots"][0]["changes"][0], json!({ "stat": "Fire resistance", "before": "75%", "after": "60%", "better": false }));
    }

    #[test]
    fn without_path_of_building_the_saved_numbers_are_compared() {
        let guide = read("builds/pob_poe1.xml");
        let (out, _) = call(Fixtures::new(), "compare_builds", json!({ "target": guide, "build": guide }));
        let numbers = &out.unwrap()["numbers"];
        assert!(numbers["calculated_by"].as_str().unwrap().starts_with("saved") && !numbers["rows"].as_array().unwrap().is_empty(), "{numbers:#}");
        // A guide without a Path of Building document cannot be simulated, and the reason is given.
        let (out, _) = call(Fixtures::new(), "simulate_item", json!({ "item_text": "x", "build": read("builds/titan_warrior.build") }));
        assert!(out.unwrap_err().contains("cannot load"));
    }

    #[test]
    fn sheets_are_listed_searched_and_opened() {
        let (out, _) = call(Fixtures::new(), "reference_sheet", json!({ "game": "poe1" }));
        let list = out.unwrap();
        let first = list["sheets"][0]["id"].as_str().unwrap().to_owned();
        let (out, _) = call(Fixtures::new(), "reference_sheet", json!({ "id": first }));
        let sheet = out.unwrap();
        assert!(!sheet["rows"].as_array().unwrap().is_empty() && !sheet["columns"].as_array().unwrap().is_empty(), "{sheet:#}");
        let (out, _) = call(Fixtures::new(), "reference_sheet", json!({ "query": "Kraityn" }));
        assert!(!out.unwrap()["hits"].as_array().unwrap().is_empty());
        let (out, _) = call(Fixtures::new(), "reference_sheet", json!({ "id": "no-such-sheet" }));
        assert!(out.is_err());
    }

    #[test]
    fn the_campaign_guide_says_what_to_do_in_a_zone() {
        let (out, _) = call(Fixtures::new(), "campaign_step", json!({ "zone": "The Coast", "game": "poe1" }));
        let out = out.unwrap();
        let visit = &out["visits"][0];
        assert_eq!(visit["act"], 1);
        assert!(!visit["tasks"].as_array().unwrap().is_empty() && visit["next_zone"].is_string(), "{out:#}");
        let (by_id, _) = call(Fixtures::new(), "campaign_step", json!({ "zone": visit["area_id"], "game": "poe1" }));
        assert_eq!(by_id.unwrap()["visits"][0]["zone"], visit["zone"]);
        let (out, _) = call(Fixtures::new(), "campaign_step", json!({ "zone": "Atlantis", "game": "poe2" }));
        assert!(out.is_err());
    }
}
