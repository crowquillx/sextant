//! poe.ninja economy prices for both games, merged into one [`PriceIndex`].
//!
//! URL shapes verified in December 2026 (the classic `/api/data/currencyoverview`
//! and `/api/data/itemoverview` endpoints now answer 404):
//!
//! * both games, exchange-traded goods (currency, fragments, essences, …):
//!   `https://poe.ninja/{poe1|poe2}/api/economy/exchange/current/overview?league={name}&type={Type}`
//! * PoE1 only, stash-listed items (uniques, gems, maps, …):
//!   `https://poe.ninja/poe1/api/economy/stash/current/item/overview?league={name}&type={Type}`
//! * league list: `https://poe.ninja/{poe1|poe2}/api/data/index-state`
//!
//! poe.ninja has no PoE2 stash-item (unique) prices on these endpoints, so a PoE2
//! index only contains exchange goods.

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport, url_encode};
use crate::trade::{ClientConfig, http_error};
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default maximum age of a cached price index.
pub const DEFAULT_PRICE_MAX_AGE: Duration = Duration::from_secs(30 * 60);

/// Exchange overview types fetched by default for PoE1.
pub const POE1_EXCHANGE_TYPES: &[&str] =
    &["Currency", "Fragment", "DivinationCard", "Essence", "Fossil", "Oil", "DeliriumOrb", "Omen", "Tattoo", "Scarab"];
/// Stash item overview types fetched by default for PoE1 (`BaseType` exists too but is ~9 MB).
pub const POE1_ITEM_TYPES: &[&str] = &[
    "UniqueWeapon",
    "UniqueArmour",
    "UniqueAccessory",
    "UniqueFlask",
    "UniqueJewel",
    "UniqueMap",
    "SkillGem",
    "Map",
    "ClusterJewel",
];
/// Exchange overview types fetched by default for PoE2.
pub const POE2_EXCHANGE_TYPES: &[&str] = &[
    "Currency",
    "Fragments",
    "Runes",
    "Essences",
    "UncutGems",
    "Ritual",
    "Breach",
    "Delirium",
    "Abyss",
    "Expedition",
    "SoulCores",
    "Idols",
    "LineageSupportGems",
];

/// Value of one unit in the game's reference currencies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PriceValue {
    /// In Chaos Orbs.
    pub chaos: Option<f64>,
    /// In Divine Orbs.
    pub divine: Option<f64>,
    /// In Exalted Orbs (the PoE2 base currency; rarely useful for PoE1).
    pub exalted: Option<f64>,
}

impl PriceValue {
    /// Value in the currency with the given trade id (`chaos`, `divine`, `exalted`).
    pub fn in_currency(&self, id: &str) -> Option<f64> {
        match id {
            "chaos" => self.chaos,
            "divine" => self.divine,
            "exalted" => self.exalted,
            _ => None,
        }
    }
}

/// How much to trust a price.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Confidence {
    /// Few data points; treat as a rough hint.
    Low,
    /// Some data.
    Medium,
    /// Plenty of data.
    High,
}

/// One priced thing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PriceEntry {
    /// Item name (`Tabula Rasa`, `Divine Orb`, `Empower Support`).
    pub name: String,
    /// Base type for uniques.
    pub base_type: Option<String>,
    /// poe.ninja overview type the entry came from (`UniqueArmour`, `Currency`).
    pub category: String,
    /// Variant label (`1/20c` for gems, unique variants, …).
    pub variant: Option<String>,
    /// Link count for 5/6-linked body armours and two-handers.
    pub links: Option<u8>,
    /// Gem level.
    pub gem_level: Option<u32>,
    /// Gem quality.
    pub gem_quality: Option<u32>,
    /// Corrupted variant.
    pub corrupted: bool,
    /// Trade-API exchange id for exchange goods (`chaos`, `divine`).
    pub trade_id: Option<String>,
    /// Price of one unit.
    pub value: PriceValue,
    /// Total price change over the last 7 days, in percent.
    pub change_7d: Option<f64>,
    /// Daily change series (percent relative to the first day; gaps are `None`).
    pub sparkline: Vec<Option<f64>>,
    /// Number of listings behind the price, when reported.
    pub listing_count: Option<u32>,
    /// Trust level derived from listing count / data density.
    pub confidence: Confidence,
    /// Icon URL or CDN path.
    pub icon: Option<String>,
}

/// Exchange rates between currencies, taken from the `Currency` overview.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    /// Trade id of the currency all rates are relative to.
    pub primary: String,
    /// Units of each currency that equal one unit of `primary`.
    pub per_primary: HashMap<String, f64>,
}

impl Rates {
    fn units(&self, id: &str) -> Option<f64> {
        if id == self.primary { Some(1.0) } else { self.per_primary.get(id).copied().filter(|v| *v > 0.0) }
    }

    /// Converts `amount` of currency `from` into currency `to` (trade ids).
    pub fn convert(&self, amount: f64, from: &str, to: &str) -> Option<f64> {
        if from == to {
            return Some(amount);
        }
        Some(amount / self.units(from)? * self.units(to)?)
    }

    /// Chaos Orbs per Divine Orb.
    pub fn chaos_per_divine(&self) -> Option<f64> {
        self.convert(1.0, "divine", "chaos")
    }

    /// Exalted Orbs per Divine Orb.
    pub fn exalted_per_divine(&self) -> Option<f64> {
        self.convert(1.0, "divine", "exalted")
    }

    /// Chaos → Divine.
    pub fn chaos_to_divine(&self, chaos: f64) -> Option<f64> {
        self.convert(chaos, "chaos", "divine")
    }

    /// Divine → Chaos.
    pub fn divine_to_chaos(&self, divine: f64) -> Option<f64> {
        self.convert(divine, "divine", "chaos")
    }

    /// Exalted → Divine.
    pub fn exalted_to_divine(&self, exalted: f64) -> Option<f64> {
        self.convert(exalted, "exalted", "divine")
    }

    /// Divine → Exalted.
    pub fn divine_to_exalted(&self, divine: f64) -> Option<f64> {
        self.convert(divine, "divine", "exalted")
    }
}

/// Extra facts about the item being looked up, used to choose between variants.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LookupHints {
    /// Largest link group of the item.
    pub links: Option<u8>,
    /// Variant label, when the caller knows it.
    pub variant: Option<String>,
    /// Gem level.
    pub gem_level: Option<u32>,
    /// Gem quality.
    pub gem_quality: Option<u32>,
    /// Whether the item is corrupted.
    pub corrupted: Option<bool>,
}

#[derive(Serialize, Deserialize)]
struct PriceIndexData {
    game: Game,
    league: String,
    fetched_at: u64,
    source: String,
    rates: Rates,
    entries: Vec<PriceEntry>,
    missing_types: Vec<String>,
}

/// All known prices of one league, searchable by name.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "PriceIndexData", into = "PriceIndexData")]
pub struct PriceIndex {
    /// Game the prices belong to.
    pub game: Game,
    /// League name.
    pub league: String,
    /// Unix time (seconds) the index was built.
    pub fetched_at: u64,
    /// Where the data came from (`poe.ninja`).
    pub source: String,
    /// Currency exchange rates.
    pub rates: Rates,
    /// Every entry.
    pub entries: Vec<PriceEntry>,
    /// Overview types that were requested but unavailable (404 or empty).
    pub missing_types: Vec<String>,
    by_name: HashMap<String, Vec<usize>>,
}

impl From<PriceIndexData> for PriceIndex {
    fn from(d: PriceIndexData) -> Self {
        let mut idx = PriceIndex {
            game: d.game,
            league: d.league,
            fetched_at: d.fetched_at,
            source: d.source,
            rates: d.rates,
            entries: d.entries,
            missing_types: d.missing_types,
            by_name: HashMap::new(),
        };
        idx.reindex();
        idx
    }
}

impl From<PriceIndex> for PriceIndexData {
    fn from(i: PriceIndex) -> Self {
        PriceIndexData {
            game: i.game,
            league: i.league,
            fetched_at: i.fetched_at,
            source: i.source,
            rates: i.rates,
            entries: i.entries,
            missing_types: i.missing_types,
        }
    }
}

impl PriceIndex {
    /// Empty index.
    pub fn new(game: Game, league: &str) -> Self {
        PriceIndexData {
            game,
            league: league.to_string(),
            fetched_at: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            source: "poe.ninja".into(),
            rates: Rates::default(),
            entries: Vec::new(),
            missing_types: Vec::new(),
        }
        .into()
    }

    fn reindex(&mut self) {
        self.by_name.clear();
        for (i, e) in self.entries.iter().enumerate() {
            self.by_name.entry(e.name.to_lowercase()).or_default().push(i);
        }
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds the lines of an exchange overview document. The `Currency` type also provides [`Rates`].
    pub fn add_exchange_overview(&mut self, category: &str, json: &str) -> Result<usize, NetError> {
        let doc: ExchangeOverview = serde_json::from_str(json)?;
        let meta: HashMap<&str, &ExchangeItem> = doc.items.iter().chain(doc.core.items.iter()).map(|i| (i.id.as_str(), i)).collect();
        let primary = doc.core.primary.as_str();
        if category == "Currency" && !doc.lines.is_empty() {
            let mut per_primary = doc.core.rates.clone();
            for l in &doc.lines {
                if l.id != primary && l.primary_value > 0.0 {
                    per_primary.entry(l.id.clone()).or_insert(1.0 / l.primary_value);
                }
            }
            self.rates = Rates { primary: primary.to_string(), per_primary };
        }
        let mut added = 0;
        for l in &doc.lines {
            let Some(item) = meta.get(l.id.as_str()) else { continue };
            let in_cur = |id: &str| {
                if id == primary { Some(l.primary_value) } else { doc.core.rates.get(id).map(|r| l.primary_value * r) }
            };
            let spark = l.sparkline.clone().unwrap_or_default();
            let points = spark.data.iter().filter(|p| p.is_some()).count();
            let confidence = match (l.volume_primary_value.unwrap_or(0.0) > 0.0, points) {
                (true, 6..) => Confidence::High,
                (true, 3..) => Confidence::Medium,
                _ => Confidence::Low,
            };
            self.entries.push(PriceEntry {
                name: item.name.clone(),
                base_type: None,
                category: category.to_string(),
                variant: None,
                links: None,
                gem_level: None,
                gem_quality: None,
                corrupted: false,
                trade_id: Some(l.id.clone()),
                value: PriceValue { chaos: in_cur("chaos"), divine: in_cur("divine"), exalted: in_cur("exalted") },
                change_7d: Some(spark.total_change),
                sparkline: spark.data,
                listing_count: None,
                confidence,
                icon: item.image.clone(),
            });
            added += 1;
        }
        // The primary currency itself has no line; add it so lookups for it work.
        if category == "Currency"
            && added > 0
            && !doc.lines.iter().any(|l| l.id == primary)
            && let Some(item) = meta.get(primary)
        {
            let in_cur = |id: &str| if id == primary { Some(1.0) } else { doc.core.rates.get(id).copied() };
            self.entries.push(PriceEntry {
                name: item.name.clone(),
                base_type: None,
                category: category.to_string(),
                variant: None,
                links: None,
                gem_level: None,
                gem_quality: None,
                corrupted: false,
                trade_id: Some(primary.to_string()),
                value: PriceValue { chaos: in_cur("chaos"), divine: in_cur("divine"), exalted: in_cur("exalted") },
                change_7d: None,
                sparkline: Vec::new(),
                listing_count: None,
                confidence: Confidence::High,
                icon: item.image.clone(),
            });
            added += 1;
        }
        self.reindex();
        Ok(added)
    }

    /// Adds the lines of a PoE1 stash item overview document.
    pub fn add_item_overview(&mut self, category: &str, json: &str) -> Result<usize, NetError> {
        let doc: ItemOverview = serde_json::from_str(json)?;
        let added = doc.lines.len();
        for l in doc.lines {
            let divine = l.divine_value.filter(|d| *d > 0.0).or_else(|| self.rates.chaos_to_divine(l.chaos_value));
            let spark = l.spark_line.unwrap_or_default();
            let count = l.count.unwrap_or(0);
            self.entries.push(PriceEntry {
                name: l.name,
                base_type: l.base_type.filter(|b| !b.is_empty()),
                category: category.to_string(),
                variant: l.variant,
                links: l.links.filter(|n| *n >= 5),
                gem_level: l.gem_level,
                gem_quality: l.gem_quality,
                corrupted: l.corrupted.unwrap_or(false),
                trade_id: None,
                value: PriceValue { chaos: Some(l.chaos_value), divine, exalted: l.exalted_value },
                change_7d: Some(spark.total_change),
                sparkline: spark.data,
                listing_count: l.listing_count,
                confidence: match count {
                    10.. => Confidence::High,
                    5.. => Confidence::Medium,
                    _ => Confidence::Low,
                },
                icon: l.icon,
            });
        }
        self.reindex();
        Ok(added)
    }

    /// Every entry with this exact name (case-insensitive).
    pub fn lookup_all(&self, name: &str) -> Vec<&PriceEntry> {
        self.by_name.get(&name.to_lowercase()).map(|v| v.iter().map(|i| &self.entries[*i]).collect()).unwrap_or_default()
    }

    /// Best price entry for an item.
    ///
    /// `name` is the unique/gem/currency name; `base_type` narrows uniques that share a
    /// name and serves as the fallback key (for items priced by base type such as maps
    /// and currency, where `name` may be empty). `hints` picks between variants; when a
    /// gem has no exact level/quality match the closest one is returned.
    pub fn lookup(&self, name: &str, base_type: Option<&str>, hints: &LookupHints) -> Option<&PriceEntry> {
        let mut candidates = if name.is_empty() { Vec::new() } else { self.lookup_all(name) };
        if candidates.is_empty()
            && let Some(b) = base_type
        {
            candidates = self.lookup_all(b);
        }
        let wanted_links = hints.links.filter(|n| *n >= 5);
        candidates
            .into_iter()
            .map(|e| {
                let mut score = 0i64;
                if let (Some(b), Some(eb)) = (base_type, &e.base_type) {
                    score += if eb.eq_ignore_ascii_case(b) { 40 } else { -40 };
                }
                score += if e.links == wanted_links { 30 } else { -30 };
                match (&hints.variant, &e.variant) {
                    (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => score += 50,
                    (Some(_), _) => score -= 10,
                    // Without a variant hint prefer the plain version of a unique.
                    (None, Some(_)) if e.gem_level.is_none() => score -= 5,
                    _ => {}
                }
                if let Some(c) = hints.corrupted {
                    score += if e.corrupted == c { 10 } else { -10 };
                }
                if let Some(lvl) = hints.gem_level {
                    score -= 6 * (i64::from(e.gem_level.unwrap_or(1)) - i64::from(lvl)).abs();
                }
                if let Some(q) = hints.gem_quality {
                    score -= (i64::from(e.gem_quality.unwrap_or(0)) - i64::from(q)).abs();
                }
                (score, e.listing_count.unwrap_or(0), e)
            })
            .max_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)))
            .map(|(_, _, e)| e)
    }

    /// Serializes the index (for the disk cache).
    pub fn to_json(&self) -> Result<String, NetError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Restores an index written by [`PriceIndex::to_json`].
    pub fn from_json(json: &str) -> Result<Self, NetError> {
        Ok(serde_json::from_str(json)?)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Sparkline {
    #[serde(default, rename = "totalChange")]
    total_change: f64,
    #[serde(default)]
    data: Vec<Option<f64>>,
}

#[derive(Deserialize)]
struct ExchangeItem {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image: Option<String>,
}

#[derive(Default, Deserialize)]
struct ExchangeCore {
    #[serde(default)]
    items: Vec<ExchangeItem>,
    #[serde(default)]
    rates: HashMap<String, f64>,
    #[serde(default)]
    primary: String,
}

#[derive(Deserialize)]
struct ExchangeLine {
    id: String,
    #[serde(default, rename = "primaryValue")]
    primary_value: f64,
    #[serde(default, rename = "volumePrimaryValue")]
    volume_primary_value: Option<f64>,
    #[serde(default)]
    sparkline: Option<Sparkline>,
}

#[derive(Deserialize)]
struct ExchangeOverview {
    #[serde(default)]
    core: ExchangeCore,
    #[serde(default)]
    lines: Vec<ExchangeLine>,
    #[serde(default)]
    items: Vec<ExchangeItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemLine {
    name: String,
    #[serde(default)]
    base_type: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    variant: Option<String>,
    #[serde(default)]
    links: Option<u8>,
    #[serde(default)]
    gem_level: Option<u32>,
    #[serde(default)]
    gem_quality: Option<u32>,
    #[serde(default)]
    corrupted: Option<bool>,
    #[serde(default)]
    chaos_value: f64,
    #[serde(default)]
    divine_value: Option<f64>,
    #[serde(default)]
    exalted_value: Option<f64>,
    #[serde(default)]
    count: Option<u32>,
    #[serde(default)]
    listing_count: Option<u32>,
    #[serde(default)]
    spark_line: Option<Sparkline>,
}

#[derive(Deserialize)]
struct ItemOverview {
    #[serde(default)]
    lines: Vec<ItemLine>,
}

/// An economy league known to poe.ninja.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NinjaLeague {
    /// League name as used in the `league=` parameter and by the trade API.
    pub name: String,
    /// URL slug on the website.
    #[serde(default)]
    pub url: String,
    /// Display name.
    #[serde(default, rename = "displayName")]
    pub display_name: String,
}

/// Which overview types to download when building an index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NinjaTypes {
    /// Exchange overview types.
    pub exchange: Vec<String>,
    /// PoE1 stash item overview types.
    pub items: Vec<String>,
}

impl NinjaTypes {
    /// The default set for a game (one request per type: 19 for PoE1, 13 for PoE2).
    pub fn defaults(game: Game) -> Self {
        let own = |s: &[&str]| s.iter().map(|t| t.to_string()).collect();
        match game {
            Game::Poe1 => Self { exchange: own(POE1_EXCHANGE_TYPES), items: own(POE1_ITEM_TYPES) },
            Game::Poe2 => Self { exchange: own(POE2_EXCHANGE_TYPES), items: Vec::new() },
        }
    }

    /// Only currency rates (one request).
    pub fn currency_only() -> Self {
        Self { exchange: vec!["Currency".into()], items: Vec::new() }
    }
}

/// Blocking poe.ninja client.
#[derive(Clone)]
pub struct NinjaClient {
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
    /// Pause between consecutive requests while building an index.
    pub request_gap: Duration,
}

fn game_segment(game: Game) -> &'static str {
    match game {
        Game::Poe1 => "poe1",
        Game::Poe2 => "poe2",
    }
}

impl NinjaClient {
    /// Client on the real network (uses `cfg.user_agent`, `cfg.proxy`, `cfg.timeout`).
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(transport, &cfg.user_agent))
    }

    /// Client on a custom transport.
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self {
            transport,
            user_agent: user_agent.to_string(),
            base_url: "https://poe.ninja".into(),
            request_gap: Duration::from_millis(250),
        }
    }

    /// URL of an exchange overview.
    pub fn exchange_overview_url(&self, game: Game, league: &str, kind: &str) -> String {
        format!(
            "{}/{}/api/economy/exchange/current/overview?league={}&type={}",
            self.base_url,
            game_segment(game),
            url_encode(league),
            url_encode(kind)
        )
    }

    /// URL of a PoE1 stash item overview.
    pub fn item_overview_url(&self, league: &str, kind: &str) -> String {
        format!(
            "{}/poe1/api/economy/stash/current/item/overview?league={}&type={}",
            self.base_url,
            url_encode(league),
            url_encode(kind)
        )
    }

    fn get(&self, url: String) -> Result<String, NetError> {
        let resp = self.transport.execute(&HttpRequest::get(url).header("User-Agent", self.user_agent.clone()))?;
        if resp.status == 429 {
            let secs = resp.header("retry-after").and_then(|s| s.trim().parse().ok()).unwrap_or(60);
            return Err(NetError::RateLimited { retry_after: Duration::from_secs(secs), policy: Some("poe.ninja".into()), local: false });
        }
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        Ok(resp.body)
    }

    /// Economy leagues poe.ninja currently tracks for a game.
    pub fn leagues(&self, game: Game) -> Result<Vec<NinjaLeague>, NetError> {
        #[derive(Deserialize)]
        struct State {
            #[serde(default, rename = "economyLeagues")]
            economy_leagues: Vec<NinjaLeague>,
        }
        let body = self.get(format!("{}/{}/api/data/index-state", self.base_url, game_segment(game)))?;
        Ok(serde_json::from_str::<State>(&body)?.economy_leagues)
    }

    /// Raw exchange overview JSON.
    pub fn exchange_overview(&self, game: Game, league: &str, kind: &str) -> Result<String, NetError> {
        self.get(self.exchange_overview_url(game, league, kind))
    }

    /// Raw PoE1 stash item overview JSON.
    pub fn item_overview(&self, league: &str, kind: &str) -> Result<String, NetError> {
        self.get(self.item_overview_url(league, kind))
    }

    /// Downloads every requested overview and merges them into a [`PriceIndex`].
    ///
    /// A type that answers 404 or is empty is recorded in `missing_types`; being
    /// offline or rate limited aborts with the error (nothing is retried).
    pub fn price_index(&self, game: Game, league: &str, types: &NinjaTypes) -> Result<PriceIndex, NetError> {
        let mut index = PriceIndex::new(game, league);
        let mut first = true;
        let pause = |first: &mut bool| {
            if !*first && !self.request_gap.is_zero() {
                std::thread::sleep(self.request_gap);
            }
            *first = false;
        };
        // Currency first: it provides the rates used by everything else.
        let mut exchange: Vec<&String> = types.exchange.iter().collect();
        exchange.sort_by_key(|t| t.as_str() != "Currency");
        for kind in exchange {
            pause(&mut first);
            match self.exchange_overview(game, league, kind) {
                Ok(body) => {
                    if index.add_exchange_overview(kind, &body)? == 0 {
                        index.missing_types.push(kind.clone());
                    }
                }
                Err(NetError::Http { status: 404, .. }) => index.missing_types.push(kind.clone()),
                Err(e) => return Err(e),
            }
        }
        if game == Game::Poe1 {
            for kind in &types.items {
                pause(&mut first);
                match self.item_overview(league, kind) {
                    Ok(body) => {
                        if index.add_item_overview(kind, &body)? == 0 {
                            index.missing_types.push(kind.clone());
                        }
                    }
                    Err(NetError::Http { status: 404, .. }) => index.missing_types.push(kind.clone()),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(index)
    }

    /// Like [`NinjaClient::price_index`] but cached on disk under `cache`'s maximum age
    /// (use [`DEFAULT_PRICE_MAX_AGE`]). Returns the index and whether it is stale
    /// (served from an expired copy because refreshing failed).
    pub fn price_index_cached(&self, cache: &DataCache, game: Game, league: &str, types: &NinjaTypes) -> Result<(PriceIndex, bool), NetError> {
        let key = format!("ninja_{}_{}", game.short(), league);
        let cached = cache.get_or_fetch(&key, || self.price_index(game, league, types)?.to_json())?;
        match PriceIndex::from_json(&cached.body) {
            Ok(idx) => Ok((idx, cached.stale)),
            Err(_) if cached.from_cache => {
                // Corrupt or outdated cache format: rebuild once.
                cache.invalidate(&key);
                let idx = self.price_index(game, league, types)?;
                let _ = cache.write(&key, &idx.to_json()?);
                Ok((idx, false))
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;

    const POE1_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_currency.json");
    const POE2_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe2_exchange_currency.json");
    const POE1_ARMOUR: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquearmour.json");
    const POE1_GEMS: &str = include_str!("../../../testdata/net/ninja_poe1_item_skillgem.json");
    const POE1_LEAGUES: &str = include_str!("../../../testdata/net/ninja_poe1_index_state.json");

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0)
    }

    fn poe1_index() -> PriceIndex {
        let mut idx = PriceIndex::new(Game::Poe1, "Standard");
        assert!(idx.add_exchange_overview("Currency", POE1_CURRENCY).unwrap() > 5);
        assert_eq!(idx.add_item_overview("UniqueArmour", POE1_ARMOUR).unwrap(), 6);
        assert_eq!(idx.add_item_overview("SkillGem", POE1_GEMS).unwrap(), 18);
        idx
    }

    #[test]
    fn poe1_rates_and_currency_values() {
        let idx = poe1_index();
        assert_eq!(idx.rates.primary, "chaos");
        let cpd = idx.rates.chaos_per_divine().unwrap();
        assert!(close(cpd, 1.0 / 0.001193), "{cpd}");
        assert!(close(idx.rates.chaos_to_divine(cpd).unwrap(), 1.0));
        assert!(close(idx.rates.divine_to_chaos(2.0).unwrap(), 2.0 * cpd));
        assert_eq!(idx.rates.convert(5.0, "chaos", "chaos"), Some(5.0));
        assert_eq!(idx.rates.convert(5.0, "chaos", "no-such-currency"), None);

        let divine = idx.lookup("Divine Orb", None, &LookupHints::default()).unwrap();
        assert_eq!(divine.trade_id.as_deref(), Some("divine"));
        assert_eq!(divine.value.chaos, Some(838.2));
        assert!(close(divine.value.divine.unwrap(), 838.2 * 0.001193));
        assert_eq!(divine.change_7d, Some(4.58));
        assert_eq!(divine.sparkline.len(), 7);
        assert_eq!(divine.confidence, Confidence::High);
        // The primary currency gets a synthetic entry worth exactly 1 of itself.
        let chaos = idx.lookup("chaos orb", None, &LookupHints::default()).unwrap();
        assert_eq!(chaos.value.chaos, Some(1.0));
        assert_eq!(chaos.value.divine, Some(0.001193));
        // Lookup by base type when the item has no name of its own.
        assert_eq!(idx.lookup("", Some("Divine Orb"), &LookupHints::default()).unwrap().name, "Divine Orb");
        // Sparse sparkline => lower confidence.
        let cat = idx.lookup("Accelerating Catalyst", None, &LookupHints::default()).unwrap();
        assert!(cat.confidence < Confidence::High);
        assert!(cat.sparkline.iter().any(Option::is_none));
    }

    #[test]
    fn poe1_unique_variants_by_links() {
        let idx = poe1_index();
        let none = LookupHints::default();
        let plain = idx.lookup("Shavronne's Wrappings", Some("Occultist's Vestment"), &none).unwrap();
        assert_eq!(plain.links, None);
        assert_eq!(plain.value.chaos, Some(40.0));
        let six = idx.lookup("Shavronne's Wrappings", Some("Occultist's Vestment"), &LookupHints { links: Some(6), ..Default::default() }).unwrap();
        assert_eq!(six.links, Some(6));
        assert_eq!(six.value.chaos, Some(499.7));
        let five = idx.lookup("shavronne's wrappings", None, &LookupHints { links: Some(5), ..Default::default() }).unwrap();
        assert_eq!(five.links, Some(5));
        // Four links are priced like an unlinked item.
        let four = idx.lookup("Shavronne's Wrappings", None, &LookupHints { links: Some(4), ..Default::default() }).unwrap();
        assert_eq!(four.links, None);
        // Tabula only exists as a 6-link entry; still found without hints.
        let tabula = idx.lookup("Tabula Rasa", Some("Simple Robe"), &none).unwrap();
        assert_eq!(tabula.links, Some(6));
        assert_eq!(tabula.base_type.as_deref(), Some("Simple Robe"));
        assert!(tabula.value.divine.is_some());
        assert!(tabula.listing_count.is_some());
        assert!(idx.lookup("No Such Item", None, &none).is_none());
        assert_eq!(idx.lookup_all("Shavronne's Wrappings").len(), 3);
    }

    #[test]
    fn poe1_gem_variants_by_level_quality_corruption() {
        let idx = poe1_index();
        let h = |lvl, q, c| LookupHints { gem_level: Some(lvl), gem_quality: Some(q), corrupted: Some(c), ..Default::default() };
        let e = idx.lookup("Determination", None, &h(21, 20, true)).unwrap();
        assert_eq!((e.gem_level, e.gem_quality, e.corrupted), (Some(21), Some(20), true));
        let e = idx.lookup("Determination", None, &h(20, 20, false)).unwrap();
        assert_eq!((e.gem_level, e.gem_quality, e.corrupted), (Some(20), Some(20), false));
        // No exact match for 19/18 uncorrupted: the closest (20/20) wins.
        let e = idx.lookup("Determination", None, &h(19, 18, false)).unwrap();
        assert_eq!((e.gem_level, e.gem_quality, e.corrupted), (Some(20), Some(20), false));
        let e = idx.lookup("Empower Support", None, &h(4, 0, true)).unwrap();
        assert_eq!((e.gem_level, e.corrupted), (Some(4), true));
        let e = idx.lookup("Empower Support", None, &h(3, 0, false)).unwrap();
        assert_eq!((e.gem_level, e.corrupted), (Some(3), false));
    }

    #[test]
    fn poe2_values_in_exalted_chaos_and_divine() {
        let mut idx = PriceIndex::new(Game::Poe2, "Standard");
        assert_eq!(idx.add_exchange_overview("Currency", POE2_CURRENCY).unwrap(), 41);
        assert_eq!(idx.rates.primary, "divine");
        assert_eq!(idx.rates.exalted_per_divine(), Some(305.7));
        assert!(close(idx.rates.exalted_to_divine(305.7).unwrap(), 1.0));
        assert!(close(idx.rates.divine_to_exalted(2.0).unwrap(), 611.4));
        assert!(close(idx.rates.convert(2.36, "chaos", "exalted").unwrap(), 305.7));
        let annul = idx.lookup("Orb of Annulment", None, &LookupHints::default()).unwrap();
        assert_eq!(annul.value.divine, Some(0.3783));
        assert!(close(annul.value.exalted.unwrap(), 0.3783 * 305.7));
        assert!(close(annul.value.chaos.unwrap(), 0.3783 * 2.36));
        assert_eq!(annul.value.in_currency("exalted"), annul.value.exalted);
        assert_eq!(annul.change_7d, Some(21.57));
        let div = idx.lookup("Divine Orb", None, &LookupHints::default()).unwrap();
        assert_eq!(div.value.divine, Some(1.0));
        assert_eq!(div.value.exalted, Some(305.7));
        // Any currency in the overview converts through the primary.
        assert!(close(idx.rates.convert(1.0, "annul", "divine").unwrap(), 0.3783));
    }

    #[test]
    fn index_survives_json_roundtrip() {
        let idx = poe1_index();
        let back = PriceIndex::from_json(&idx.to_json().unwrap()).unwrap();
        assert_eq!(back.len(), idx.len());
        assert_eq!(back.rates, idx.rates);
        assert!(back.lookup("Tabula Rasa", None, &LookupHints::default()).is_some());
    }

    fn empty_overview() -> &'static str {
        r#"{"core":{"items":[],"rates":{},"primary":"chaos","secondary":"divine"},"lines":[],"items":[]}"#
    }

    #[test]
    fn builds_index_with_missing_types_and_caches_it() {
        let t = Arc::new(MockTransport::default());
        let mut c = NinjaClient::with_transport(t.clone(), "");
        c.request_gap = Duration::ZERO;
        let types = NinjaTypes {
            exchange: vec!["Scarab".into(), "Currency".into()],
            items: vec!["UniqueArmour".into(), "DivinationCard".into()],
        };
        t.push(200, &[], POE1_CURRENCY);
        t.push(200, &[], empty_overview());
        t.push(200, &[], POE1_ARMOUR);
        t.push(404, &[], r#"{"title":"Not Found","status":404}"#);
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path()).with_max_age(DEFAULT_PRICE_MAX_AGE);
        let (idx, stale) = c.price_index_cached(&cache, Game::Poe1, "Hardcore Covens", &types).unwrap();
        assert!(!stale);
        assert_eq!(idx.missing_types, vec!["Scarab".to_string(), "DivinationCard".to_string()]);
        assert!(idx.lookup("Tabula Rasa", None, &LookupHints::default()).is_some());
        let sent = t.sent();
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0].url, "https://poe.ninja/poe1/api/economy/exchange/current/overview?league=Hardcore%20Covens&type=Currency");
        assert_eq!(sent[2].url, "https://poe.ninja/poe1/api/economy/stash/current/item/overview?league=Hardcore%20Covens&type=UniqueArmour");
        // Second call is served from disk: no further requests.
        let (again, _) = c.price_index_cached(&cache, Game::Poe1, "Hardcore Covens", &types).unwrap();
        assert_eq!(again.len(), idx.len());
        assert_eq!(t.sent().len(), 4);
    }

    #[test]
    fn rate_limit_aborts_without_retry() {
        let t = Arc::new(MockTransport::default());
        let mut c = NinjaClient::with_transport(t.clone(), "");
        c.request_gap = Duration::ZERO;
        t.push(429, &[("Retry-After", "30")], "");
        let err = c.price_index(Game::Poe2, "Standard", &NinjaTypes::defaults(Game::Poe2)).unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_secs(30)));
        assert_eq!(t.sent().len(), 1);
        assert_eq!(t.sent()[0].url, "https://poe.ninja/poe2/api/economy/exchange/current/overview?league=Standard&type=Currency");
    }

    #[test]
    fn parses_league_list() {
        let t = Arc::new(MockTransport::default());
        t.push(200, &[], POE1_LEAGUES);
        let c = NinjaClient::with_transport(t.clone(), "");
        let leagues = c.leagues(Game::Poe1).unwrap();
        assert_eq!(leagues[0].name, "Covens");
        assert!(leagues.iter().any(|l| l.name == "Standard" && l.url == "standard"));
        assert_eq!(t.sent()[0].url, "https://poe.ninja/poe1/api/data/index-state");
    }
}
