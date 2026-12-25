//! poe.ninja economy prices for both games, merged into one [`PriceIndex`].
//!
//! They come through Sextant's own price service ([`PRICE_SERVICE`], `price-service/` in this
//! repository), because poe.ninja asks desktop apps not to call it from every player's computer
//! (<https://poe.ninja/docs/api>). The service keeps copies of poe.ninja's documents, equal to
//! what poe.ninja serves at the time of each request, and sends those of a league in one answer:
//! a line of JSON that names them ([`Manifest`]), then the documents themselves, each packed with
//! gzip and otherwise as poe.ninja sent it. Which kinds of prices there are is up to the service:
//! Sextant takes every document the answer holds.
//!
//! The documents are poe.ninja's overviews of the two endpoints documented for other programs:
//!
//! * `exchange` (both games): exchange-traded goods (currency, fragments, essences, …),
//! * `stash` (both games): stash-listed items (uniques; in PoE1 also gems, maps, …).
//!
//! Path of Exile 2 names its stash item types in the plural (`UniqueWeapons`). Its lines carry
//! one `primaryValue` in the document's `core.primary` currency instead of PoE1's
//! `chaosValue` / `divineValue`. A league poe.ninja has stopped indexing has documents without
//! lines for most types.
//!
//! Line fields were enumerated over full recordings of every type and are either
//! mapped to [`PriceEntry`] or deliberately left out: `id` (poe.ninja's internal
//! number), `flavourText`, `statIds` and `tradeFilter` (a ready-made trade query for
//! gems and corpses; the overlay builds its own) are not kept.

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpBytes, HttpRequest, Transport, UreqTransport, url_encode};
use crate::trade::ClientConfig;
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How far in the future a download time may lie (clocks disagree a little) before the
/// prices count as old.
const FUTURE_TOLERANCE_SECS: u64 = 300;

pub use crate::cache::DEFAULT_PRICE_MAX_AGE;

/// Where prices come from: the service in `price-service/`. [`PRICE_SERVICE_VAR`] names another.
pub const PRICE_SERVICE: &str = "https://prices.sextant.crowquill.dev";

/// Environment variable with the address of another price service, such as one under development.
pub const PRICE_SERVICE_VAR: &str = "SEXTANT_PRICE_SERVICE";

/// Largest answer accepted (PoE1 leagues take about 1.2 MB in December 2026).
const MAX_PACK: u64 = 32 * 1024 * 1024;

/// Largest size of one document once unpacked (gems: about 3 MB).
const MAX_DOCUMENT: u64 = 64 * 1024 * 1024;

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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Confidence {
    /// Few data points; treat as a rough hint.
    #[default]
    Low,
    /// Some data.
    Medium,
    /// Plenty of data.
    High,
}

/// One stat filter poe.ninja uses to tell a variant apart on the trade site (`tradeInfo`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TradeStat {
    /// Trade stat id (`explicit.stat_2524254339`, `enchant.stat_3948993189`).
    pub id: String,
    /// Minimum value of the filter.
    pub min: Option<f64>,
    /// Maximum value of the filter.
    pub max: Option<f64>,
    /// Option id for option stats (cluster jewel enchant, map influence).
    pub option: Option<String>,
}

/// One priced thing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    /// Total price change over the last 7 days, in percent, measured in
    /// [`PriceEntry::trend_currency`]: show [`PriceIndex::trend_in`] instead.
    pub change_7d: Option<f64>,
    /// Daily change series (percent relative to the day before the first sample, or to the
    /// first sample when the series starts later than that; gaps are `None`), in the same
    /// currency.
    pub sparkline: Vec<Option<f64>>,
    /// Trade id of the currency the change and its series are measured in: the one an exchange
    /// good is traded for most, the league's reference currency for a listed item.
    pub trend_currency: String,
    /// Number of listings behind the price, when reported.
    pub listing_count: Option<u32>,
    /// Trust level derived from listing count / data density.
    pub confidence: Confidence,
    /// Icon URL or CDN path.
    pub icon: Option<String>,
    /// poe.ninja's slug for the entry's page (`…/economy/{league}/{type}/{details_id}`).
    pub details_id: Option<String>,
    /// Frame type of the item the price is for (0 normal, 2 rare, 3 unique, 4 gem,
    /// 5 currency, 9 relic, 10 foil); poe.ninja calls it `itemClass`.
    pub item_class: Option<u32>,
    /// Map tier: poe.ninja's `mapTier` where it sends one, otherwise read from a name
    /// such as `Map (Tier 16)`.
    pub map_tier: Option<u32>,
    /// `levelRequired`: the item-level bracket for cluster jewels, flasks, wombgifts and
    /// crafting bases (the price applies to that item level and above); the character
    /// level requirement for gems and uniques.
    pub level_required: Option<u32>,
    /// Item type label (`Cluster Jewel`, `Belt`, `Life Flask`).
    pub item_type: Option<String>,
    /// Sub-group inside an exchange type (`Catalysts` inside `Currency`).
    pub group: Option<String>,
    /// Number of data points behind a stash price (capped by poe.ninja).
    pub count: Option<u32>,
    /// Traded volume of an exchange good, in the primary currency.
    pub volume: Option<f64>,
    /// Currency most of the exchange volume is traded against.
    pub max_volume_currency: Option<String>,
    /// Rate against [`PriceEntry::max_volume_currency`].
    pub max_volume_rate: Option<f64>,
    /// Stat filters that define the variant on the trade site.
    pub trade_stats: Vec<TradeStat>,
    /// Modifier templates of a variant entry (its explicit modifiers, roll ranges as
    /// `(min-max)`), used to recognise which variant an item is.
    pub mod_lines: Vec<String>,
    /// The same for the mutated modifiers of a Foulborn unique, which are what its variants
    /// are named after.
    pub mutated_lines: Vec<String>,
    /// The modifiers of this unique differ from copy to copy (a Watcher's Eye, The Dark
    /// Monarch), and this one line is the price of all of them together, which is that of the
    /// least wanted ones.
    pub mods_vary: bool,
    /// Extra facts as text pairs (`gemKind` = `transfigured`; for Forbidden jewels
    /// `baseClass`, `ascendancy`, `passiveName`).
    pub metadata: std::collections::BTreeMap<String, String>,
}

impl PriceEntry {
    /// Whether the price is for the relic / foil version of a unique.
    pub fn is_relic(&self) -> bool {
        matches!(self.item_class, Some(9 | 10))
    }
}

/// How a price moved over the days poe.ninja reports, in one currency; see
/// [`PriceIndex::trend_in`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trend {
    /// Change from the start to the last day, in percent.
    pub change: f64,
    /// The change of each day against the start, in percent, oldest first, without gaps.
    pub points: Vec<f64>,
}

/// A change series as factors: `-44` percent is 0.56 times the price at the start.
fn factors(series: &[Option<f64>]) -> Vec<Option<f64>> {
    series.iter().map(|p| p.map(|p| 1.0 + p / 100.0).filter(|f| *f > 0.0)).collect()
}

/// Two series of the same days combined, day by day from the latest one back.
fn combine(a: &[Option<f64>], b: &[Option<f64>], f: impl Fn(f64, f64) -> f64) -> Vec<Option<f64>> {
    let n = a.len().min(b.len());
    a[a.len() - n..].iter().zip(&b[b.len() - n..]).map(|(a, b)| Some(f((*a)?, (*b)?))).collect()
}

/// Outcome of converting a list of prices; see [`Rates::convert_all`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Conversion {
    /// Converted amounts, in input order, without the prices that could not be converted.
    pub values: Vec<f64>,
    /// Currencies that could not be converted and how many prices were left out for
    /// each, ordered by currency id. Empty when nothing was dropped.
    pub skipped: Vec<(String, usize)>,
}

impl Conversion {
    /// Number of prices left out.
    pub fn skipped_count(&self) -> usize {
        self.skipped.iter().map(|s| s.1).sum()
    }

    /// One-line note for the user (`3 listings in mirror, exalted left out: no exchange rate`), or `None`.
    pub fn note(&self) -> Option<String> {
        if self.skipped.is_empty() {
            return None;
        }
        let n = self.skipped_count();
        let names: Vec<&str> = self.skipped.iter().map(|s| s.0.as_str()).collect();
        Some(format!("{n} listing{} in {} left out: no exchange rate", if n == 1 { "" } else { "s" }, names.join(", ")))
    }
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

    /// Whether there are no rates at all (prices off, or not loaded yet).
    pub fn is_empty(&self) -> bool {
        self.primary.is_empty()
    }

    /// Whether a currency can be converted.
    pub fn knows(&self, id: &str) -> bool {
        self.units(id).is_some()
    }

    /// Converts many `(amount, currency)` prices into `to` and reports what had to
    /// be left out, so a median over the result can say what it ignores.
    pub fn convert_all<'a>(&self, prices: impl IntoIterator<Item = (f64, &'a str)>, to: &str) -> Conversion {
        let mut out = Conversion::default();
        let mut skipped: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for (amount, currency) in prices {
            match self.convert(amount, currency, to) {
                Some(v) => out.values.push(v),
                None => *skipped.entry(currency).or_default() += 1,
            }
        }
        out.skipped = skipped.into_iter().map(|(c, n)| (c.to_string(), n)).collect();
        out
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
    /// Map tier.
    pub map_tier: Option<u32>,
    /// Item level; picks the bracket of cluster jewels, flasks and crafting bases.
    pub item_level: Option<u32>,
    /// Whether the item is a relic / foil unique (frame type 9 or 10).
    pub relic: Option<bool>,
    /// Whether the item is a Foulborn unique whose name was given without the word:
    /// poe.ninja lists `Foulborn Headhunter` and `Headhunter` as two uniques.
    pub foulborn: bool,
    /// The item's modifier lines (any kind, markup stripped). Entries of uniques that
    /// exist in several variants are told apart by which of their modifier templates
    /// appear here.
    pub mod_lines: Vec<String>,
}

/// An item to price, described by what a stash tab, a trade listing or a clipboard
/// copy says about it. See [`PriceIndex::price_item`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PricedItem<'a> {
    /// Unique / rare name (empty for items without one).
    pub name: &'a str,
    /// Type line (`Vaal Regalia`, `Divine Orb`, `Blighted Map (Tier 16)`); for magic
    /// items it includes the affixes.
    pub type_line: &'a str,
    /// Bare base type when known (empty otherwise).
    pub base_type: &'a str,
    /// Frame type: 0 normal, 1 magic, 2 rare, 3 unique, 4 gem, 5 currency,
    /// 6 divination card, 9 relic, 10 foil.
    pub frame_type: u32,
    /// Whether the item is identified.
    pub identified: bool,
    /// Variant facts.
    pub hints: LookupHints,
}

/// A price found by [`PriceIndex::price_item`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PriceMatch<'a> {
    /// The chosen entry.
    pub entry: &'a PriceEntry,
    /// `true` when poe.ninja lists several variants of the item at different prices
    /// and nothing about the item singled one out; the entry is then a guess (the
    /// plain or most-listed variant) and should be shown as low confidence.
    pub ambiguous: bool,
}

/// Why [`PriceIndex::price_item`] found no price.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Unpriced {
    /// An unidentified unique: its name is unknown, so it cannot be looked up.
    UnidentifiedUnique,
    /// Rare gear; its worth depends on its modifiers, which poe.ninja does not price.
    RareGear,
    /// Magic gear, same reason.
    MagicGear,
    /// A magic or rare PoE2 tablet: poe.ninja lists them, but all rolls at one price.
    RolledTablet,
    /// Normal-rarity gear that poe.ninja has no base price for in this index.
    NormalGear,
    /// A unique poe.ninja has no entry for in this league (or its type is missing).
    UnknownUnique,
    /// A gem poe.ninja has no entry for.
    UnknownGem,
    /// A map with no entry at its tier.
    UnknownMap,
    /// A cluster jewel whose enchantment / passive count / item level has no entry.
    UnknownClusterJewel,
    /// Anything else poe.ninja does not list (or whose type failed to download).
    NotListed,
}

impl Unpriced {
    /// Short label for a summary line.
    pub fn label(&self) -> &'static str {
        match self {
            Unpriced::UnidentifiedUnique => "unidentified uniques",
            Unpriced::RareGear => "rare items (priced by their modifiers; not on poe.ninja)",
            Unpriced::MagicGear => "magic items (not on poe.ninja)",
            Unpriced::RolledTablet => "magic and rare tablets (poe.ninja has one price for all rolls)",
            Unpriced::NormalGear => "normal items without a base price",
            Unpriced::UnknownUnique => "uniques poe.ninja has no price for",
            Unpriced::UnknownGem => "gems poe.ninja has no price for",
            Unpriced::UnknownMap => "maps poe.ninja has no price for",
            Unpriced::UnknownClusterJewel => "cluster jewels poe.ninja has no price for",
            Unpriced::NotListed => "items poe.ninja does not list",
        }
    }
}

/// How well a price entry fits an item; see `PriceIndex::fit`.
#[derive(Clone, Copy, Debug)]
struct Fit {
    score: i64,
    /// Tie-break between item-level brackets.
    bracket: i64,
    /// Something on the item positively identified this entry's variant.
    evidence: bool,
    /// One of the entry's modifier templates is missing from the item.
    contradicted: bool,
}

/// Splits a modifier template into literal pieces around its `(a-b)` roll ranges.
fn template_pieces(template: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut cur = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let range_end = after.find(')').filter(|close| {
            let inner = &after[..*close];
            inner.contains('-') && !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | '+'))
        });
        match range_end {
            Some(close) => {
                cur.push_str(&rest[..open]);
                pieces.push(std::mem::take(&mut cur));
                rest = &after[close + 1..];
            }
            None => {
                cur.push_str(&rest[..open + 1]);
                rest = after;
            }
        }
    }
    cur.push_str(rest);
    pieces.push(cur);
    pieces
}

/// Whether an item's modifier line is an instance of a poe.ninja modifier template.
/// Only `(min-max)` ranges stand for a rolled number; every other character,
/// including literal numbers, must match (case-insensitively).
pub fn template_matches(template: &str, line: &str) -> bool {
    let template = template.trim().to_lowercase();
    let line = line.trim().to_lowercase();
    let pieces = template_pieces(&template);
    if pieces.len() == 1 {
        return template == line;
    }
    let mut rest = line.as_str();
    for (i, piece) in pieces.iter().enumerate() {
        if i == 0 {
            let Some(r) = rest.strip_prefix(piece.as_str()) else { return false };
            rest = r;
            continue;
        }
        // A rolled number sits between the previous piece and this one.
        let digits = rest.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(rest.len());
        if digits == 0 {
            return false;
        }
        rest = &rest[digits..];
        if i == pieces.len() - 1 {
            return rest == piece;
        }
        let Some(r) = rest.strip_prefix(piece.as_str()) else { return false };
        rest = r;
    }
    true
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
    #[serde(default)]
    type_errors: Vec<(String, String)>,
    #[serde(default)]
    tag: String,
}

/// All known prices of one league, searchable by name.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(from = "PriceIndexData", into = "PriceIndexData")]
pub struct PriceIndex {
    /// Game the prices belong to.
    pub game: Game,
    /// League name.
    pub league: String,
    /// Unix time (seconds) at which these were poe.ninja's prices for certain: that of the last
    /// answer, or earlier when the price service could not reach poe.ninja itself.
    pub fetched_at: u64,
    /// Where the data came from (`poe.ninja`).
    pub source: String,
    /// Currency exchange rates.
    pub rates: Rates,
    /// Every entry.
    pub entries: Vec<PriceEntry>,
    /// Overview types without any price (poe.ninja has none, or getting them failed;
    /// see [`PriceIndex::type_errors`]). Show these: prices of those kinds are absent.
    pub missing_types: Vec<String>,
    /// Types that could not be loaded or renewed, with the error text.
    pub type_errors: Vec<(String, String)>,
    /// What the price service calls this state of the prices, sent back to it when asking
    /// for newer ones.
    pub tag: String,
    /// `true` when this copy is older than the maximum age and is only used because refreshing
    /// failed, or has not finished yet ([`PriceIndex::is_refreshing`]). Set by
    /// [`NinjaClient::price_index_cached`]; not stored.
    pub stale: bool,
    /// Why the last refresh failed, when [`PriceIndex::stale`] is set; `None` then means that it
    /// is still running. Not stored.
    pub refresh_error: Option<String>,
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
            type_errors: d.type_errors,
            tag: d.tag,
            stale: false,
            refresh_error: None,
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
            type_errors: i.type_errors,
            tag: i.tag,
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl PriceIndex {
    /// Empty index.
    pub fn new(game: Game, league: &str) -> Self {
        PriceIndexData {
            game,
            league: league.to_string(),
            fetched_at: unix_now(),
            source: "poe.ninja".into(),
            rates: Rates::default(),
            entries: Vec::new(),
            missing_types: Vec::new(),
            type_errors: Vec::new(),
            tag: String::new(),
        }
        .into()
    }

    /// How old the prices are right now, measured from [`PriceIndex::fetched_at`]
    /// (not from the time they were loaded into memory).
    pub fn age(&self) -> Duration {
        self.age_at(unix_now())
    }

    /// Age at a given Unix time.
    ///
    /// Prices saved with a clock that was ahead (more than a few minutes in the future now)
    /// count as old: they would otherwise pass for fresh until the clock caught up.
    pub fn age_at(&self, now_unix: u64) -> Duration {
        if self.fetched_at > now_unix.saturating_add(FUTURE_TOLERANCE_SECS) {
            return Duration::MAX;
        }
        Duration::from_secs(now_unix.saturating_sub(self.fetched_at))
    }

    /// Whether the prices are older than `max_age` (use [`DEFAULT_PRICE_MAX_AGE`]).
    pub fn is_older_than(&self, max_age: Duration) -> bool {
        self.age() > max_age
    }

    /// Whether this is an old copy to go by until the refresh now running has ended.
    pub fn is_refreshing(&self) -> bool {
        self.stale && self.refresh_error.is_none()
    }

    /// Entries of one overview type, in poe.ninja's order.
    pub fn category<'a>(&'a self, category: &'a str) -> impl Iterator<Item = &'a PriceEntry> + 'a {
        self.entries.iter().filter(move |e| e.category == category)
    }

    /// Names of the overview types that have entries, in first-seen order.
    pub fn categories(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for e in &self.entries {
            if !out.contains(&e.category.as_str()) {
                out.push(&e.category);
            }
        }
        out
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

    /// Reads an answer of the price service: every document in it is merged into one index.
    ///
    /// * A type without a document, or with an empty one, is recorded in `missing_types`.
    /// * A type whose document cannot be read is recorded in `type_errors` as well, and the rest
    ///   is still loaded; one broken category must not cost the user every other price.
    ///   `Currency` is the exception because every conversion depends on it.
    /// * Nothing at all for the league is an error, not an empty index that would price
    ///   everything at nothing.
    pub fn from_pack(game: Game, league: &str, pack: &[u8]) -> Result<Self, NetError> {
        let end = pack.iter().position(|b| *b == b'\n').ok_or_else(|| NetError::Decode("the price service's answer has no list of contents".into()))?;
        let manifest: Manifest = serde_json::from_slice(&pack[..end])?;
        let mut rest = &pack[end + 1..];
        let mut index = PriceIndex::new(game, league);
        for l in manifest.lists {
            let (packed, after) = rest.split_at_checked(l.size).ok_or_else(|| NetError::Decode("the price service's answer is cut short".into()))?;
            rest = after;
            let added = match l.size {
                0 => Ok(0),
                _ => unpack(packed, l.encoding.as_deref()).and_then(|json| match l.endpoint.as_str() {
                    "exchange" => index.add_exchange_overview(&l.kind, &json),
                    _ => index.add_item_overview(&l.kind, &json),
                }),
            };
            match added {
                Ok(n) => {
                    if n == 0 {
                        index.missing_types.push(l.kind.clone());
                    }
                    if let Some(status) = l.failed {
                        index.type_errors.push((l.kind, format!("HTTP {status}")));
                    }
                }
                Err(e) if l.kind == "Currency" => return Err(e),
                Err(e) => {
                    index.missing_types.push(l.kind.clone());
                    index.type_errors.push((l.kind, e.to_string()));
                }
            }
        }
        if index.is_empty() {
            return Err(no_prices(game, league));
        }
        Ok(index)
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
            let item_class = if category == "DivinationCard" { 6 } else { 5 };
            let confidence = match (l.volume_primary_value.unwrap_or(0.0) > 0.0, points) {
                (true, 6..) => Confidence::High,
                (true, 3..) => Confidence::Medium,
                _ => Confidence::Low,
            };
            self.entries.push(PriceEntry {
                name: item.name.clone(),
                category: category.to_string(),
                trade_id: Some(l.id.clone()),
                value: PriceValue { chaos: in_cur("chaos"), divine: in_cur("divine"), exalted: in_cur("exalted") },
                change_7d: Some(spark.total_change),
                sparkline: spark.data,
                trend_currency: l.max_volume_currency.clone().unwrap_or_default(),
                confidence,
                icon: item.image.clone(),
                details_id: item.details_id.clone(),
                item_class: Some(item_class),
                group: item.category.clone().filter(|g| !g.is_empty()),
                volume: l.volume_primary_value,
                max_volume_currency: l.max_volume_currency.clone(),
                max_volume_rate: l.max_volume_rate,
                ..Default::default()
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
                category: category.to_string(),
                trade_id: Some(primary.to_string()),
                value: PriceValue { chaos: in_cur("chaos"), divine: in_cur("divine"), exalted: in_cur("exalted") },
                confidence: Confidence::High,
                icon: item.image.clone(),
                details_id: item.details_id.clone(),
                item_class: Some(5),
                group: item.category.clone().filter(|g| !g.is_empty()),
                ..Default::default()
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
            let value = match l.primary_value.filter(|v| *v > 0.0) {
                // Path of Exile 2: one value, in the document's own primary currency.
                Some(v) if !doc.core.primary.is_empty() => {
                    let in_cur = |id: &str| if id == doc.core.primary { Some(v) } else { doc.core.rates.get(id).map(|r| v * r) };
                    PriceValue { chaos: in_cur("chaos"), divine: in_cur("divine"), exalted: in_cur("exalted") }
                }
                _ => PriceValue { chaos: Some(l.chaos_value), divine: l.divine_value.filter(|d| *d > 0.0).or_else(|| self.rates.chaos_to_divine(l.chaos_value)), exalted: l.exalted_value },
            };
            let spark = l.spark_line.unwrap_or_default();
            // PoE2 lines carry no data-point count; the number of listings says the same.
            let count = l.count.or(l.listing_count.filter(|_| l.primary_value.is_some())).unwrap_or(0);
            let map_tier = l.map_tier.filter(|t| *t > 0).or_else(|| if category.contains("Map") { crate::trade::tier_in_name(&l.name).or_else(|| l.base_type.as_deref().and_then(crate::trade::tier_in_name)) } else { None });
            // The line about vendors marks an old version of a unique; it says nothing of its worth.
            let varying = l.explicit_modifiers.iter().filter(|m| m.optional && m.text != "Item sells for much more to vendors").count();
            let templates = |mods: &[ModifierText]| -> Vec<String> {
                // Not the optional ones: that an item lacks one of those says nothing.
                let mods = mods.iter().filter(|m| l.variant.is_some() && !m.optional);
                mods.flat_map(|m| m.text.split('\n')).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
            };
            let (mod_lines, mutated_lines) = (templates(&l.explicit_modifiers), templates(&l.mutated_modifiers));
            let metadata = l
                .metadata
                .into_iter()
                .filter_map(|(k, v)| match v {
                    serde_json::Value::String(s) => Some((k, s)),
                    serde_json::Value::Null => None,
                    other => Some((k, other.to_string())),
                })
                .collect();
            self.entries.push(PriceEntry {
                details_id: l.details_id,
                item_class: l.item_class,
                map_tier,
                level_required: l.level_required,
                item_type: l.item_type.filter(|t| !t.is_empty()),
                count: l.count,
                trade_stats: l.trade_info.into_iter().map(|t| TradeStat { id: t.stat, min: t.min, max: t.max, option: t.option.map(option_text) }).collect(),
                mod_lines,
                mutated_lines,
                mods_vary: varying > 1,
                metadata,
                group: None,
                volume: None,
                max_volume_currency: None,
                max_volume_rate: None,
                name: l.name,
                base_type: l.base_type.filter(|b| !b.is_empty()),
                category: category.to_string(),
                variant: l.variant.filter(|v| !v.is_empty()),
                links: l.links.filter(|n| *n >= 5),
                gem_level: l.gem_level,
                gem_quality: l.gem_quality,
                corrupted: l.corrupted.unwrap_or(false),
                trade_id: None,
                value,
                change_7d: Some(spark.total_change),
                sparkline: spark.data,
                // PoE1 documents name no primary currency: their values are in chaos.
                trend_currency: if doc.core.primary.is_empty() { "chaos".into() } else { doc.core.primary.clone() },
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

    /// How the price of `e` moved, measured in the currency `to` (a trade id). `None` when
    /// poe.ninja gives no samples, or none that lead to `to`.
    ///
    /// poe.ninja measures each series in a currency of its own choice
    /// ([`PriceEntry::trend_currency`]). Currencies move against each other, most of all in the
    /// first days of a league: a Chaos Orb that went from 2 to 6 exalted fell by 44% in divines
    /// over the same days. So the series is combined with that of the currency it is measured in.
    pub fn trend_in(&self, e: &PriceEntry, to: &str) -> Option<Trend> {
        // A currency does not move against itself (its own rounded rates would say by a percent).
        if e.trade_id.as_deref() == Some(to) {
            return Some(Trend { change: 0.0, points: e.sparkline.iter().flatten().map(|_| 0.0).collect() });
        }
        let days = e.sparkline.len();
        let series = match e.trade_id.as_deref().filter(|_| e.category == "Currency") {
            Some(id) => self.currency_history(id, to, days, 3)?,
            None => combine(&factors(&e.sparkline), &self.currency_history(&e.trend_currency, to, days, 3)?, |a, b| a * b),
        };
        // A full week is measured against the day before it; a series that starts later,
        // because the league or the trade in this item did, against its first day.
        let whole = series.first().is_some_and(Option::is_some);
        let values: Vec<f64> = series.into_iter().flatten().collect();
        let start = if whole { 1.0 } else { *values.first()? };
        let points: Vec<f64> = values.iter().map(|v| (v / start - 1.0) * 100.0).collect();
        Some(Trend { change: *points.last()?, points })
    }

    /// What one `from` was worth in `to`, day by day, as factors of the worth at the start.
    /// `steps` limits how many currencies may lie between the two.
    fn currency_history(&self, from: &str, to: &str, days: usize, steps: u8) -> Option<Vec<Option<f64>>> {
        if from == to {
            return Some(vec![Some(1.0); days]);
        }
        let line = |id: &str| self.entries.iter().find(|e| e.category == "Currency" && e.trade_id.as_deref() == Some(id) && !e.trend_currency.is_empty());
        let (a, b) = (line(from), line(to));
        if let Some(e) = a.filter(|e| e.trend_currency == to) {
            return Some(factors(&e.sparkline));
        }
        if let Some(e) = b.filter(|e| e.trend_currency == from) {
            return Some(factors(&e.sparkline).into_iter().map(|f| f.map(|f| 1.0 / f)).collect());
        }
        let steps = steps.checked_sub(1)?;
        if let Some(e) = a
            && let Some(rest) = self.currency_history(&e.trend_currency, to, days, steps)
        {
            return Some(combine(&factors(&e.sparkline), &rest, |a, b| a * b));
        }
        let e = b?;
        let rest = self.currency_history(from, &e.trend_currency, days, steps)?;
        Some(combine(&rest, &factors(&e.sparkline), |a, b| a / b))
    }

    /// Every entry with this exact name (case-insensitive).
    pub fn lookup_all(&self, name: &str) -> Vec<&PriceEntry> {
        self.by_name.get(&name.to_lowercase()).map(|v| v.iter().map(|i| &self.entries[*i]).collect()).unwrap_or_default()
    }

    /// Scores how well an entry fits the hints; `None` rules the entry out.
    /// The second number is the tie-break for item-level brackets.
    fn fit(e: &PriceEntry, base_type: Option<&str>, hints: &LookupHints) -> Option<Fit> {
        let mut score = 0i64;
        let mut evidence = false;
        let mut contradicted = false;
        if let (Some(b), Some(eb)) = (base_type, &e.base_type) {
            score += if eb.eq_ignore_ascii_case(b) { 40 } else { -40 };
        }
        let wanted_links = hints.links.filter(|n| *n >= 5);
        // Without the item's own link count, a line with fewer links is the better guess: a
        // five-link is priced as the unlinked item rather than as the six-link.
        score += match (e.links, wanted_links) {
            (have, want) if have == want => 30,
            (Some(have), Some(want)) if have > want => -40,
            (Some(_), None) => -40,
            _ => -30,
        };
        match (&hints.variant, &e.variant) {
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => {
                score += 50;
                evidence = true;
            }
            (Some(_), _) => score -= 10,
            // Without a variant hint prefer the plain version of a unique.
            (None, Some(_)) if e.gem_level.is_none() => score -= 5,
            _ => {}
        }
        if let Some(c) = hints.corrupted {
            score += if e.corrupted == c { 10 } else { -10 };
        }
        // A gem with no line of its own is priced as the closest one. A corrupted line above it
        // is an outcome of corruption the gem did not get (21 levels, 23% quality), worth many
        // times more: it counts heavily, while levelling and quality are cheap to add.
        if let Some(lvl) = hints.gem_level {
            let d = i64::from(e.gem_level.unwrap_or(1)) - i64::from(lvl);
            score -= if d > 0 && e.corrupted { 30 * d } else { 6 * d.abs() };
        }
        if let Some(q) = hints.gem_quality {
            let d = i64::from(e.gem_quality.unwrap_or(0)) - i64::from(q);
            score -= if d > 0 && e.corrupted { 20 * d } else { d.abs() };
        }
        if let (Some(want), Some(have)) = (hints.map_tier, e.map_tier) {
            score += if want == have { 40 } else { -40 };
        }
        // Relic / foil is part of what the item is and outweighs links: a six-linked
        // foil is priced as the foil, never as the ordinary six-link.
        score += if hints.relic.unwrap_or(false) == e.is_relic() { 60 } else { -60 };
        // Brackets: the price of a cluster jewel / flask / crafting base applies from
        // `level_required` upwards, so an item below it does not qualify and the
        // highest bracket at or below the item level is the right one.
        let mut bracket = 0i64;
        if matches!(e.category.as_str(), "ClusterJewel" | "Flask" | "Wombgift" | "BaseType")
            && let Some(req) = e.level_required
        {
            match hints.item_level {
                Some(ilvl) if req > ilvl => return None,
                Some(_) => bracket = i64::from(req),
                // Unknown item level: assume the lowest bracket.
                None => bracket = -i64::from(req),
            }
        }
        // A variant's modifier templates: each one found on the item is a little
        // evidence for the variant; one that is absent speaks against it, strongly
        // enough that a variant poe.ninja gives no templates for (score 0) wins over
        // a variant the item visibly is not.
        if !hints.mod_lines.is_empty() && !(e.mod_lines.is_empty() && e.mutated_lines.is_empty()) {
            let count = |templates: &[String]| templates.iter().filter(|t| hints.mod_lines.iter().flat_map(|l| l.split('\n')).any(|l| template_matches(t, l))).count();
            // A mutated modifier takes the place of an ordinary one, so an item with two fits
            // the variant with one just as well: they count double.
            let (found, mutated) = (count(&e.mod_lines), count(&e.mutated_lines));
            let absent = e.mod_lines.len() + e.mutated_lines.len() - found - mutated;
            score += 4 * found as i64 + 8 * mutated as i64 - 30 * absent as i64;
            evidence |= found + mutated > 0;
            contradicted = absent > 0;
            // With every one of its modifiers on the item it is no guess to prefer the variant
            // over the plain version, were it only one (Grand Spectrum).
            if !contradicted && hints.variant.is_none() {
                score += 5;
            }
        }
        Some(Fit { score, bracket, evidence, contradicted })
    }

    /// Picks the best of `candidates`; also says whether the pick was a guess between
    /// differently priced variants.
    fn pick<'a>(candidates: Vec<&'a PriceEntry>, base_type: Option<&str>, hints: &LookupHints) -> Option<PriceMatch<'a>> {
        let scored: Vec<(Fit, &PriceEntry)> = candidates.into_iter().filter_map(|e| Self::fit(e, base_type, hints).map(|f| (f, e))).collect();
        let rank = |x: &(Fit, &PriceEntry)| (x.0.score, x.0.bracket, x.1.listing_count.unwrap_or(0));
        let best = scored.iter().max_by(|a, b| rank(a).cmp(&rank(b)))?;
        let entry = best.1;
        // A guess: nothing about the item pointed at this variant, and another variant
        // of the same thing (same links, same relic state, same bracket) costs something else.
        let ambiguous = scored.iter().any(|o| {
            let e = o.1;
            let rival = !std::ptr::eq(e, entry)
                && e.variant != entry.variant
                && e.gem_level.is_none()
                && e.links == entry.links
                && e.is_relic() == entry.is_relic()
                && e.level_required == entry.level_required
                && e.map_tier == entry.map_tier
                && e.base_type == entry.base_type
                && e.value.chaos != entry.value.chaos;
            // The pick is a guess when a differently priced variant fits just as well,
            // or when nothing on the item spoke for the pick and the rival is not
            // ruled out by the item's modifiers (or the pick is ruled out as much).
            rival && (o.0.score >= best.0.score || (!best.0.evidence && (!o.0.contradicted || best.0.contradicted)))
        });
        Some(PriceMatch { entry, ambiguous })
    }

    /// Best price entry for an item.
    ///
    /// `name` is the unique/gem/currency name; `base_type` narrows uniques that share a
    /// name and serves as the fallback key (for items priced by base type such as maps
    /// and currency, where `name` may be empty). `hints` picks between variants; when a
    /// gem has no exact level/quality match the closest one is returned.
    ///
    /// Prefer [`PriceIndex::price_item`], which also knows about cluster jewels, maps,
    /// Forbidden jewels and tells a guess from a match.
    pub fn lookup(&self, name: &str, base_type: Option<&str>, hints: &LookupHints) -> Option<&PriceEntry> {
        let mut candidates = if name.is_empty() { Vec::new() } else { self.lookup_all(name) };
        if candidates.is_empty()
            && let Some(b) = base_type
        {
            candidates = self.lookup_all(b);
        }
        Self::pick(candidates, base_type, hints).map(|m| m.entry)
    }

    /// Prices an item of any kind poe.ninja covers, or says why it cannot be priced.
    ///
    /// * uniques (also relic / foil): by name and base type, the variant chosen from
    ///   links, corruption and the item's modifier lines; Forbidden Flame / Flesh by
    ///   the passive they allocate;
    /// * gems: by full name (a transfigured gem is not its base), then level, quality and
    ///   corruption (closest entry);
    /// * cluster jewels: by enchantment, passive count and item-level bracket;
    /// * maps: by tier, including blighted and blight-ravaged ones and those held by a
    ///   conqueror or an Elder guardian;
    /// * currency, fragments, cards and every other stackable: by name;
    /// * rare and magic gear is not priced by poe.ninja at all → [`Unpriced`].
    pub fn price_item(&self, item: &PricedItem<'_>) -> Result<PriceMatch<'_>, Unpriced> {
        let base = if item.base_type.is_empty() { item.type_line } else { item.base_type };
        let hints = &item.hints;
        let unique = matches!(item.frame_type, 3 | 9 | 10);
        if unique {
            if !item.identified || item.name.is_empty() {
                return Err(Unpriced::UnidentifiedUnique);
            }
            let mut hints = hints.clone();
            if hints.relic.is_none() {
                hints.relic = Some(item.frame_type != 3);
            }
            if matches!(item.name, "Forbidden Flame" | "Forbidden Flesh") {
                let passive = hints.mod_lines.iter().flat_map(|l| l.split('\n')).find_map(|l| {
                    let rest = l.trim().strip_prefix("Allocates ")?;
                    Some(rest.split(" if you have the matching modifier on").next()?.trim().to_string())
                });
                let Some(passive) = passive else { return Err(Unpriced::UnknownUnique) };
                // A foil and a normal jewel are different items: never price one as the other.
                let foil = hints.relic.unwrap_or(false);
                return self
                    .lookup_all(&passive)
                    .into_iter()
                    .find(|e| e.category == "ForbiddenJewel" && e.is_relic() == foil && e.variant.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(item.name)))
                    .map(|entry| PriceMatch { entry, ambiguous: false })
                    .ok_or(Unpriced::UnknownUnique);
            }
            let foulborn = hints.foulborn && !item.name.starts_with("Foulborn ");
            let name = if foulborn { format!("Foulborn {}", item.name) } else { item.name.to_string() };
            let candidates: Vec<&PriceEntry> = self.lookup_all(&name).into_iter().filter(|e| !e.category.contains("Gem") && e.trade_id.is_none()).collect();
            let base_hint = if base.is_empty() { None } else { Some(base) };
            // A unique map's base on poe.ninja is `Map (Tier N)`; do not let an old-style
            // base name (`Vaal Temple Map`) count against the only entry there is.
            let base_hint = base_hint.filter(|b| candidates.iter().any(|e| e.base_type.as_deref().is_some_and(|eb| eb.eq_ignore_ascii_case(b))));
            return Self::pick(candidates, base_hint, &hints).ok_or(Unpriced::UnknownUnique);
        }
        if item.frame_type == 4 {
            // A transfigured gem, and one "of Trarthus", is a gem of its own: the base type of
            // `Kinetic Blast of Clustering` is `Kinetic Blast`, which costs something else. The
            // Vaal version of one is listed as `Vaal Ice Nova (Ice Nova of Frostbolts)`. A gem
            // that is not listed under its own name has no price, never that of its base.
            let full = [item.type_line, item.name].into_iter().find(|n| !n.is_empty()).unwrap_or(base);
            let full = full.strip_prefix("Superior ").unwrap_or(full);
            let name = match base.strip_prefix("Vaal ") {
                Some(plain) if full == plain => base.to_string(),
                Some(_) if !full.starts_with("Vaal ") => format!("{base} ({full})"),
                _ => full.to_string(),
            };
            let candidates: Vec<&PriceEntry> = self.lookup_all(&name).into_iter().filter(|e| e.category.contains("Gem")).collect();
            return Self::pick(candidates, None, hints).map(|m| PriceMatch { ambiguous: false, ..m }).ok_or(Unpriced::UnknownGem);
        }
        if base.ends_with("Cluster Jewel") {
            const GRANT: &str = "Added Small Passive Skills grant: ";
            let lines: Vec<&str> = hints.mod_lines.iter().flat_map(|l| l.split('\n')).map(str::trim).collect();
            let grants: Vec<&str> = lines.iter().filter_map(|l| l.strip_prefix(GRANT)).collect();
            let passives = lines.iter().find_map(|l| l.strip_prefix("Adds ")?.strip_suffix(" Passive Skills")?.trim().parse::<u32>().ok());
            if grants.is_empty() {
                return Err(Unpriced::UnknownClusterJewel);
            }
            let mut h = hints.clone();
            h.mod_lines.clear();
            h.links = None;
            if h.variant.is_none() {
                h.variant = passives.map(|n| format!("{n} passives"));
            }
            let mut reversed = grants.clone();
            reversed.reverse();
            for key in [grants.join(", "), reversed.join(", ")] {
                let candidates: Vec<&PriceEntry> = self
                    .lookup_all(&key)
                    .into_iter()
                    .filter(|e| e.category == "ClusterJewel")
                    // The passive count is part of the identity: never price an
                    // 8-passive jewel as a 12-passive one.
                    .filter(|e| h.variant.is_none() || e.variant.as_deref().is_some_and(|v| h.variant.as_deref().is_some_and(|w| w.eq_ignore_ascii_case(v))))
                    .collect();
                if let Some(m) = Self::pick(candidates, Some(base), &h) {
                    return Ok(PriceMatch { ambiguous: hints.variant.is_none() && passives.is_none() || m.ambiguous, ..m });
                }
            }
            return Err(Unpriced::UnknownClusterJewel);
        }
        let tier = hints.map_tier.or_else(|| crate::trade::tier_in_name(base)).or_else(|| crate::trade::tier_in_name(item.type_line));
        let is_map_category = |e: &&PriceEntry| matches!(e.category.as_str(), "Map" | "BlightedMap" | "BlightRavagedMap" | "ScourgedMap");
        if tier.is_some() && (base.contains("Map") || item.type_line.contains("Map")) {
            // A map held by a conqueror or an Elder guardian is worth many plain ones and has
            // a line of its own: `Drox Map (Tier 16)`, `The Enslaver Map (Tier 16)`.
            let holder = hints.mod_lines.iter().flat_map(|l| l.split('\n')).find_map(|l| {
                let l = l.trim();
                l.strip_prefix("Map contains ").and_then(|r| Some(r.split_once("'s Citadel")?.0)).or_else(|| l.strip_prefix("Map is occupied by "))
            });
            let mut h = hints.clone();
            h.map_tier = tier;
            h.mod_lines.clear();
            h.links = None;
            let lower = format!("{} {}", item.type_line, base).to_lowercase();
            let t = tier.unwrap_or(0);
            let generic = if lower.contains("blight-ravaged") {
                format!("Blight-ravaged Map (Tier {t})")
            } else if lower.contains("blighted") {
                format!("Blighted Map (Tier {t})")
            } else {
                format!("Map (Tier {t})")
            };
            let keys = [base.to_string(), item.type_line.to_string(), generic].map(|k| holder.map_or(k.clone(), |h| format!("{h} {k}")));
            for key in keys {
                let candidates: Vec<&PriceEntry> = self.lookup_all(&key).into_iter().filter(is_map_category).filter(|e| e.map_tier.is_none() || e.map_tier == tier).collect();
                // poe.ninja keeps one line per map generation (`Gen-24`); they are the
                // same item at the same tier, so the most listed one is not a guess.
                if let Some(m) = Self::pick(candidates, None, &h) {
                    return Ok(PriceMatch { ambiguous: false, ..m });
                }
            }
            return Err(Unpriced::UnknownMap);
        }
        // Everything else poe.ninja lists is found by its own name: currency, fragments,
        // cards, fossils, beasts, invitations, vials, flasks, …
        // Uncut gems (Path of Exile 2) are currency, not gems.
        let gear_like = |e: &&PriceEntry| e.category.starts_with("Unique") || (e.category.contains("Gem") && e.category != "UncutGems") || matches!(e.category.as_str(), "ClusterJewel" | "ForbiddenJewel" | "ShrineBelt" | "ValdoMap" | "Viscera");
        // The name of a rare is a random label and never a key: a rare called
        // "Chaos Orb" is not one. It is only used for items that have nothing else.
        let name_key = if base.is_empty() && item.type_line.is_empty() { item.name } else { "" };
        for key in [base, item.type_line, name_key] {
            if key.is_empty() {
                continue;
            }
            let candidates: Vec<&PriceEntry> = self
                .lookup_all(key)
                .into_iter()
                .filter(|e| !gear_like(e))
                // A crafting-base price only describes an item with no modifiers of its
                // own, and of exactly that influence.
                .filter(|e| e.category != "BaseType" || (item.frame_type == 0 && e.variant.as_deref().map(str::to_lowercase) == hints.variant.as_deref().map(str::to_lowercase)))
                // A flask price is for the plain flask, not a rolled magic one.
                .filter(|e| e.category != "Flask" || item.frame_type == 0)
                // The same for PoE2 tablets: what a magic or rare one is worth is in its
                // modifiers, and poe.ninja's line for those is the price of the worst.
                .filter(|e| e.category != "PrecursorTablets" || (item.frame_type == 0 && e.variant.as_deref() == Some("Normal")))
                .collect();
            let mut h = hints.clone();
            h.mod_lines.clear();
            h.links = None;
            if let Some(m) = Self::pick(candidates, None, &h) {
                return Ok(m);
            }
        }
        Err(match item.frame_type {
            1 | 2 if self.lookup_all(base).iter().any(|e| e.category == "PrecursorTablets") => Unpriced::RolledTablet,
            2 => Unpriced::RareGear,
            1 => Unpriced::MagicGear,
            0 if item.hints.item_level.is_some() => Unpriced::NormalGear,
            _ => Unpriced::NotListed,
        })
    }

    /// The uniques an unidentified unique of this base type can be, dearest first: what to hope
    /// for before spending the scroll. One entry per name; relics, linked variants, Foulborn
    /// and Replica uniques, which an unidentified drop is not, are left out.
    pub fn uniques_on_base(&self, base_type: &str) -> Vec<&PriceEntry> {
        let base = base_type.trim();
        if base.is_empty() {
            return Vec::new();
        }
        let worth = |e: &PriceEntry| e.value.divine.or(e.value.chaos).or(e.value.exalted).unwrap_or(0.0);
        let mut out: Vec<&PriceEntry> = Vec::new();
        for e in &self.entries {
            let special = e.name.starts_with("Foulborn ") || e.name.starts_with("Replica ");
            let fits = e.category.starts_with("Unique") && !special && !e.is_relic() && e.links.is_none() && e.base_type.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(base));
            // Variants of one unique at several prices: the cheapest is what to count on.
            match out.iter_mut().find(|o| o.name == e.name) {
                _ if !fits => {}
                Some(o) if worth(e) < worth(o) => *o = e,
                Some(_) => {}
                None => out.push(e),
            }
        }
        out.sort_by(|a, b| worth(b).total_cmp(&worth(a)));
        out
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

/// The first line of the price service's answer: the documents that follow, in their order.
#[derive(Deserialize)]
struct Manifest {
    lists: Vec<PackedList>,
}

#[derive(Deserialize)]
struct PackedList {
    /// poe.ninja's name of the overview type.
    #[serde(rename = "type")]
    kind: String,
    /// `exchange` or `stash`.
    endpoint: String,
    /// Length in bytes as sent; 0 when there is no document.
    size: usize,
    /// `gzip`; plain text without it.
    #[serde(default)]
    encoding: Option<String>,
    /// The status poe.ninja has been answering with for a while instead of a newer document.
    #[serde(default)]
    failed: Option<u16>,
}

fn unpack(packed: &[u8], encoding: Option<&str>) -> Result<String, NetError> {
    let mut text = String::new();
    let read = match encoding {
        None => packed.take(MAX_DOCUMENT).read_to_string(&mut text),
        Some("gzip") => flate2::read::GzDecoder::new(packed).take(MAX_DOCUMENT).read_to_string(&mut text),
        Some(other) => return Err(NetError::Decode(format!("unknown packing {other}"))),
    };
    read.map_err(|e| NetError::Decode(e.to_string()))?;
    Ok(text)
}

fn no_prices(game: Game, league: &str) -> NetError {
    let game = match game {
        Game::Poe1 => "Path of Exile 1",
        Game::Poe2 => "Path of Exile 2",
    };
    NetError::InvalidInput(format!("poe.ninja has no price data for league \"{league}\" ({game}); check the league name"))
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
    #[serde(default)]
    category: Option<String>,
    #[serde(default, rename = "detailsId")]
    details_id: Option<String>,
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
    #[serde(default, rename = "maxVolumeCurrency")]
    max_volume_currency: Option<String>,
    #[serde(default, rename = "maxVolumeRate")]
    max_volume_rate: Option<f64>,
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
    /// PoE2 only: the value in `core.primary`.
    #[serde(default)]
    primary_value: Option<f64>,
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
    #[serde(default)]
    details_id: Option<String>,
    #[serde(default)]
    item_class: Option<u32>,
    #[serde(default)]
    map_tier: Option<u32>,
    #[serde(default)]
    level_required: Option<u32>,
    #[serde(default)]
    item_type: Option<String>,
    #[serde(default)]
    trade_info: Vec<TradeInfo>,
    #[serde(default)]
    explicit_modifiers: Vec<ModifierText>,
    #[serde(default)]
    mutated_modifiers: Vec<ModifierText>,
    #[serde(default)]
    metadata: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct ModifierText {
    #[serde(default)]
    text: String,
    /// Not every copy of the item has it.
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
struct TradeInfo {
    #[serde(default, rename = "mod")]
    stat: String,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    option: Option<serde_json::Value>,
}

fn option_text(v: serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    }
}

#[derive(Deserialize)]
struct ItemOverview {
    #[serde(default)]
    core: ExchangeCore,
    #[serde(default)]
    lines: Vec<ItemLine>,
}

/// An economy league known to poe.ninja.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NinjaLeague {
    /// League as the `league=` parameter and the trade API call it.
    #[serde(rename = "id")]
    pub name: String,
    /// Name to show.
    #[serde(default, rename = "name")]
    pub display_name: String,
}

/// Blocking client of the price service.
#[derive(Clone)]
pub struct NinjaClient {
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
}

impl NinjaClient {
    /// Client on the real network (uses `cfg.user_agent`, `cfg.proxy`, `cfg.timeout`).
    pub fn new(cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        let mut client = Self::with_transport(transport, &cfg.user_agent);
        if let Some(other) = std::env::var(PRICE_SERVICE_VAR).ok().filter(|v| !v.is_empty()) {
            client.base_url = other.trim_end_matches('/').to_owned();
        }
        Ok(client)
    }

    /// Client on a custom transport, which must implement [`Transport::execute_bytes`].
    pub fn with_transport(transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { transport, user_agent: user_agent.to_string(), base_url: PRICE_SERVICE.into() }
    }

    /// One request to the service. `Ok` is a success or, when `tag` was sent, "not modified".
    fn get(&self, path: &str, tag: &str) -> Result<HttpBytes, NetError> {
        // The prices come packed already. Asked for gzip on top, a "not modified" can come back
        // marked as gzip without a body, which then fails to unpack.
        let mut req = HttpRequest::get(format!("{}{path}", self.base_url)).header("User-Agent", self.user_agent.clone()).header("Accept-Encoding", "identity");
        if !tag.is_empty() {
            req = req.header("If-None-Match", tag);
        }
        let resp = self.transport.execute_bytes(&req, MAX_PACK)?;
        match resp.status {
            200..300 => Ok(resp),
            304 if !tag.is_empty() => Ok(resp),
            429 => {
                let retry_after = resp.header("retry-after").and_then(crate::ratelimit::retry_after).unwrap_or(Duration::from_secs(60));
                Err(NetError::RateLimited { retry_after, policy: Some("price service".into()), local: false })
            }
            status => {
                // The service says what is wrong; a page in between (Cloudflare's) is of no use here.
                let said = serde_json::from_slice::<serde_json::Value>(&resp.body).ok().and_then(|v| v.get("error")?.as_str().map(str::to_owned));
                Err(NetError::Http { status, message: said.unwrap_or_else(|| "Sextant's price service is not available".into()) })
            }
        }
    }

    /// Sends a day's anonymous usage counts, which the player has turned on.
    pub fn send_report(&self, report: &crate::usage::Report) -> Result<(), NetError> {
        // The answer is empty. Marked as gzip it would fail to unpack, and the day would go out twice.
        let req = HttpRequest::post_json(format!("{}/v1/counts", self.base_url), report.json()).header("User-Agent", self.user_agent.clone()).header("Accept-Encoding", "identity");
        let resp = self.transport.execute(&req)?;
        if resp.is_success() { Ok(()) } else { Err(NetError::Http { status: resp.status, message: resp.body.chars().take(200).collect() }) }
    }

    /// Economy leagues poe.ninja currently tracks for a game, the current challenge league first.
    pub fn leagues(&self, game: Game) -> Result<Vec<NinjaLeague>, NetError> {
        Ok(serde_json::from_slice(&self.get(&format!("/v1/{}/leagues", game.short()), "")?.body)?)
    }

    /// The league a fresh install should use according to poe.ninja: its first economy
    /// league (the current softcore challenge league), or `None` when it lists none.
    pub fn default_league(&self, game: Game) -> Result<Option<NinjaLeague>, NetError> {
        Ok(self.leagues(game)?.into_iter().next())
    }

    /// poe.ninja's current prices of a league. When `held` still is the current state, it comes
    /// back with a new [`PriceIndex::fetched_at`], and nothing is downloaded.
    ///
    /// The service goes on sending its last copy while poe.ninja does not answer: the error
    /// beside the prices then says so, and their age tells since when.
    ///
    /// A private league (`Name (PL12345)`) is refused up front: poe.ninja has no prices for
    /// private leagues.
    pub fn price_index(&self, game: Game, league: &str, held: Option<&PriceIndex>) -> Result<(PriceIndex, Option<NetError>), NetError> {
        if crate::trade::is_private_league(league) {
            return Err(NetError::InvalidInput(format!(
                "poe.ninja has no prices for private leagues ({league}); pick the public league it is attached to for price data"
            )));
        }
        let path = format!("/v1/{}/prices?league={}", game.short(), url_encode(league));
        let resp = self.get(&path, held.map_or("", |h| h.tag.as_str())).map_err(|e| match e {
            NetError::Http { status: 404, .. } => no_prices(game, league),
            e => e,
        })?;
        let mut index = match held {
            Some(h) if resp.status == 304 => h.clone(),
            _ => PriceIndex::from_pack(game, league, &resp.body)?,
        };
        index.tag = resp.header("etag").unwrap_or_default().to_owned();
        let behind = resp.header("x-prices-behind").and_then(|s| s.parse().ok()).unwrap_or(0);
        index.fetched_at = unix_now().saturating_sub(behind);
        let problem = resp.header("x-prices-problem").map(|m| NetError::Http { status: 502, message: m.to_owned() });
        Ok((index, problem))
    }

    /// Like [`NinjaClient::price_index`] but kept on disk.
    ///
    /// Freshness is judged by the index's own [`PriceIndex::fetched_at`] against the
    /// smaller of `cache.max_age()` and [`DEFAULT_PRICE_MAX_AGE`], so prices never
    /// inherit the 24 h age of the reference-data cache even when the same
    /// [`DataCache`] is passed.
    ///
    /// When refreshing fails and an old copy exists, that copy comes back with
    /// [`PriceIndex::stale`] and [`PriceIndex::refresh_error`] set, and the failure itself
    /// beside it: it says how long to wait ([`NetError::retry_after`]). The copy's true age is
    /// [`PriceIndex::age`]. The same goes for prices the service itself could not renew, once
    /// they are older than the maximum age.
    pub fn price_index_cached(&self, cache: &DataCache, game: Game, league: &str) -> Result<(PriceIndex, Option<NetError>), NetError> {
        self.price_index_kept_first(cache, game, league, |_| {})
    }

    /// Like [`NinjaClient::price_index_cached`], but hands an old copy to `kept` before asking
    /// for a newer one: the answer may take many seconds, reading the copy only some
    /// milliseconds. It is marked as [`PriceIndex::is_refreshing`]. Without a copy, or with one
    /// that is still fresh, `kept` is not called.
    ///
    /// The copy is shared and not duplicated, since a PoE1 league takes tens of megabytes.
    pub fn price_index_kept_first(&self, cache: &DataCache, game: Game, league: &str, kept: impl FnOnce(Arc<PriceIndex>)) -> Result<(PriceIndex, Option<NetError>), NetError> {
        let key = format!("ninja_{}_{}", game.short(), league);
        let max_age = cache.max_age().min(DEFAULT_PRICE_MAX_AGE);
        // A copy in an older format fails to parse and is simply replaced.
        let old = cache.read(&key).and_then(|c| PriceIndex::from_json(&c.body).ok()).filter(|i| i.game == game && i.league == league);
        let old = match old {
            Some(idx) if idx.age() < max_age => return Ok((idx, None)),
            Some(mut idx) => {
                idx.stale = true;
                let idx = Arc::new(idx);
                kept(idx.clone());
                Some(idx)
            }
            None => None,
        };
        let (mut idx, failed) = match (self.price_index(game, league, old.as_deref()), old) {
            (Ok((idx, problem)), old) => {
                // Prices that were only confirmed need their new time on disk, not all their
                // megabytes again.
                let time = |i: &PriceIndex| format!("\"fetched_at\":{},", i.fetched_at);
                let confirmed = old.is_some_and(|old| !idx.tag.is_empty() && old.tag == idx.tag && cache.patch_head(&key, &time(&old), &time(&idx)));
                // A failed write must not hide a successful download.
                if !confirmed && let Ok(json) = idx.to_json() {
                    let _ = cache.write(&key, &json);
                }
                let failed = problem.filter(|_| idx.age() >= max_age);
                (idx, failed)
            }
            (Err(e), Some(old)) => (Arc::unwrap_or_clone(old), Some(e)),
            (Err(e), None) => return Err(e),
        };
        idx.stale = failed.is_some();
        idx.refresh_error = failed.as_ref().map(NetError::to_string);
        Ok((idx, failed))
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
    const POE1_LEAGUES: &str = include_str!("../../../testdata/net/ninja_poe1_leagues.json");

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
        // A corrupted gem with no line of its own is not priced as a luckier corruption.
        for (lvl, q, want) in [(1, 21, (1, 20)), (21, 22, (21, 20)), (20, 22, (20, 20))] {
            let e = idx.lookup("Determination", None, &h(lvl, q, true)).unwrap();
            assert_eq!((e.gem_level, e.gem_quality), (Some(want.0), Some(want.1)), "{lvl}/{q}");
        }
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

    /// An answer of the price service: `(type, endpoint, document)`, nothing packed. A document
    /// given as a number is one poe.ninja answers with that status for.
    fn pack(lists: &[(&str, &str, &str)]) -> String {
        let contents: Vec<String> = lists
            .iter()
            .map(|(kind, endpoint, json)| match json.parse::<u16>() {
                Ok(status) => format!(r#"{{"type":"{kind}","endpoint":"{endpoint}","size":0,"failed":{status}}}"#),
                Err(_) => format!(r#"{{"type":"{kind}","endpoint":"{endpoint}","size":{}}}"#, json.len()),
            })
            .collect();
        let documents: String = lists.iter().map(|l| l.2).filter(|json| json.parse::<u16>().is_err()).collect();
        format!("{{\"game\":\"poe1\",\"league\":\"Covens\",\"lists\":[{}]}}\n{documents}", contents.join(","))
    }

    fn client() -> (Arc<MockTransport>, NinjaClient) {
        let t = Arc::new(MockTransport::default());
        (t.clone(), NinjaClient::with_transport(t, ""))
    }

    #[test]
    fn builds_index_with_missing_types_and_caches_it() {
        let (t, c) = client();
        t.push(200, &[("ETag", "\"a1\"")], &pack(&[("Currency", "exchange", POE1_CURRENCY), ("Scarab", "exchange", empty_overview()), ("UniqueArmour", "stash", POE1_ARMOUR), ("Coffin", "stash", "")]));
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path()).with_max_age(DEFAULT_PRICE_MAX_AGE);
        let (idx, failed) = c.price_index_cached(&cache, Game::Poe1, "Hardcore Covens").unwrap();
        assert!(failed.is_none() && idx.type_errors.is_empty());
        assert_eq!(idx.missing_types, ["Scarab", "Coffin"]);
        assert!(idx.lookup("Tabula Rasa", None, &LookupHints::default()).is_some());
        let sent = t.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].url, format!("{PRICE_SERVICE}/v1/poe1/prices?league=Hardcore%20Covens"));
        assert!(!sent[0].headers.iter().any(|(k, _)| k == "If-None-Match"));
        // Second call is served from disk: no further requests.
        let (again, _) = c.price_index_cached(&cache, Game::Poe1, "Hardcore Covens").unwrap();
        assert_eq!(again.len(), idx.len());
        assert_eq!(t.sent().len(), 1);
    }

    /// An empty answer marked as gzip, which a server in between may make of it, cannot be
    /// unpacked: the report would count as not sent and go out again every hour.
    #[test]
    fn a_report_that_arrived_is_not_sent_again() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().unwrap();
            let mut lines = BufReader::new(tcp.try_clone().unwrap()).lines().map_while(Result::ok);
            let head: Vec<String> = lines.by_ref().take_while(|l| !l.is_empty()).map(|l| l.to_lowercase()).collect();
            let packed = head.iter().any(|l| l.starts_with("accept-encoding:") && l.contains("gzip"));
            let marked = if packed { "Content-Encoding: gzip\r\n" } else { "" };
            write!(tcp, "HTTP/1.1 204 No Content\r\n{marked}Connection: close\r\n\r\n").unwrap();
            head
        });
        let mut client = NinjaClient::new(&ClientConfig::default()).unwrap();
        client.base_url = format!("http://{address}");
        client.send_report(&crate::usage::Usage::default().next(0)).unwrap();
        assert_eq!(server.join().unwrap()[0], "post /v1/counts http/1.1");
    }

    /// What the service sent on 16 December 2026, cut to four of its twenty-four documents.
    #[test]
    fn a_real_answer_of_the_price_service() {
        let answer = include_bytes!("../../../testdata/net/price_service_poe2.bin");
        let idx = PriceIndex::from_pack(Game::Poe2, "Conquerors of Wraeclast", answer).unwrap();
        assert_eq!(idx.categories(), ["Currency", "Verisium", "UniqueFlasks", "UniqueTablets"]);
        assert_eq!((idx.len(), idx.missing_types.len(), idx.type_errors.len()), (53 + 24 + 7 + 9, 0, 0));
        assert!(idx.rates.exalted_per_divine().unwrap() > 10.0);
        assert!(idx.price_item(&item("", "Exalted Orb", 5)).is_ok());
        // Whatever is cut off or changed on the way is an error, not a panic or a wrong price.
        for end in (0..answer.len()).step_by(97) {
            assert!(PriceIndex::from_pack(Game::Poe2, "Conquerors of Wraeclast", &answer[..end]).is_err(), "{end}");
        }
        for at in (0..answer.len()).step_by(31) {
            let mut broken = answer.to_vec();
            broken[at] ^= 0x55;
            let _ = PriceIndex::from_pack(Game::Poe2, "Conquerors of Wraeclast", &broken);
        }
    }

    #[test]
    fn unchanged_prices_are_confirmed_and_not_sent_again() {
        let (t, c) = client();
        t.push(200, &[("ETag", "\"a1\"")], &pack(&[("Currency", "exchange", COVENS_CURRENCY)]));
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::for_prices(dir.path());
        let (idx, _) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        let age = |minutes: u64| {
            let mut aged = idx.clone();
            aged.fetched_at -= minutes * 60;
            cache.write("ninja_poe1_Covens", &aged.to_json().unwrap()).unwrap();
        };
        // Exactly as old as allowed is old: that is when the next refresh comes.
        age(15);
        t.push(304, &[("ETag", "\"a1\"")], "");
        let (same, failed) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert!(failed.is_none() && !same.stale && same.age() < Duration::from_secs(5));
        assert_eq!((same.len(), &same.rates), (idx.len(), &idx.rates));
        assert!(t.sent()[1].headers.contains(&("If-None-Match".into(), "\"a1\"".into())));
        // The confirmation is kept too.
        assert!(!c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap().0.stale);
        assert_eq!(t.sent().len(), 2);
        // Something new takes its place, with its own tag.
        age(20);
        t.push(200, &[("ETag", "\"b2\"")], &pack(&[("Currency", "exchange", COVENS_CURRENCY), ("Fossil", "exchange", COVENS_FOSSIL)]));
        let (new, _) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert_eq!((new.tag.as_str(), new.category("Fossil").count()), ("\"b2\"", 8));
    }

    /// The network may take many seconds to answer or to give up; what is on disk is there at once.
    #[test]
    fn an_old_copy_is_handed_out_before_anything_is_asked() {
        let (t, c) = client();
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::for_prices(dir.path());
        let body = pack(&[("Currency", "exchange", COVENS_CURRENCY)]);
        // How many requests had gone out when the copy came, and the copy.
        let load = || {
            let mut kept = None;
            let result = c.price_index_kept_first(&cache, Game::Poe1, "Covens", |i| kept = Some((t.sent().len(), i)));
            (kept, result)
        };
        t.push(200, &[("ETag", "\"a1\"")], &body);
        let (kept, first) = load();
        assert!(kept.is_none(), "there is no copy yet");
        assert!(load().0.is_none(), "a fresh copy is the answer itself");
        assert_eq!(t.sent().len(), 1);
        let mut aged = first.unwrap().0;
        aged.fetched_at -= 7200;
        let save = |tail: &str| cache.write("ninja_poe1_Covens", &(aged.to_json().unwrap() + tail)).unwrap();
        for (answer, asked) in [(304, 1), (200, 2)] {
            save("");
            t.push(answer, &[("ETag", "\"a1\"")], if answer == 304 { "" } else { &body });
            let (kept, result) = load();
            let (before, kept) = kept.unwrap();
            assert_eq!((before, t.sent().len()), (asked, asked + 1), "handed out first, and one request as ever");
            assert!(kept.is_refreshing() && kept.age() >= Duration::from_secs(7200) && kept.len() == aged.len());
            let (new, failed) = result.unwrap();
            assert!(failed.is_none() && !new.stale && !new.is_refreshing() && new.age() < Duration::from_secs(5));
        }
        // Once the refresh has failed the copy is no longer waiting for one.
        save("");
        t.push_err(NetError::Offline("no route".into()));
        let (kept, result) = load();
        assert!(kept.unwrap().1.is_refreshing());
        let (old, failed) = result.unwrap();
        assert!(failed.is_some() && old.stale && !old.is_refreshing());
        // Neither a damaged file nor another league's prices are shown.
        let mut other = aged.clone();
        other.league = "Standard".into();
        for wrong in ["{not json".to_owned(), aged.to_json().unwrap()[..200].to_owned(), other.to_json().unwrap()] {
            cache.write("ninja_poe1_Covens", &wrong).unwrap();
            t.push(200, &[], &body);
            let (kept, result) = load();
            assert!(kept.is_none() && result.is_ok());
        }
        // Prices that are only confirmed get their new time in the file, which is otherwise left
        // as it is (here with an end no index is written with). Anything else is written anew.
        for (tag, rewritten) in [("\"a1\"", false), ("\"b2\"", true)] {
            save(" \n");
            t.push(304, &[("ETag", tag)], "");
            let new = load().1.unwrap().0;
            let file = cache.read("ninja_poe1_Covens").unwrap().body;
            assert_eq!(!file.ends_with(" \n"), rewritten);
            let saved = PriceIndex::from_json(&file).unwrap();
            assert_eq!((saved.fetched_at, &saved.tag, saved.len(), &saved.rates), (new.fetched_at, &new.tag, new.len(), &new.rates));
            assert!(load().0.is_none(), "the new time is kept");
        }
    }

    #[test]
    fn prices_the_service_cannot_renew_show_their_true_age() {
        let (t, c) = client();
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::for_prices(dir.path());
        let body = pack(&[("Currency", "exchange", COVENS_CURRENCY)]);
        let ask = |behind: &str| {
            cache.invalidate("ninja_poe1_Covens");
            t.push(200, &[("ETag", "\"a1\""), ("X-Prices-Behind", behind), ("X-Prices-Problem", "poe.ninja answers with HTTP 502")], &body);
            c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap()
        };
        // For a few minutes that is nothing to speak of.
        let (idx, failed) = ask("240");
        assert!(failed.is_none() && !idx.stale && idx.refresh_error.is_none());
        assert!((240..250).contains(&idx.age().as_secs()));
        let (idx, failed) = ask("7200");
        assert!(failed.is_some() && idx.stale && idx.refresh_error.unwrap().contains("poe.ninja answers with HTTP 502"));
    }

    #[test]
    fn rate_limit_aborts_without_retry() {
        let (t, c) = client();
        t.push(429, &[("Retry-After", "30")], "");
        let err = c.price_index(Game::Poe2, "Standard", None).unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_secs(30)));
        assert_eq!(t.sent().len(), 1);
        // A broken answer must not become a time no clock can hold.
        t.push(429, &[("Retry-After", "18446744073709551615")], "");
        let err = c.price_index(Game::Poe2, "Standard", None).unwrap_err();
        assert_eq!(err.retry_after(), Some(Duration::from_secs(6 * 3600)));
    }

    #[test]
    fn parses_league_list() {
        let (t, c) = client();
        t.push(200, &[], POE1_LEAGUES);
        let leagues = c.leagues(Game::Poe1).unwrap();
        assert_eq!(leagues.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Covens", "Hardcore Covens", "Standard", "Hardcore"]);
        assert_eq!(leagues[1].display_name, "Hardcore Covens");
        assert_eq!(t.sent()[0].url, format!("{PRICE_SERVICE}/v1/poe1/leagues"));
        // The current challenge league comes first.
        t.push(200, &[], POE1_LEAGUES);
        assert_eq!(c.default_league(Game::Poe1).unwrap().unwrap().name, "Covens");
        t.push(200, &[], "[]");
        assert_eq!(c.default_league(Game::Poe2).unwrap(), None);
    }

    // ---- Real recordings, league Covens, 7 December 2026 (see testdata/net/README.md) ----
    const COVENS_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_currency_covens.json");
    const COVENS_FOSSIL: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_fossil.json");
    const COVENS_SCARAB_EMPTY: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_scarab_empty.json");
    const COVENS_MAP: &str = include_str!("../../../testdata/net/ninja_poe1_item_map.json");
    const COVENS_BLIGHTED: &str = include_str!("../../../testdata/net/ninja_poe1_item_blightedmap.json");
    const COVENS_RAVAGED: &str = include_str!("../../../testdata/net/ninja_poe1_item_blightravagedmap.json");
    const COVENS_UNIQUE_MAP: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquemap.json");
    const COVENS_CLUSTER: &str = include_str!("../../../testdata/net/ninja_poe1_item_clusterjewel.json");
    const COVENS_ACCESSORY: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniqueaccessory.json");
    const COVENS_JEWEL: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquejewel.json");
    const COVENS_FORBIDDEN: &str = include_str!("../../../testdata/net/ninja_poe1_item_forbiddenjewel.json");
    const COVENS_FOIL: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquearmour_foil.json");
    const COVENS_BEAST: &str = include_str!("../../../testdata/net/ninja_poe1_item_beast.json");
    const COVENS_INVITATION: &str = include_str!("../../../testdata/net/ninja_poe1_item_invitation.json");
    const COVENS_RELIC: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquerelic.json");
    const COVENS_TEMPLE: &str = include_str!("../../../testdata/net/ninja_poe1_item_incursiontemple.json");
    const COVENS_INCUBATOR_EMPTY: &str = include_str!("../../../testdata/net/ninja_poe1_item_incubator_empty.json");
    // ---- Real recordings, 15 December 2026 ----
    const GEMS_TRANSFIGURED: &str = include_str!("../../../testdata/net/ninja_poe1_item_skillgem_transfigured.json");
    const ARMOUR_FOULBORN: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquearmour_foulborn.json");
    const POE2_FORGEMARKS: &str = include_str!("../../../testdata/net/ninja_poe2_exchange_forgemarks.json");
    const CONQUERORS_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe2_exchange_currency_conquerors.json");
    const POE2_UNIQUES: &str = include_str!("../../../testdata/net/ninja_poe2_item_uniqueweapons.json");
    const POE2_VERISIUM: &str = include_str!("../../../testdata/net/ninja_poe2_exchange_verisium.json");

    pub(crate) fn covens_index() -> PriceIndex {
        let mut idx = PriceIndex::new(Game::Poe1, "Covens");
        assert_eq!(idx.add_exchange_overview("Currency", COVENS_CURRENCY).unwrap(), 108);
        assert_eq!(idx.add_exchange_overview("Fossil", COVENS_FOSSIL).unwrap(), 8);
        for (kind, json, n) in [
            ("Map", COVENS_MAP, 35),
            ("BlightedMap", COVENS_BLIGHTED, 16),
            ("BlightRavagedMap", COVENS_RAVAGED, 1),
            ("UniqueMap", COVENS_UNIQUE_MAP, 8),
            ("ClusterJewel", COVENS_CLUSTER, 55),
            ("UniqueAccessory", COVENS_ACCESSORY, 24),
            ("UniqueJewel", COVENS_JEWEL, 24),
            ("ForbiddenJewel", COVENS_FORBIDDEN, 4),
            ("UniqueArmour", COVENS_FOIL, 15),
            ("Beast", COVENS_BEAST, 6),
            ("Invitation", COVENS_INVITATION, 4),
            ("UniqueRelic", COVENS_RELIC, 12),
            ("IncursionTemple", COVENS_TEMPLE, 5),
        ] {
            assert_eq!(idx.add_item_overview(kind, json).unwrap(), n, "{kind}");
        }
        idx
    }

    fn item<'a>(name: &'a str, base: &'a str, frame: u32) -> PricedItem<'a> {
        PricedItem { name, type_line: base, base_type: base, frame_type: frame, identified: true, hints: LookupHints::default() }
    }

    fn lines(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn real_exchange_lines_keep_every_field() {
        let idx = covens_index();
        assert!(close(idx.rates.chaos_per_divine().unwrap(), 1.0 / 0.004814));
        let divine = idx.lookup("Divine Orb", None, &LookupHints::default()).unwrap();
        assert_eq!(divine.value.chaos, Some(207.7));
        assert_eq!(divine.details_id.as_deref(), Some("divine-orb"));
        assert_eq!(divine.item_class, Some(5));
        assert!(divine.volume.unwrap() > 0.0);
        assert!(divine.max_volume_currency.is_some() && divine.max_volume_rate.is_some());
        assert!(divine.group.is_some());
        assert!(idx.categories().starts_with(&["Currency", "Fossil"]));
        assert_eq!(idx.category("Fossil").count(), 8);
        assert!(idx.category("Fossil").all(|e| e.trade_id.is_some() && e.value.chaos.is_some() && e.value.divine.is_some()));
        // An exchange type poe.ninja knows but has no data for adds nothing.
        let mut empty = PriceIndex::new(Game::Poe1, "Covens");
        assert_eq!(empty.add_exchange_overview("Scarab", COVENS_SCARAB_EMPTY).unwrap(), 0);
        assert_eq!(empty.add_item_overview("Incubator", COVENS_INCUBATOR_EMPTY).unwrap(), 0);
        // PoE2: a type added after the first release of this module.
        let mut poe2 = PriceIndex::new(Game::Poe2, "Runes of Aldur");
        assert_eq!(poe2.add_exchange_overview("Verisium", POE2_VERISIUM).unwrap(), 8);
        assert!(poe2.entries.iter().all(|e| e.value.divine.is_some() && e.details_id.is_some()));
    }

    #[test]
    fn rates_report_what_they_cannot_convert() {
        let idx = covens_index();
        let prices = [(2.0, "divine"), (50.0, "chaos"), (1.0, "no-such-coin"), (1.0, "mirror"), (3.0, "no-such-coin"), (4.0, "other-unknown")];
        let c = idx.rates.convert_all(prices.iter().map(|p| (p.0, p.1)), "chaos");
        assert_eq!(c.values.len(), 3);
        assert!(close(c.values[0], 2.0 / 0.004814) && c.values[1] == 50.0 && c.values[2] > 200_000.0);
        assert_eq!(c.skipped, vec![("no-such-coin".to_string(), 2), ("other-unknown".to_string(), 1)]);
        assert_eq!(c.skipped_count(), 3);
        assert_eq!(c.note().as_deref(), Some("3 listings in no-such-coin, other-unknown left out: no exchange rate"));
        let all = idx.rates.convert_all([(1.0, "chaos")], "divine");
        assert!(all.skipped.is_empty() && all.note().is_none());
        assert!(idx.rates.knows("mirror") && idx.rates.knows("chaos") && !idx.rates.knows("nope"));
        assert!(!idx.rates.is_empty() && Rates::default().is_empty());
        // Without rates everything is reported, nothing is silently dropped.
        let none = Rates::default().convert_all([(1.0, "chaos"), (1.0, "divine")], "exalted");
        assert_eq!((none.values.len(), none.skipped_count()), (0, 2));
    }

    #[test]
    fn modifier_templates() {
        assert!(template_matches("+(30-60) to Dexterity", "+47 to Dexterity"));
        assert!(template_matches("Adds (17-22) to (23-34) Chaos Damage", "adds 19 to 30 chaos damage"));
        assert!(template_matches("(5-15)% of Physical Damage from Hits taken as Fire Damage", "9% of Physical Damage from Hits taken as Fire Damage"));
        assert!(template_matches("(0.4-0.8)% of Damage Leeched", "0.6% of Damage Leeched"));
        assert!(template_matches("Culling Strike", " Culling Strike "));
        // Literal numbers are part of the identity.
        let four = "Leftmost 4 Magic Utility Flasks constantly apply their Flask Effects to you";
        assert!(template_matches(four, four));
        assert!(!template_matches(four, "Leftmost 3 Magic Utility Flasks constantly apply their Flask Effects to you"));
        assert!(!template_matches("+(30-60) to Dexterity", "+47 to Strength"));
        assert!(!template_matches("+(30-60) to Dexterity", "+ to Dexterity"));
        assert!(!template_matches("Culling Strike", "Culling Strike against Burning Enemies"));
        // Parentheses that are not a range are literal text.
        assert!(template_matches("Gain (Maddening) Presence", "Gain (Maddening) Presence"));
    }

    #[test]
    fn unique_variants_are_chosen_by_the_items_own_modifiers() {
        let idx = covens_index();
        let common = ["+47 to Dexterity", "+22% to Fire Resistance", "+19% to Cold Resistance", "Magic Utility Flasks cannot be Used", "Magic Utility Flask Effects cannot be removed"];
        let mageblood = |n: Option<u32>| {
            let mut it = item("Mageblood", "Heavy Belt", 3);
            if let Some(n) = n {
                let mut l = lines(&common);
                l.push(format!("Leftmost {n} Magic Utility Flasks constantly apply their Flask Effects to you"));
                it.hints.mod_lines = l;
            }
            it
        };
        for (flasks, chaos) in [(2, 12462.0), (3, 41332.0), (4, 60025.0), (5, 522337.0)] {
            let m = idx.price_item(&mageblood(Some(flasks))).unwrap();
            assert_eq!(m.entry.variant.as_deref(), Some(format!("{flasks} Flasks").as_str()));
            assert_eq!(m.entry.value.chaos, Some(chaos));
            assert!(!m.ambiguous, "{flasks}");
        }
        // Nothing known about the item: a price comes back, flagged as a guess.
        let guess = idx.price_item(&mageblood(None)).unwrap();
        assert!(guess.ambiguous);
        // The caller may also name the variant outright.
        let mut named = mageblood(None);
        named.hints.variant = Some("5 flasks".into());
        let m = idx.price_item(&named).unwrap();
        assert_eq!((m.entry.value.chaos, m.ambiguous), (Some(522337.0), false));

        // Mutated modifiers tell the Foulborn variants apart.
        let mut hh = item("Foulborn Headhunter", "Leather Belt", 3);
        let kill = "When you Kill a Rare monster, you gain its Modifiers for 60 seconds";
        hh.hints.mod_lines = lines(&["+55 to Strength", "+50 to Dexterity", "+60 to maximum Life", kill, "Culling Strike"]);
        let m = idx.price_item(&hh).unwrap();
        assert_eq!((m.entry.variant.as_deref(), m.entry.value.chaos, m.ambiguous), (Some("Culling Strike"), Some(227432.0), false));
        // The second mutated modifier takes the place of the Strength line.
        hh.hints.mod_lines = lines(&["+50 to Dexterity", "+60 to maximum Life", kill, "Culling Strike", "Rare and Unique Enemies within 120 metres have Minimap Icons"]);
        let m = idx.price_item(&hh).unwrap();
        assert_eq!((m.entry.variant.as_deref(), m.entry.value.chaos), (Some("Culling Strike, Minimap Icons"), Some(1347365.0)));
        // The plain unique has one entry and is never ambiguous.
        let plain = idx.price_item(&item("Headhunter", "Leather Belt", 3)).unwrap();
        assert_eq!((plain.entry.value.chaos, plain.ambiguous, plain.entry.variant.as_deref()), (Some(19939.0), false, None));
        assert_eq!(plain.entry.level_required, Some(40));
        assert_eq!(plain.entry.item_type.as_deref(), Some("Belt"));

        // Impresence: five elements; four cost the same, one does not.
        let mut imp = item("Impresence", "Onyx Amulet", 3);
        assert!(idx.price_item(&imp).unwrap().ambiguous);
        imp.hints.mod_lines = lines(&["Adds 21 to 34 Cold Damage", "+61 to maximum Life", "47% increased Mana Regeneration Rate", "+23% to Cold Resistance", "Frostbite has no Reservation if Cast as an Aura"]);
        let m = idx.price_item(&imp).unwrap();
        assert_eq!((m.entry.variant.as_deref(), m.ambiguous), (Some("Cold"), false));

        assert_eq!(idx.price_item(&item("Nobody's Belt", "Leather Belt", 3)), Err(Unpriced::UnknownUnique));
        let mut unid = item("", "Leather Belt", 3);
        unid.identified = false;
        assert_eq!(idx.price_item(&unid), Err(Unpriced::UnidentifiedUnique));
    }

    #[test]
    fn links_and_relic_state_pick_the_entry() {
        let idx = covens_index();
        let guise = |frame: u32, links: Option<u8>| {
            let mut it = item("Doppelgänger Guise", "Sadist Garb", frame);
            it.hints.links = links;
            idx.price_item(&it).map(|m| (m.entry.value.chaos.unwrap(), m.entry.links, m.entry.is_relic()))
        };
        assert_eq!(guise(3, Some(6)), Ok((1454.0, Some(6), false)));
        assert_eq!(guise(3, Some(5)), Ok((1246.0, Some(5), false)));
        // Foil (frame 9 or 10) is its own, differently priced entry.
        assert_eq!(guise(9, None), Ok((1038.0, None, true)));
        assert_eq!(guise(10, None), Ok((1038.0, None, true)));
        // A relic-only unique is still found for a relic item.
        let m = idx.price_item(&item("Death's Door", "Crusader Boots", 10)).unwrap();
        assert_eq!((m.entry.value.chaos, m.entry.item_class), (Some(5296.0), Some(10)));
        assert!(idx.category("UniqueRelic").count() == 12);
    }

    #[test]
    fn forbidden_jewels_are_priced_by_passive_and_half() {
        let idx = covens_index();
        let mut flesh = item("Forbidden Flesh", "Cobalt Jewel", 3);
        flesh.hints.mod_lines = lines(&["Requires Class Duelist", "Allocates More Than Skill if you have the matching modifier on Forbidden Flame"]);
        let m = idx.price_item(&flesh).unwrap();
        assert_eq!((m.entry.value.chaos, m.entry.variant.as_deref()), (Some(82872.0), Some("Forbidden Flesh")));
        assert_eq!(m.entry.metadata.get("ascendancy").map(String::as_str), Some("Gladiator"));
        let mut flame = item("Forbidden Flame", "Crimson Jewel", 3);
        flame.hints.mod_lines = lines(&["Allocates More Than Skill if you have the matching modifier on Forbidden Flesh"]);
        assert_eq!(idx.price_item(&flame).unwrap().entry.value.chaos, Some(60337.0));
        flame.hints.mod_lines = lines(&["Allocates No Such Passive if you have the matching modifier on Forbidden Flesh"]);
        assert_eq!(idx.price_item(&flame), Err(Unpriced::UnknownUnique));
        flame.hints.mod_lines.clear();
        assert_eq!(idx.price_item(&flame), Err(Unpriced::UnknownUnique));
        // A foil jewel is another item: with no foil line, it has no price rather than the normal one's.
        flesh.frame_type = 10;
        assert_eq!(idx.price_item(&flesh), Err(Unpriced::UnknownUnique));
    }

    #[test]
    fn cluster_jewels_by_enchant_passive_count_and_item_level() {
        let idx = covens_index();
        let bow = |passives: u32, ilvl: Option<u32>| {
            let mut it = item("Blight Spark", "Large Cluster Jewel", 2);
            it.hints.item_level = ilvl;
            it.hints.mod_lines = lines(&[
                &format!("Adds {passives} Passive Skills"),
                "2 Added Passive Skills are Jewel Sockets",
                "Added Small Passive Skills grant: 12% increased Damage with Bows\nAdded Small Passive Skills grant: 12% increased Damage Over Time with Bow Skills",
                "1 Added Passive Skill is Feed the Fury",
            ]);
            idx.price_item(&it).map(|m| (m.entry.value.chaos.unwrap(), m.entry.level_required.unwrap(), m.ambiguous))
        };
        assert_eq!(bow(8, Some(84)), Ok((20.0, 84, false)));
        assert_eq!(bow(8, Some(83)), Ok((10.0, 75, false)));
        assert_eq!(bow(8, Some(70)), Ok((27.7, 68, false)));
        assert_eq!(bow(8, Some(50)), Ok((4569.0, 50, false)));
        assert_eq!(bow(12, Some(84)), Ok((36.2, 84, false)));
        // Below every bracket, or a passive count poe.ninja has no line for.
        assert_eq!(bow(8, Some(49)), Err(Unpriced::UnknownClusterJewel));
        assert_eq!(bow(7, Some(84)), Err(Unpriced::UnknownClusterJewel));
        // Unknown item level: the lowest bracket is assumed.
        assert_eq!(bow(8, None).map(|r| r.1), Ok(50));
        // A magic jewel is priced the same way; one without an enchant is not priced.
        let mut small = PricedItem { name: "", type_line: "Glowing Small Cluster Jewel of Elegance", base_type: "Small Cluster Jewel", frame_type: 1, identified: true, hints: LookupHints::default() };
        small.hints.item_level = Some(84);
        small.hints.mod_lines = lines(&["Adds 2 Passive Skills", "Added Small Passive Skills grant: 4% increased maximum Life"]);
        assert_eq!(idx.price_item(&small).unwrap().entry.value.chaos, Some(10.0));
        small.hints.mod_lines.clear();
        assert_eq!(idx.price_item(&small), Err(Unpriced::UnknownClusterJewel));
        let e = idx.category("ClusterJewel").next().unwrap();
        assert_eq!(e.trade_stats.len(), 2);
        assert_eq!((e.trade_stats[0].id.as_str(), e.trade_stats[0].option.as_deref()), ("enchant.stat_3948993189", Some("4")));
        assert_eq!(e.trade_stats[1].min, Some(8.0));
    }

    #[test]
    fn maps_by_tier_including_blighted_ones() {
        let idx = covens_index();
        let map = |type_line: &'static str, base: &'static str, frame: u32, tier: Option<u32>| {
            let mut it = PricedItem { name: "", type_line, base_type: base, frame_type: frame, identified: true, hints: LookupHints::default() };
            it.hints.map_tier = tier;
            idx.price_item(&it).map(|m| (m.entry.name.clone(), m.entry.value.chaos.unwrap(), m.ambiguous))
        };
        assert_eq!(map("Map (Tier 16)", "Map (Tier 16)", 0, Some(16)), Ok(("Map (Tier 16)".into(), 3.0, false)));
        assert_eq!(map("Map (Tier 8)", "Map (Tier 8)", 2, None), Ok(("Map (Tier 8)".into(), 15.0, false)));
        // An old-style base name falls back to the tier line.
        assert_eq!(map("Strand Map", "Strand Map", 0, Some(16)), Ok(("Map (Tier 16)".into(), 3.0, false)));
        assert_eq!(map("Blighted Strand Map", "Blighted Strand Map", 0, Some(16)), Ok(("Blighted Map (Tier 16)".into(), 10.0, false)));
        assert_eq!(map("Blighted Map (Tier 5)", "Blighted Map (Tier 5)", 2, Some(5)), Ok(("Blighted Map (Tier 5)".into(), 4.3, false)));
        assert_eq!(map("Blight-ravaged Map (Tier 16)", "Blight-ravaged Map (Tier 16)", 0, Some(16)).map(|r| r.0), Ok("Blight-ravaged Map (Tier 16)".into()));
        assert_eq!(map("Map (Tier 17)", "Map (Tier 17)", 0, Some(17)), Err(Unpriced::UnknownMap));
        // Every map entry knows its tier.
        assert!(idx.category("BlightedMap").all(|e| e.map_tier.is_some()));
        assert_eq!(idx.lookup_all("Map (Tier 10)")[0].map_tier, Some(10));
        // Unique maps: by name; the tier comes from the base line.
        let mut cortex = item("Cortex", "Synthesised Map", 3);
        cortex.hints.map_tier = Some(16);
        let m = idx.price_item(&cortex).unwrap();
        assert_eq!((m.entry.value.chaos, m.entry.map_tier, m.entry.category.as_str()), (Some(90.0), Some(16), "UniqueMap"));
        // A temple's name carries "(Tier 3)" too, but it is not a map tier.
        assert!(idx.category("IncursionTemple").all(|e| e.map_tier.is_none()));
    }

    #[test]
    fn stackables_gear_and_everything_else() {
        let idx = covens_index();
        let chaos = |it: &PricedItem<'_>| idx.price_item(it).map(|m| m.entry.category.clone());
        assert_eq!(chaos(&item("", "Divine Orb", 5)), Ok("Currency".into()));
        let fossil = idx.category("Fossil").next().unwrap().name.clone();
        assert_eq!(chaos(&item("", &fossil, 5)), Ok("Fossil".into()));
        let beast = idx.category("Beast").next().unwrap();
        assert_eq!(chaos(&item("", &beast.name, 2)), Ok("Beast".into()));
        let invitation = idx.category("Invitation").next().unwrap().name.clone();
        assert_eq!(chaos(&item("", &invitation, 0)), Ok("Invitation".into()));
        // Gear without a market price says why.
        assert_eq!(chaos(&item("Dread Shell", "Vaal Regalia", 2)), Err(Unpriced::RareGear));
        assert_eq!(chaos(&item("", "Vaal Regalia", 1)), Err(Unpriced::MagicGear));
        let mut normal = item("", "Vaal Regalia", 0);
        normal.hints.item_level = Some(86);
        assert_eq!(chaos(&normal), Err(Unpriced::NormalGear));
        assert_eq!(chaos(&item("", "Scroll of Nothing", 5)), Err(Unpriced::NotListed));
        // A rare that merely shares its random name with a currency is not that currency.
        assert_eq!(chaos(&item("Divine Orb", "Simple Robe", 2)), Err(Unpriced::RareGear));
        // A cluster-jewel line is never used for something that only shares its name.
        assert_eq!(chaos(&item("", "Minions deal 10% increased Damage", 0)), Err(Unpriced::NotListed));
        assert!(Unpriced::RareGear.label().contains("rare"));
    }

    #[test]
    fn age_is_measured_from_the_download() {
        let mut idx = covens_index();
        idx.fetched_at = 1_000_000;
        assert_eq!(idx.age_at(1_000_000 + 45 * 60), Duration::from_secs(45 * 60));
        assert_eq!(idx.age_at(999_999), Duration::ZERO);
        // Saved by a clock far ahead of this one: old, not fresh for hours.
        assert_eq!(idx.age_at(1_000_000 - FUTURE_TOLERANCE_SECS - 1), Duration::MAX);
        assert_eq!(idx.age_at(1_000_000 - FUTURE_TOLERANCE_SECS), Duration::ZERO);
        assert!(idx.is_older_than(DEFAULT_PRICE_MAX_AGE));
        idx.fetched_at = unix_now();
        assert!(!idx.is_older_than(DEFAULT_PRICE_MAX_AGE));
        assert!(idx.age() < Duration::from_secs(5));
        // The age and the new fields survive the disk format; the transient flags do not.
        idx.fetched_at = 1_000_000;
        idx.tag = "\"a1\"".into();
        idx.missing_types = vec!["Scarab".into()];
        idx.type_errors = vec![("Scarab".into(), "HTTP 500".into())];
        idx.stale = true;
        let back = PriceIndex::from_json(&idx.to_json().unwrap()).unwrap();
        assert_eq!((back.fetched_at, back.tag.as_str(), back.type_errors.len(), back.stale), (1_000_000, "\"a1\"", 1, false));
        assert_eq!(back.lookup_all("Mageblood").len(), 4);
        assert!(back.lookup_all("Mageblood").iter().any(|e| !e.mod_lines.is_empty()));
        // An index written before these fields existed still loads.
        let old = r#"{"game":"poe1","league":"Standard","fetched_at":5,"source":"poe.ninja","rates":{"primary":"chaos","per_primary":{}},"entries":[{"name":"X","base_type":null,"category":"Currency","variant":null,"links":null,"gem_level":null,"gem_quality":null,"corrupted":false,"trade_id":"x","value":{"chaos":1.0,"divine":null,"exalted":null},"change_7d":null,"sparkline":[],"listing_count":null,"confidence":"High","icon":null}],"missing_types":[]}"#;
        let old = PriceIndex::from_json(old).unwrap();
        assert_eq!((old.len(), old.tag.as_str()), (1, ""));
    }

    #[test]
    fn stale_prices_are_refreshed_by_their_own_age_and_served_stale_when_offline() {
        let (t, c) = client();
        let currency = pack(&[("Currency", "exchange", COVENS_CURRENCY)]);
        let dir = tempfile::tempdir().unwrap();
        // The 24 h reference cache is passed on purpose: prices must not inherit its age.
        let cache = DataCache::new(dir.path());
        t.push(200, &[], &currency);
        let (idx, failed) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert!(failed.is_none() && !idx.stale);
        // Age the stored copy by 31 minutes.
        let mut aged = idx.clone();
        aged.fetched_at -= 31 * 60;
        cache.write("ninja_poe1_Covens", &aged.to_json().unwrap()).unwrap();
        t.push(200, &[], &currency);
        let (fresh, failed) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert!(failed.is_none() && fresh.age() < Duration::from_secs(5));
        assert_eq!(t.sent().len(), 2);
        // Offline with an old copy: it is returned, marked, with its true age and the reason.
        cache.write("ninja_poe1_Covens", &aged.to_json().unwrap()).unwrap();
        t.push_err(NetError::Offline("no route".into()));
        let (old, failed) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert!(failed.is_some_and(|e| e.is_offline()) && old.stale);
        assert!(old.age() >= Duration::from_secs(31 * 60));
        assert!(old.refresh_error.as_deref().unwrap().contains("no route"));
        // Refused by the server: how long it wants to be left alone comes along.
        t.push(429, &[("Retry-After", "600")], "");
        let (_, failed) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
        assert_eq!(failed.and_then(|e| e.retry_after()), Some(Duration::from_secs(600)));
        // Out of order: what the service says about it is shown, a page of Cloudflare's is not.
        for (body, said) in [(r#"{"error":"poe.ninja does not answer"}"#, "poe.ninja does not answer"), ("<!DOCTYPE html><title>1101</title>", "price service is not available")] {
            t.push(502, &[], body);
            let (old, _) = c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap();
            let why = old.refresh_error.unwrap();
            assert!(why.contains(said) && !why.contains('<'), "{why}");
        }
        // A corrupt file is replaced; offline without any copy is an error.
        cache.write("ninja_poe1_Covens", "{not json").unwrap();
        t.push(200, &[], &currency);
        assert!(c.price_index_cached(&cache, Game::Poe1, "Covens").is_ok());
        cache.invalidate("ninja_poe1_Covens");
        t.push_err(NetError::Offline("no route".into()));
        assert!(c.price_index_cached(&cache, Game::Poe1, "Covens").unwrap_err().is_offline());
    }

    #[test]
    fn one_broken_category_does_not_cost_the_rest() {
        let answer = pack(&[
            ("Currency", "exchange", COVENS_CURRENCY),
            ("Fossil", "exchange", "500"),
            ("Scarab", "exchange", COVENS_SCARAB_EMPTY),
            ("Map", "stash", COVENS_MAP),
            ("Incubator", "stash", COVENS_INCUBATOR_EMPTY),
            ("Beast", "stash", "<html>not json</html>"),
        ]);
        let idx = PriceIndex::from_pack(Game::Poe1, "Covens", answer.as_bytes()).unwrap();
        assert_eq!(idx.missing_types, ["Fossil", "Scarab", "Incubator", "Beast"]);
        assert_eq!(idx.type_errors.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["Fossil", "Beast"]);
        assert_eq!(idx.type_errors[0].1, "HTTP 500");
        assert_eq!(idx.category("Map").count(), 35);
        // A document the service has not been able to renew for long is used, and named.
        let old = answer.replace(r#""type":"Map","#, r#""type":"Map","failed":503,"#);
        let idx = PriceIndex::from_pack(Game::Poe1, "Covens", old.as_bytes()).unwrap();
        assert_eq!(idx.category("Map").count(), 35);
        assert!(idx.type_errors.contains(&("Map".into(), "HTTP 503".into())) && !idx.missing_types.contains(&"Map".into()));
        // An unreadable Currency is fatal: nothing could be converted without it.
        let broken = pack(&[("Currency", "exchange", "<html>"), ("Map", "stash", COVENS_MAP)]);
        assert!(matches!(PriceIndex::from_pack(Game::Poe1, "Covens", broken.as_bytes()), Err(NetError::Decode(_))));
    }

    #[test]
    fn private_and_unknown_leagues_are_errors_not_empty_indexes() {
        let (t, c) = client();
        let err = c.price_index(Game::Poe1, "My Friends (PL12345)", None).unwrap_err();
        assert!(matches!(&err, NetError::InvalidInput(m) if m.contains("private league")));
        assert!(t.sent().is_empty());
        // The service knows poe.ninja's leagues. One of them may have no prices yet.
        for (status, body) in [(404, r#"{"error":"poe.ninja has no league called \"Covenz\""}"#.to_owned()), (200, pack(&[("Currency", "exchange", empty_overview())]))] {
            t.push(status, &[], &body);
            let err = c.price_index(Game::Poe1, "Covenz", None).unwrap_err();
            assert!(matches!(&err, NetError::InvalidInput(m) if m.contains("no price data") && m.contains("Covenz")), "{err}");
        }
    }

    #[test]
    fn poe2_uniques_come_from_the_stash_endpoint() {
        let answer = pack(&[("Currency", "exchange", POE2_CURRENCY), ("UniqueWeapons", "stash", POE2_UNIQUES)]);
        let idx = PriceIndex::from_pack(Game::Poe2, "Forbidden Rites", answer.as_bytes()).unwrap();
        let item = |base| PricedItem { name: "Brain Rattler", type_line: base, base_type: base, frame_type: 3, identified: true, ..Default::default() };
        // The same unique on its ordinary and its runeforged base has two prices.
        let plain = idx.price_item(&item("Studded Greatclub")).unwrap();
        let forged = idx.price_item(&item("Runeforged Studded Greatclub")).unwrap();
        assert!(!plain.ambiguous && !forged.ambiguous);
        let v = plain.entry.value;
        // Divine is the document's primary; the others follow from its own rates.
        assert!(close(v.divine.unwrap(), 0.00199) && close(v.exalted.unwrap(), 0.00199 * 502.8) && close(v.chaos.unwrap(), 0.00199 * 5.18));
        assert!(forged.entry.value.divine > v.divine);
        assert_eq!((plain.entry.listing_count, plain.entry.confidence), (Some(1150), Confidence::High));
        assert_eq!(idx.price_item(&item("Studded Greatclub")).unwrap().entry.sparkline.len(), 7);
    }

    #[test]
    fn unidentified_uniques_list_what_they_can_be() {
        let mut idx = PriceIndex::new(Game::Poe2, "Forbidden Rites");
        idx.add_item_overview("UniqueWeapons", POE2_UNIQUES).unwrap();
        let names = |base| idx.uniques_on_base(base).into_iter().map(|e| e.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("studded greatclub"), vec!["Brain Rattler"], "the runeforged one is another base");
        assert!(names("").is_empty() && names("Gold Ring").is_empty());
        // An unidentified unique still has no price of its own.
        let unid = PricedItem { type_line: "Studded Greatclub", base_type: "Studded Greatclub", frame_type: 3, ..Default::default() };
        assert_eq!(idx.price_item(&unid).unwrap_err(), Unpriced::UnidentifiedUnique);
    }

    #[test]
    fn only_plain_tablets_have_a_price() {
        let json = r#"{"core":{"primary":"divine","rates":{"exalted":500.0}},"lines":[
            {"name":"Breach Tablet","baseType":"Breach Tablet","variant":"Normal","primaryValue":0.18,"listingCount":3547},
            {"name":"Breach Tablet","baseType":"Breach Tablet","variant":"Rare","primaryValue":0.07,"listingCount":10000}]}"#;
        let mut idx = PriceIndex::new(Game::Poe2, "Forbidden Rites");
        idx.add_item_overview("PrecursorTablets", json).unwrap();
        let tablet = |frame_type| PricedItem { type_line: "Breach Tablet", base_type: "Breach Tablet", frame_type, identified: true, ..Default::default() };
        let plain = idx.price_item(&tablet(0)).unwrap();
        assert!(close(plain.entry.value.exalted.unwrap(), 90.0) && !plain.ambiguous);
        // The price of the worst rare tablet is not the price of this one.
        assert_eq!(idx.price_item(&tablet(2)).unwrap_err(), Unpriced::RolledTablet);
        assert_eq!(idx.price_item(&tablet(1)).unwrap_err(), Unpriced::RolledTablet);
        let robe = PricedItem { name: "Dread Shell", type_line: "Simple Robe", base_type: "Simple Robe", frame_type: 2, identified: true, ..Default::default() };
        assert_eq!(idx.price_item(&robe).unwrap_err(), Unpriced::RareGear);
    }

    #[test]
    fn uncut_gems_are_priced_by_level() {
        let json = r#"{"core":{"items":[{"id":"divine","name":"Divine Orb"},{"id":"exalted","name":"Exalted Orb"}],"rates":{"exalted":70.0},"primary":"divine"},
            "items":[{"id":"uncut-spirit-gem-16","name":"Uncut Spirit Gem (Level 16)","category":"UncutGems"},{"id":"uncut-spirit-gem-18","name":"Uncut Spirit Gem (Level 18)","category":"UncutGems"}],
            "lines":[{"id":"uncut-spirit-gem-16","primaryValue":0.1},{"id":"uncut-spirit-gem-18","primaryValue":0.5}]}"#;
        let mut idx = PriceIndex::new(Game::Poe2, "Standard");
        assert_eq!(idx.add_exchange_overview("UncutGems", json).unwrap(), 2);
        // The type line of an uncut gem is its poe.ninja name, level included.
        let gem = PricedItem { type_line: "Uncut Spirit Gem (Level 16)", base_type: "Uncut Spirit Gem (Level 16)", frame_type: 5, identified: true, ..Default::default() };
        let m = idx.price_item(&gem).unwrap();
        assert!(close(m.entry.value.exalted.unwrap(), 7.0) && m.entry.trade_id.as_deref() == Some("uncut-spirit-gem-16"));
    }

    #[test]
    fn a_five_link_without_its_own_line_is_priced_unlinked() {
        let json = r#"{"lines":[
            {"name":"Tabula Rasa","baseType":"Simple Robe","itemClass":3,"chaosValue":10.0,"listingCount":50},
            {"name":"Tabula Rasa","baseType":"Simple Robe","links":6,"itemClass":3,"chaosValue":40.0,"listingCount":900}]}"#;
        let mut idx = PriceIndex::new(Game::Poe1, "Standard");
        idx.add_item_overview("UniqueArmour", json).unwrap();
        let robe = |links: Option<u8>| {
            let mut it = item("Tabula Rasa", "Simple Robe", 3);
            it.hints.links = links;
            idx.price_item(&it).unwrap().entry.value.chaos.unwrap()
        };
        assert_eq!(robe(Some(6)), 40.0);
        assert_eq!(robe(Some(5)), 10.0);
        assert_eq!(robe(None), 10.0);
    }

    #[test]
    fn a_transfigured_gem_is_not_priced_as_its_base() {
        let mut idx = PriceIndex::new(Game::Poe1, "Covens");
        idx.add_item_overview("SkillGem", GEMS_TRANSFIGURED).unwrap();
        let gem = |full: &str, base: &str, level: u32, quality: u32, corrupted: bool| {
            let hints = LookupHints { gem_level: Some(level), gem_quality: Some(quality), corrupted: Some(corrupted), ..Default::default() };
            let it = PricedItem { name: "", type_line: full, base_type: base, frame_type: 4, identified: true, hints };
            idx.price_item(&it).map(|m| (m.entry.name.clone(), m.entry.value.chaos.unwrap()))
        };
        assert_eq!(gem("Kinetic Blast of Clustering", "Kinetic Blast", 1, 0, false), Ok(("Kinetic Blast of Clustering".into(), 400.0)));
        assert_eq!(gem("Kinetic Blast", "Kinetic Blast", 1, 0, false), Ok(("Kinetic Blast".into(), 0.93)));
        assert_eq!(gem("Spectral Throw of Trarthus", "Spectral Throw", 20, 20, true).unwrap().1, 45.0);
        // A Vaal gem is called by its plain name in an item text; its transfigured version has
        // both names on poe.ninja.
        assert_eq!(gem("Vaal Ice Nova", "Vaal Ice Nova", 1, 0, true).unwrap(), ("Vaal Ice Nova".into(), 1.0));
        assert_eq!(gem("Ice Nova", "Vaal Ice Nova", 1, 0, true).unwrap(), ("Vaal Ice Nova".into(), 1.0));
        assert_eq!(gem("Ice Nova of Frostbolts", "Vaal Ice Nova", 20, 20, true).unwrap(), ("Vaal Ice Nova (Ice Nova of Frostbolts)".into(), 300.0));
        // One that is not listed has no price; that of the ordinary gem would be a wrong one.
        assert_eq!(gem("Kinetic Blast of Nowhere", "Kinetic Blast", 1, 0, false), Err(Unpriced::UnknownGem));
        // Without quality it is the line without quality, however many more of the other there are.
        assert_eq!(gem("Melee Physical Damage Support", "Melee Physical Damage Support", 21, 0, true).unwrap().1, 10.0);
        assert_eq!(gem("Melee Physical Damage Support", "Melee Physical Damage Support", 21, 20, true).unwrap().1, 1755.0);
    }

    #[test]
    fn foulborn_uniques_and_uniques_that_differ_in_one_modifier() {
        let mut idx = covens_index();
        idx.add_item_overview("UniqueArmour", ARMOUR_FOULBORN).unwrap();
        let (level, free) = ("+1 to Level of Socketed Gems", "Ignore Attribute Requirements of Socketed Gems");
        let squire = |foulborn: bool, mods: &[&str]| {
            let mut it = item("The Squire", "Elegant Round Shield", 3);
            it.hints.foulborn = foulborn;
            it.hints.mod_lines = lines(mods);
            idx.price_item(&it).map(|m| (m.entry.variant.clone(), m.entry.value.chaos.unwrap()))
        };
        assert_eq!(squire(false, &["Has 3 Sockets"]), Ok((None, 1254.0)));
        assert_eq!(squire(true, &["Has 3 Sockets", level, free]), Ok((Some("Gem Level, No Requirements".into()), 331_770.0)));
        assert_eq!(squire(true, &["Has 3 Sockets", level]), Ok((Some("Gem Level".into()), 105_093.0)));
        assert_eq!(squire(true, &["Has 3 Sockets", free]), Ok((Some("No Requirements".into()), 40_112.0)));

        // Grand Spectrum: one modifier is all that tells the variants apart.
        let spectrum = |base: &'static str, line: &str| {
            let mut it = item("Grand Spectrum", base, 3);
            it.hints.mod_lines = lines(&[line]);
            idx.price_item(&it).map(|m| (m.entry.variant.clone(), m.entry.value.chaos.unwrap(), m.entry.mods_vary))
        };
        assert_eq!(spectrum("Cobalt Jewel", "+1 to Minimum Power Charges per Grand Spectrum"), Ok((Some("Power".into()), 9263.0, false)));
        assert_eq!(spectrum("Viridian Jewel", "12% chance to Avoid Elemental Ailments per Grand Spectrum"), Ok((Some("Avoid Elemental Ailments".into()), 20.0, false)));
        // Only a foil one is listed with this modifier: what comes back is the line for any
        // Crimson one, and it says that its modifiers differ.
        assert_eq!(spectrum("Crimson Jewel", "+1 to Minimum Endurance Charges per Grand Spectrum"), Ok((None, 155.1, true)));
        // So do uniques that have one line for every mix of modifiers; an old version of a
        // unique that "sells for much more to vendors" is not one of those.
        let vary = |name: &str| idx.lookup_all(name).iter().all(|e| e.mods_vary);
        assert!(vary("The Dark Monarch") && vary("Watcher's Eye"));
        assert!(!idx.lookup_all("Shavronne's Wrappings").iter().any(|e| e.mods_vary) && !vary("Mageblood"));
    }

    #[test]
    fn a_map_held_by_a_conqueror_or_guardian_has_its_own_price() {
        let idx = covens_index();
        let map = |base: &'static str, tier: u32, line: &str| {
            let mut it = item("Blood Bearings", base, 2);
            it.hints.map_tier = Some(tier);
            it.hints.mod_lines = lines(&[line, "41% more Monster Life"]);
            idx.price_item(&it).map(|m| (m.entry.name.clone(), m.entry.value.chaos.unwrap()))
        };
        assert_eq!(map("Map", 16, "23% increased number of Rare Monsters"), Ok(("Map (Tier 16)".into(), 3.0)));
        for who in ["Baran", "Veritania", "Al-Hezmin", "Drox"] {
            assert_eq!(map("Map", 16, &format!("Map contains {who}'s Citadel")), Ok((format!("{who} Map (Tier 16)"), 30.0)));
        }
        for who in ["The Enslaver", "The Eradicator", "The Constrictor", "The Purifier"] {
            assert_eq!(map("Map", 16, &format!("Map is occupied by {who}")), Ok((format!("{who} Map (Tier 16)"), 8.0)));
        }
        // Not listed at this tier: no price, rather than that of a plain map.
        assert_eq!(map("Map", 14, "Map contains Drox's Citadel"), Err(Unpriced::UnknownMap));
    }

    #[test]
    fn changes_are_converted_into_the_currency_they_are_shown_in() {
        let mut idx = PriceIndex::new(Game::Poe2, "Conquerors of Wraeclast");
        idx.add_exchange_overview("Currency", CONQUERORS_CURRENCY).unwrap();
        let change = |id: &str, to: &str| {
            let e = idx.category("Currency").find(|e| e.trade_id.as_deref() == Some(id)).unwrap();
            idx.trend_in(e, to).map(|t| t.change.round())
        };
        // Measured in divines, both fell; but exalted fell far more than chaos did.
        assert_eq!((change("exalted", "divine"), change("chaos", "divine")), (Some(-83.0), Some(-44.0)));
        assert_eq!(change("chaos", "exalted"), Some(224.0), "0.5617 / 0.1732");
        // Traded for chaos: through chaos and divine to exalted.
        assert_eq!((change("perfect-regal-orb", "chaos"), change("perfect-regal-orb", "exalted")), (Some(-10.0), Some(191.0)));
        assert_eq!((change("exalted", "exalted"), change("divine", "divine")), (Some(0.0), Some(0.0)), "a currency does not move against itself");
        // A series that starts later than the league is compared with the other currency's
        // price on that day, not with its price on the first.
        let mirror = idx.category("Currency").find(|e| e.trade_id.as_deref() == Some("mirror")).unwrap();
        assert_eq!(mirror.sparkline.iter().flatten().count(), 4);
        let t = idx.trend_in(mirror, "exalted").unwrap();
        assert_eq!(t.points.len(), 4);
        assert!(t.points[0] == 0.0 && close(t.change, (5.54 * 0.5067 / 0.1732 - 1.0) * 100.0), "{t:?}");
        assert_eq!(idx.trend_in(mirror, "no-such-coin"), None);

        // PoE1: whole weeks, measured against the day before them.
        let idx = covens_index();
        let divine = idx.lookup("Divine Orb", None, &LookupHints::default()).unwrap();
        assert!(close(idx.trend_in(divine, "chaos").unwrap().change, divine.change_7d.unwrap()));
        // Items are measured in chaos there.
        let belt = idx.lookup("Headhunter", None, &LookupHints::default()).unwrap();
        assert_eq!(belt.trend_currency, "chaos");
        assert!(close(idx.trend_in(belt, "chaos").unwrap().change, belt.change_7d.unwrap()));
        let (b, d) = (1.0 + belt.change_7d.unwrap() / 100.0, 1.0 + divine.change_7d.unwrap() / 100.0);
        assert!((1.0 + idx.trend_in(belt, "divine").unwrap().change / 100.0 - b / d).abs() < 1e-3);
    }

    #[test]
    fn forgemarks_have_prices() {
        let mut idx = PriceIndex::new(Game::Poe2, "Conquerors of Wraeclast");
        assert_eq!(idx.add_exchange_overview("Forgemarks", POE2_FORGEMARKS).unwrap(), 17);
        assert!(idx.price_item(&item("", "Bloodvial of Komaki", 5)).is_ok());
    }
}
