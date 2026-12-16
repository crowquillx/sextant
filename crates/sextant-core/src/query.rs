//! Editable price-check query and its serialisation to the official trade API.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Game;
use crate::data::{GameData, ItemEntry, StatEntry};
use crate::filters::{FilterDef, FilterOption, FilterSchema, FilterValue, SocketFilter, TradeFilter, num_json};
use crate::item::{DpsSummary, Influence, ModKind, Modifier, ParsedItem, Rarity, RollRange};
use crate::stats::StatMatch;
use crate::versions::{self, Says};

/// Preset used to pre-select filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Profile {
    /// Sensible automatic selection: pseudo totals, DPS / defences, notable modifiers.
    QuickPrice,
    /// Every modifier with tight ranges.
    ExactMatch,
    /// Fewer filters at roughly 90% of the item's values.
    Broad,
    /// Base type, item level, influence, quality and sockets; no explicit modifiers.
    CraftingBase,
}

impl Profile {
    /// Every profile, in display order.
    pub const ALL: [Profile; 4] = [Profile::QuickPrice, Profile::ExactMatch, Profile::Broad, Profile::CraftingBase];

    /// Display label.
    pub fn label(self) -> &'static str {
        match self {
            Profile::QuickPrice => "Quick Price",
            Profile::ExactMatch => "Exact Match",
            Profile::Broad => "Broad",
            Profile::CraftingBase => "Crafting Base",
        }
    }
}

/// What kind of item a check is about, for picking the profile it starts with. An item can be
/// several kinds at once (a corrupted unique); [`CheckKind::of`] lists them most specific first,
/// and the first one with a profile of its own decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CheckKind {
    /// A foil unique (PoE1 relic).
    Relic,
    Unique,
    /// A map or waystone that is not unique.
    Map,
    Gem,
    /// Normal, magic or rare equipment that can no longer be changed: corrupted or mirrored.
    Unmodifiable,
    /// Normal (white) equipment: worth its base type, item level and sockets.
    Base,
    /// Magic equipment.
    Magic,
    /// Rare equipment.
    Rare,
}

impl CheckKind {
    /// Every kind, in the order they take precedence.
    pub const ALL: [CheckKind; 8] = [CheckKind::Relic, CheckKind::Unique, CheckKind::Map, CheckKind::Gem, CheckKind::Unmodifiable, CheckKind::Base, CheckKind::Magic, CheckKind::Rare];

    /// The key of the kind in the configuration.
    pub fn id(self) -> &'static str {
        match self {
            CheckKind::Relic => "relic",
            CheckKind::Unique => "unique",
            CheckKind::Map => "map",
            CheckKind::Gem => "gem",
            CheckKind::Unmodifiable => "unmodifiable",
            CheckKind::Base => "base",
            CheckKind::Magic => "magic",
            CheckKind::Rare => "rare",
        }
    }

    /// Display label.
    pub fn label(self) -> &'static str {
        match self {
            CheckKind::Relic => "Foil uniques",
            CheckKind::Unique => "Uniques",
            CheckKind::Map => "Maps and waystones",
            CheckKind::Gem => "Gems",
            CheckKind::Unmodifiable => "Corrupted or mirrored gear",
            CheckKind::Base => "White bases",
            CheckKind::Magic => "Magic gear",
            CheckKind::Rare => "Rare gear",
        }
    }

    /// Every kind `item` is, most specific first. Only normal equipment counts as a base: a rare
    /// is priced by its modifiers however plain its base is.
    pub fn of(item: &ParsedItem) -> Vec<CheckKind> {
        let cat = item.category.as_deref().unwrap_or("");
        let map = item.map.is_some() || cat == "map" || cat.starts_with("map.");
        let equipment = !map && ["weapon", "armour", "accessory", "jewel", "flask"].iter().any(|c| cat.starts_with(c));
        let fl = &item.flags;
        let mut out = Vec::new();
        if item.rarity == Rarity::Unique {
            if fl.relic {
                out.push(CheckKind::Relic);
            }
            out.push(CheckKind::Unique);
        }
        if map && item.rarity != Rarity::Unique {
            out.push(CheckKind::Map);
        }
        if item.rarity == Rarity::Gem || item.gem.is_some() {
            out.push(CheckKind::Gem);
        }
        if equipment && matches!(item.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) {
            if fl.corrupted || fl.mirrored {
                out.push(CheckKind::Unmodifiable);
            }
            out.push(match item.rarity {
                Rarity::Normal => CheckKind::Base,
                Rarity::Magic => CheckKind::Magic,
                _ => CheckKind::Rare,
            });
        }
        out
    }
}

/// Listing status filter (`status.option`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListingStatus {
    /// Instant buyout and in-person trades from online sellers (`available`).
    Available,
    /// Instant buyout only (`securable`).
    Securable,
    /// In-person trade, seller online in the league (`onlineleague`).
    OnlineLeague,
    /// In-person trade, seller online (`online`).
    Online,
    /// Any listing, including offline sellers.
    Any,
}

impl ListingStatus {
    /// Every status the API offers, in the site's order.
    pub const ALL: [ListingStatus; 5] =
        [ListingStatus::Available, ListingStatus::Securable, ListingStatus::OnlineLeague, ListingStatus::Online, ListingStatus::Any];

    /// Display label, as on the trade site.
    pub fn label(self) -> &'static str {
        match self {
            ListingStatus::Available => "Instant Buyout and In Person",
            ListingStatus::Securable => "Instant Buyout",
            ListingStatus::OnlineLeague => "In Person (Online in League)",
            ListingStatus::Online => "In Person (Online)",
            ListingStatus::Any => "Any",
        }
    }

    /// Parses an API option id.
    pub fn from_option(option: &str) -> Option<ListingStatus> {
        ListingStatus::ALL.into_iter().find(|s| s.option() == option)
    }

    /// Option id used by the API.
    pub fn option(self) -> &'static str {
        match self {
            ListingStatus::Available => "available",
            ListingStatus::Securable => "securable",
            ListingStatus::OnlineLeague => "onlineleague",
            ListingStatus::Online => "online",
            ListingStatus::Any => "any",
        }
    }
}

/// Listing age filter (`trade_filters.indexed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListedWithin {
    Hour1,
    Hours3,
    Hours12,
    Day1,
    Days3,
    Week1,
    Weeks2,
    Month1,
    Months2,
}

impl ListedWithin {
    /// Every option the API offers, shortest first.
    pub const ALL: [ListedWithin; 9] = [
        ListedWithin::Hour1,
        ListedWithin::Hours3,
        ListedWithin::Hours12,
        ListedWithin::Day1,
        ListedWithin::Days3,
        ListedWithin::Week1,
        ListedWithin::Weeks2,
        ListedWithin::Month1,
        ListedWithin::Months2,
    ];

    /// Display label, as on the trade site.
    pub fn label(self) -> &'static str {
        match self {
            ListedWithin::Hour1 => "Up to an Hour Ago",
            ListedWithin::Hours3 => "Up to 3 Hours Ago",
            ListedWithin::Hours12 => "Up to 12 Hours Ago",
            ListedWithin::Day1 => "Up to a Day Ago",
            ListedWithin::Days3 => "Up to 3 Days Ago",
            ListedWithin::Week1 => "Up to a Week Ago",
            ListedWithin::Weeks2 => "Up to 2 Weeks Ago",
            ListedWithin::Month1 => "Up to 1 Month Ago",
            ListedWithin::Months2 => "Up to 2 Months Ago",
        }
    }

    /// Parses an API option id.
    pub fn from_option(option: &str) -> Option<ListedWithin> {
        ListedWithin::ALL.into_iter().find(|s| s.option() == option)
    }

    /// Option id used by the API.
    pub fn option(self) -> &'static str {
        match self {
            ListedWithin::Hour1 => "1hour",
            ListedWithin::Hours3 => "3hours",
            ListedWithin::Hours12 => "12hours",
            ListedWithin::Day1 => "1day",
            ListedWithin::Days3 => "3days",
            ListedWithin::Week1 => "1week",
            ListedWithin::Weeks2 => "2weeks",
            ListedWithin::Month1 => "1month",
            ListedWithin::Months2 => "2months",
        }
    }
}

/// User preferences applied to every suggested query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryDefaults {
    pub status: ListingStatus,
    pub listed_within: Option<ListedWithin>,
    /// Buyout currency option (`chaos`, `divine`, `chaos_divine`, `exalted`...). `None` = any.
    pub price_currency: Option<String>,
    pub collapse_by_account: bool,
    /// Fraction of the rolled value used as minimum by Quick Price (1.0 = the roll itself).
    pub quick_min_fraction: f64,
    /// Fraction of the rolled value used as minimum by Broad.
    pub broad_min_fraction: f64,
    /// Exact Match also sets the maximum to the rolled value.
    pub exact_sets_max: bool,
    /// Currencies offered in bulk exchange queries. Empty = the game's usual ones.
    pub exchange_have: Vec<String>,
}

impl Default for QueryDefaults {
    fn default() -> Self {
        QueryDefaults {
            status: ListingStatus::Online,
            listed_within: None,
            price_currency: None,
            collapse_by_account: false,
            quick_min_fraction: 1.0,
            broad_min_fraction: 0.9,
            exact_sets_max: true,
            exchange_have: Vec::new(),
        }
    }
}

/// A numeric min/max filter.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RangeFilter {
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl RangeFilter {
    /// Enabled filter with a minimum.
    pub fn at_least(min: f64) -> Self {
        RangeFilter { enabled: true, min: Some(min), max: None }
    }

    /// Filter with a minimum and an explicit enabled state.
    pub fn min_if(min: Option<f64>, enabled: bool) -> Self {
        RangeFilter { enabled: enabled && min.is_some(), min, max: None }
    }

    /// Enabled filter matching exactly one value.
    pub fn exactly(v: f64) -> Self {
        RangeFilter { enabled: true, min: Some(v), max: Some(v) }
    }

    fn json(&self) -> Option<Value> {
        if !self.enabled || (self.min.is_none() && self.max.is_none()) {
            return None;
        }
        let mut m = Map::new();
        if let Some(v) = self.min {
            m.insert("min".into(), num_json(v));
        }
        if let Some(v) = self.max {
            m.insert("max".into(), num_json(v));
        }
        Some(Value::Object(m))
    }
}

/// Where a stat filter comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatSource {
    /// Index into `ParsedItem::modifiers`.
    Modifier(usize),
    /// A pseudo total; index into `ParsedItem::pseudos`.
    Pseudo(usize),
    /// A PoE1 influence expressed as a pseudo stat.
    Influence(Influence),
    /// Added by the user; the item does not have this stat.
    Custom,
}

/// How the stats of one group combine (`query.stats[].type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StatGroupKind {
    /// Every stat must match (`and`).
    And,
    /// No stat may match (`not`).
    Not,
    /// At least `min` / at most `max` of the stats must match (`count`).
    Count,
    /// Each stat's bounds only apply when the item has that stat (`if`).
    If,
    /// Sum of `value * weight` over the stats must lie within `min`..`max` (`weight`).
    WeightedSum,
    /// Weighted sum, second version of the site (`weight2`).
    WeightedSumV2,
}

impl StatGroupKind {
    /// Every group type the API supports.
    pub const ALL: [StatGroupKind; 6] =
        [StatGroupKind::And, StatGroupKind::Not, StatGroupKind::Count, StatGroupKind::If, StatGroupKind::WeightedSum, StatGroupKind::WeightedSumV2];

    /// `type` value used by the API.
    pub fn api_type(self) -> &'static str {
        match self {
            StatGroupKind::And => "and",
            StatGroupKind::Not => "not",
            StatGroupKind::Count => "count",
            StatGroupKind::If => "if",
            StatGroupKind::WeightedSum => "weight",
            StatGroupKind::WeightedSumV2 => "weight2",
        }
    }

    /// Display label, as on the trade site.
    pub fn label(self) -> &'static str {
        match self {
            StatGroupKind::And => "And",
            StatGroupKind::Not => "Not",
            StatGroupKind::Count => "Count",
            StatGroupKind::If => "If",
            StatGroupKind::WeightedSum => "Weighted Sum",
            StatGroupKind::WeightedSumV2 => "Weighted Sum v2",
        }
    }

    /// True when the group itself takes a `min` / `max` value.
    pub fn has_value(self) -> bool {
        matches!(self, StatGroupKind::Count | StatGroupKind::WeightedSum | StatGroupKind::WeightedSumV2)
    }

    /// True when each stat of the group takes a weight.
    pub fn weighted(self) -> bool {
        matches!(self, StatGroupKind::WeightedSum | StatGroupKind::WeightedSumV2)
    }
}

/// One stat group of a query. Stats point at their group through [`StatFilter::group`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatGroup {
    pub kind: StatGroupKind,
    /// Group value for count and weighted-sum groups.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// A disabled group is sent with `"disabled": true`, which the site ignores but keeps in the search link.
    pub enabled: bool,
}

impl StatGroup {
    /// An enabled group of `kind` without a value.
    pub fn new(kind: StatGroupKind) -> Self {
        StatGroup { kind, min: None, max: None, enabled: true }
    }
}

/// One stat filter of the query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatFilter {
    /// Trade stat id.
    pub id: String,
    /// Other ids with the same text; when non-empty the search accepts any of them.
    pub alt_ids: Vec<String>,
    /// Trade text with `#` placeholders, for display.
    pub text: String,
    pub source: StatSource,
    /// Modifier kind, for display (`None` for pseudo stats).
    pub kind: Option<ModKind>,
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Option id for option-type stats.
    pub option: Option<i64>,
    /// The item's own value, so the UI can offer "reset".
    pub value: Option<f64>,
    /// False for a modifier the stats document does not know: it is listed so nothing vanishes
    /// silently, but it has no trade id and is never sent.
    pub searchable: bool,
    /// Index into [`PriceQuery::stat_groups`]; 0 is the default "and" group.
    pub group: usize,
    /// Weight inside a weighted-sum group (1 when unset).
    pub weight: Option<f64>,
    /// Range the item's `value` could have rolled in, from the advanced copy format.
    pub roll: Option<RollRange>,
    /// Every placeholder value of the item's modifier, in order (two entries for `Adds # to #`).
    pub values: Vec<f64>,
    /// Roll range of each entry of `values`, when known.
    pub ranges: Vec<Option<RollRange>>,
    /// Modifier tier from the advanced copy format (1 is best).
    pub tier: Option<u32>,
}

impl StatFilter {
    /// A disabled, searchable filter on `entry` with no bounds, as a starting point.
    pub fn from_entry(entry: &StatEntry) -> Self {
        StatFilter {
            id: entry.id.clone(),
            alt_ids: Vec::new(),
            text: entry.text.clone(),
            source: StatSource::Custom,
            kind: None,
            enabled: false,
            min: None,
            max: None,
            option: entry.option,
            value: None,
            searchable: true,
            group: 0,
            weight: None,
            roll: None,
            values: Vec::new(),
            ranges: Vec::new(),
            tier: None,
        }
    }
}

/// Buyout price filter.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PriceFilter {
    /// Currency option id; `None` = any currency.
    pub currency: Option<String>,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Every non-stat filter. Tri-state booleans use `None` for "any".
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MiscFilters {
    /// Trade category option id (`armour.chest`...).
    pub category: Option<String>,
    /// Send the category filter.
    pub use_category: bool,
    /// Rarity option: `normal`, `magic`, `rare`, `unique`, `nonunique`.
    pub rarity: Option<String>,
    pub item_level: RangeFilter,
    pub quality: RangeFilter,
    /// PoE1 largest link group.
    pub links: RangeFilter,
    /// PoE1 socket count.
    pub sockets: RangeFilter,
    /// PoE2 rune (augment) sockets.
    pub rune_sockets: RangeFilter,
    pub gem_level: RangeFilter,
    /// PoE2 gem support sockets.
    pub gem_sockets: RangeFilter,
    pub map_tier: RangeFilter,
    pub area_level: RangeFilter,
    pub stack_size: RangeFilter,
    /// Total weapon DPS.
    pub dps: RangeFilter,
    pub pdps: RangeFilter,
    pub edps: RangeFilter,
    pub attacks_per_second: RangeFilter,
    pub crit_chance: RangeFilter,
    pub armour: RangeFilter,
    pub evasion: RangeFilter,
    pub energy_shield: RangeFilter,
    pub ward: RangeFilter,
    pub block: RangeFilter,
    /// PoE2 spirit.
    pub spirit: RangeFilter,
    pub corrupted: Option<bool>,
    pub mirrored: Option<bool>,
    pub identified: Option<bool>,
    pub fractured: Option<bool>,
    /// PoE1 only.
    pub synthesised: Option<bool>,
    /// PoE1 only.
    pub split: Option<bool>,
    pub veiled: Option<bool>,
    /// PoE2 only.
    pub sanctified: Option<bool>,
    /// PoE1 Foulborn uniques (`mutated`).
    pub foulborn: Option<bool>,
    /// PoE1 Searing Exarch item.
    pub searing_exarch: Option<bool>,
    /// PoE1 Eater of Worlds item.
    pub eater_of_worlds: Option<bool>,
    /// PoE1 transfigured gem.
    pub gem_transfigured: Option<bool>,
    /// PoE1 blighted map.
    pub map_blighted: Option<bool>,
    /// PoE1 blight-ravaged map.
    pub map_blight_ravaged: Option<bool>,
    pub listed_within: Option<ListedWithin>,
    pub price: PriceFilter,
    pub collapse_by_account: bool,
    /// `Some(true)` only finds twice-corrupted items, `Some(false)` excludes them.
    pub twice_corrupted: Option<bool>,
    /// Only listings of this seller account.
    pub account: Option<String>,
    /// Sale type option id: `any`, `priced_with_info`, `unpriced`. `None` = buyout or fixed price (the API default).
    pub sale_type: Option<String>,
    /// Gold fee of instant-buyout listings.
    pub gold_fee: RangeFilter,
    /// Every other filter of the schema, addressed by group and filter id. [`PriceQuery::suggest`] fills
    /// this with what the item provides (requirements, socket colours, map and heist properties,
    /// ultimatum, sanctum...); the UI can add any [`FilterDef`] of the [`FilterSchema`] with
    /// [`PriceQuery::set_filter`]. An enabled entry is merged over the typed fields above.
    pub extra: Vec<TradeFilter>,
}

impl MiscFilters {
    /// Every numeric filter, in a fixed order (see [`MiscFilters::ranges_mut`]).
    pub fn ranges(&self) -> [RangeFilter; 22] {
        [
            self.item_level, self.quality, self.links, self.sockets, self.rune_sockets, self.gem_level, self.gem_sockets, self.map_tier, self.area_level, self.stack_size, self.dps,
            self.pdps, self.edps, self.attacks_per_second, self.crit_chance, self.armour, self.evasion, self.energy_shield, self.ward, self.block, self.spirit, self.gold_fee,
        ]
    }

    /// Every numeric filter, in the order of [`MiscFilters::ranges`].
    pub fn ranges_mut(&mut self) -> [&mut RangeFilter; 22] {
        [
            &mut self.item_level, &mut self.quality, &mut self.links, &mut self.sockets, &mut self.rune_sockets, &mut self.gem_level, &mut self.gem_sockets, &mut self.map_tier,
            &mut self.area_level, &mut self.stack_size, &mut self.dps, &mut self.pdps, &mut self.edps, &mut self.attacks_per_second, &mut self.crit_chance, &mut self.armour,
            &mut self.evasion, &mut self.energy_shield, &mut self.ward, &mut self.block, &mut self.spirit, &mut self.gold_fee,
        ]
    }
}

/// Bulk exchange query (currency, fragments, stackables).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExchangeQuery {
    /// Exchange ids the buyer pays with.
    pub have: Vec<String>,
    /// Exchange ids the buyer wants.
    pub want: Vec<String>,
    /// Minimum stock the seller must hold.
    pub minimum: Option<u32>,
    /// How many the buyer wants. Not sent to the API: it sets `minimum` through
    /// [`ExchangeQuery::want_quantity`] and is what [`exchange_lots`] scales an offer to.
    pub quantity: Option<u32>,
    /// Also return offers whose stock cannot fill one whole lot (`"fulfillable": null`).
    pub include_unfulfillable: bool,
    /// One offer per seller account (`"collapse": true`).
    pub collapse_by_account: bool,
}

impl ExchangeQuery {
    /// A query paying with `have` for `want`.
    pub fn new(have: Vec<String>, want: Vec<String>) -> Self {
        ExchangeQuery { have, want, minimum: None, quantity: None, include_unfulfillable: false, collapse_by_account: false }
    }

    /// Sets the wanted quantity and asks the API for sellers holding at least that much.
    pub fn want_quantity(&mut self, quantity: Option<u32>) {
        self.quantity = quantity.filter(|q| *q > 0);
        self.minimum = self.quantity;
    }
}

/// How one bulk-exchange offer fills a wanted quantity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExchangeLots {
    /// Whole lots to buy.
    pub lots: u32,
    /// What the buyer receives: `lots * item_amount`.
    pub receive: f64,
    /// What the buyer pays: `lots * pay_amount`.
    pub pay: f64,
    /// Price of one wanted item in the pay currency.
    pub unit_price: f64,
    /// False when the seller's stock covers less than the wanted quantity; `lots` is then what the stock allows.
    pub covers_wanted: bool,
}

/// Scales a bulk-exchange offer to a wanted quantity.
///
/// An offer sells `item_amount` of the wanted item for `pay_amount` of the pay currency per lot, and
/// only whole lots can be traded. `wanted` is rounded up to whole lots and capped by `stock`.
/// `None` when the offer is malformed (non-positive amounts) or the stock is below one lot.
pub fn exchange_lots(item_amount: f64, pay_amount: f64, stock: f64, wanted: f64) -> Option<ExchangeLots> {
    if !(item_amount > 0.0 && pay_amount > 0.0) {
        return None;
    }
    let available = (stock / item_amount).floor();
    if available < 1.0 {
        return None;
    }
    let needed = (wanted.max(1.0) / item_amount).ceil();
    let lots = needed.min(available);
    Some(ExchangeLots {
        lots: lots as u32,
        receive: lots * item_amount,
        pay: lots * pay_amount,
        unit_price: pay_amount / item_amount,
        covers_wanted: available >= needed,
    })
}

/// Why a free-text bulk exchange request could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExchangeError {
    /// Nothing was entered for the wanted item.
    NothingWanted,
    /// The text names nothing the bulk exchange lists.
    Unknown(String),
    /// The same item on both sides.
    SameItem(String),
}

impl std::fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExchangeError::NothingWanted => f.write_str("Enter what you want to buy on the bulk exchange."),
            ExchangeError::Unknown(text) => write!(f, "“{text}” is not something the bulk exchange knows. Use the name shown in game."),
            ExchangeError::SameItem(text) => write!(f, "{text} cannot be paid for with itself."),
        }
    }
}

impl std::error::Error for ExchangeError {}

/// The currencies prices are usually quoted in for a game, most common first.
pub fn default_exchange_have(game: Game) -> Vec<String> {
    let ids: &[&str] = match game {
        Game::Poe1 => &["chaos", "divine"],
        Game::Poe2 => &["exalted", "divine", "chaos"],
    };
    ids.iter().map(|s| s.to_string()).collect()
}

/// Builds a bulk exchange query from what the user typed: names as shown in game, or exchange ids.
/// `have` may list several currencies separated by commas; empty means the game's usual currencies.
pub fn resolve_exchange(data: &GameData, have: &str, want: &str) -> Result<ExchangeQuery, ExchangeError> {
    let resolve = |text: &str| -> Result<String, ExchangeError> {
        let text = text.trim();
        data.static_by_id(&text.to_lowercase())
            .or_else(|| data.static_by_name(text))
            .map(|e| e.id.clone())
            .ok_or_else(|| ExchangeError::Unknown(text.to_string()))
    };
    let known = |text: &str| data.static_by_id(&text.to_lowercase()).is_some() || data.static_by_name(text).is_some();
    // Names are separated by commas, but some hold one ("Farrul, First of the Plains"): the
    // longest run of pieces that names something is taken as one name.
    let split = |text: &str| -> Vec<String> {
        let pieces: Vec<&str> = text.split(',').map(str::trim).filter(|t| !t.is_empty()).collect();
        let mut out = Vec::new();
        let mut i = 0;
        while i < pieces.len() {
            let end = (i + 2..=pieces.len()).rev().find(|&j| known(&pieces[i..j].join(", "))).unwrap_or(i + 1);
            out.push(pieces[i..end].join(", "));
            i = end;
        }
        out
    };
    let wants = split(want);
    if wants.is_empty() {
        return Err(ExchangeError::NothingWanted);
    }
    let want_ids = wants.iter().map(|w| resolve(w)).collect::<Result<Vec<_>, _>>()?;
    let haves = split(have);
    let have_ids = if haves.is_empty() {
        let mut ids = default_exchange_have(data.game);
        ids.retain(|h| !want_ids.contains(h));
        ids
    } else {
        let ids = haves.iter().map(|h| resolve(h)).collect::<Result<Vec<_>, _>>()?;
        if let Some(same) = ids.iter().find(|h| want_ids.contains(h)) {
            let name = data.static_by_id(same).map(|e| e.text.clone()).unwrap_or_else(|| same.clone());
            return Err(ExchangeError::SameItem(name));
        }
        ids
    };
    Ok(ExchangeQuery::new(have_ids, want_ids))
}

/// [`resolve_exchange`] where an empty `have` means the user's own `usual` currencies (those
/// the game knows and that are not being bought), and the game's usual ones without any.
pub fn resolve_exchange_paying(data: &GameData, have: &str, want: &str, usual: &[String]) -> Result<ExchangeQuery, ExchangeError> {
    let mut ex = resolve_exchange(data, have, want)?;
    if have.trim().is_empty() {
        let mine: Vec<String> = usual.iter().filter(|h| !ex.want.contains(h) && data.static_by_id(h).is_some()).cloned().collect();
        if !mine.is_empty() {
            ex.have = mine;
        }
    }
    Ok(ex)
}

/// Buyout currency choices: the options of the `price` filter first (they include the combined
/// "chaos or divine" style entries), then every other currency of the static document.
///
/// The schema's own options are what the site's dropdown offers. The API has also accepted other
/// exchange ids as the price option, which is why the rest of the currency group is appended; treat
/// those as best effort.
pub fn price_currency_options(schema: &FilterSchema, data: &GameData) -> Vec<FilterOption> {
    let mut out: Vec<FilterOption> = schema.price_options().to_vec();
    for entry in data.statics.iter().filter(|s| s.group == "Currency") {
        if !out.iter().any(|o| o.id.as_deref() == Some(entry.id.as_str())) {
            out.push(FilterOption { id: Some(entry.id.clone()), text: entry.text.clone() });
        }
    }
    out
}

/// An editable price-check query. Plain data: the UI flips `enabled` flags and edits bounds, then
/// calls [`PriceQuery::to_trade_json`] or [`PriceQuery::to_exchange_json`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceQuery {
    pub game: Game,
    pub profile: Profile,
    pub status: ListingStatus,
    /// Unique name.
    pub name: Option<String>,
    /// Send `name`.
    pub use_name: bool,
    /// Base type.
    pub base_type: Option<String>,
    /// Send `base_type`.
    pub use_base_type: bool,
    /// Discriminator sent along with the name (uniques) or the type.
    pub discriminator: Option<String>,
    pub stats: Vec<StatFilter>,
    /// Stat groups; index 0 is always the default "and" group. See [`StatFilter::group`].
    pub stat_groups: Vec<StatGroup>,
    pub filters: MiscFilters,
    /// Exchange id of the item when it is tradable on the bulk exchange.
    pub exchange_id: Option<String>,
    /// Bulk exchange query; `Some` when the item should be priced through the exchange.
    pub exchange: Option<ExchangeQuery>,
}

fn option_json(v: &str) -> Value {
    json!({ "option": v })
}

fn bool_json(v: bool) -> Value {
    option_json(if v { "true" } else { "false" })
}

/// Scales a rolled value into a search bound, rounding away from the roll so the item itself matches.
fn scaled(value: f64, fraction: f64) -> f64 {
    let v = value * fraction;
    if value.fract() != 0.0 || value.abs() < 5.0 {
        if fraction == 1.0 { value } else { (v * 10.0).floor() / 10.0 }
    } else {
        v.floor()
    }
}

/// Modifiers on weapons that only feed the weapon's damage per second, which the DPS filters
/// search: added damage, increased physical damage, attack speed. Critical chance and accuracy
/// are local too, but no DPS figure of the trade site counts them, so they are searched as
/// modifiers.
pub(crate) fn is_weapon_damage_mod(text: &str) -> bool {
    let t = text.to_lowercase();
    (t.starts_with("adds # to # ") && t.ends_with(" damage")) || t == "#% increased physical damage" || t.starts_with("#% increased attack speed")
}

/// A weapon's critical chance and accuracy: local, but in no damage figure.
pub(crate) fn is_weapon_hit_mod(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("critical strike chance") || t.contains("critical hit chance") || t.contains("accuracy rating")
}

/// Modifiers on armour pieces that only feed the item's own defence numbers.
pub(crate) fn is_local_defence_mod(text: &str) -> bool {
    let t = text.to_lowercase();
    let t = t.trim_start_matches('+');
    let rest = t.strip_prefix("#% increased ").or_else(|| t.strip_prefix("# to maximum ")).or_else(|| t.strip_prefix("# to "));
    rest.is_some_and(|r| {
        let mut words = r.split([' ', ',']).filter(|w| !w.is_empty()).peekable();
        words.peek().is_some() && words.all(|w| matches!(w, "armour" | "evasion" | "rating" | "energy" | "shield" | "and" | "ward" | "runic"))
    })
}

const QUICK_PSEUDOS: &[&str] = &[
    "pseudo.pseudo_total_elemental_resistance",
    "pseudo.pseudo_total_chaos_resistance",
    "pseudo.pseudo_total_life",
    "pseudo.pseudo_total_energy_shield",
];
const BROAD_PSEUDOS: &[&str] = &["pseudo.pseudo_total_resistance", "pseudo.pseudo_total_life"];

fn influence_stat_id(inf: Influence) -> Option<&'static str> {
    Some(match inf {
        Influence::Shaper => "pseudo.pseudo_has_shaper_influence",
        Influence::Elder => "pseudo.pseudo_has_elder_influence",
        Influence::Crusader => "pseudo.pseudo_has_crusader_influence",
        Influence::Hunter => "pseudo.pseudo_has_hunter_influence",
        Influence::Redeemer => "pseudo.pseudo_has_redeemer_influence",
        Influence::Warlord => "pseudo.pseudo_has_warlord_influence",
        Influence::SearingExarch | Influence::EaterOfWorlds => return None,
    })
}

/// Roll range of the search value of a stat, and of each of its values. `None` where the copied text
/// gives no range.
fn stat_roll(m: &Modifier, s: &StatMatch) -> (Option<RollRange>, Vec<Option<RollRange>>) {
    let flip = |r: RollRange| if s.inverted { RollRange { min: -r.max, max: -r.min } } else { r };
    let range = |i: usize| s.places.get(i).and_then(|&n| *m.ranges.get(n)?).map(flip);
    let ranges: Vec<Option<RollRange>> = (0..s.values.len()).map(range).collect();
    let roll = match ranges.as_slice() {
        [low, high, ..] if s.is_range() => low.zip(*high).map(|(a, b)| RollRange { min: (a.min + b.min) / 2.0, max: (a.max + b.max) / 2.0 }),
        ranges => ranges.first().copied().flatten(),
    };
    (roll, ranges)
}

const HEIST_JOBS: &[(&str, &str)] = &[
    ("Lockpicking", "heist_lockpicking"),
    ("Brute Force", "heist_brute_force"),
    ("Perception", "heist_perception"),
    ("Demolition", "heist_demolition"),
    ("Counter-Thaumaturgy", "heist_counter_thaumaturgy"),
    ("Trap Disarmament", "heist_trap_disarmament"),
    ("Agility", "heist_agility"),
    ("Deception", "heist_deception"),
    ("Engineering", "heist_engineering"),
];

const HEIST_VALUES: &[(&str, &str)] = &[("Moderate Value", "moderate"), ("High Value", "high"), ("Precious", "precious"), ("Priceless", "priceless")];

const ULTIMATUM_CHALLENGES: &[(&str, &str)] = &[
    ("defeat waves of enemies", "Exterminate"),
    ("survive", "Survival"),
    ("protect the altar", "Defense"),
    ("stand in the stone circles", "Conquer"),
];

/// Foil colours as written on `Foil Unique (...)` and their `foil_variation` option ids.
const FOIL_VARIATIONS: &[(&str, &str)] = &[
    ("Rainbow", "0"),
    ("Amethyst", "1"),
    ("Verdant", "2"),
    ("Ruby", "3"),
    ("Cobalt", "4"),
    ("Sunset", "5"),
    ("Aureate", "6"),
    ("Celestial Quartz", "7"),
    ("Celestial Ruby", "8"),
    ("Celestial Emerald", "9"),
    ("Celestial Aureate", "10"),
    ("Celestial Pearl", "11"),
    ("Celestial Amethyst", "12"),
];

/// Temple rooms worth searching for by default (the top room of each valuable chain and the apex).
const VALUABLE_TEMPLE_ROOMS: &[&str] = &[
    "Apex of Atzoatl",
    "Locus of Corruption (Tier 3)",
    "Doryani's Institute (Tier 3)",
    "Apex of Ascension (Tier 3)",
    "Wealth of the Vaal (Tier 3)",
    "Atlas of Worlds (Tier 3)",
    "Cradle of Creation (Tier 3)",
];

/// Whether an item is the better for having less of what a trade text counts: damage taken, costs,
/// requirements, what afflicts its owner, what protects the enemies.
fn less_is_better(text: &str) -> bool {
    let text = text.to_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| text.contains(w));
    let burden = any(&[
        "damage taken", "you take", "minions take", " on you", "cost", "requirement", "charges per use", "charges used", "souls per use",
        "soul gain prevention", "reservation", "enemy stun threshold", "speed penalty", "seconds to cooldown", "alert level", "enemies hitting you",
    ]) && !any(&["efficiency", "expire", "arcane surge on you", "onslaught on you", "tailwind on you", "buffs on you"])
        || any(&["enemies", "exposure", "abyssal wasting"]) && text.contains("resistance");
    // "#% reduced Effect of Curses on you" counts the other way round.
    burden != any(&["reduced", " less ", "fewer", "slower"])
}

/// Filters the item provides beyond the typed fields of [`MiscFilters`].
fn item_filters(item: &ParsedItem, profile: Profile) -> Vec<TradeFilter> {
    let game = item.game;
    let poe1 = game == Game::Poe1;
    let exact = profile == Profile::ExactMatch;
    let crafting = profile == Profile::CraftingBase;
    let unique = item.rarity == Rarity::Unique && !crafting;
    let mut out: Vec<TradeFilter> = Vec::new();
    let mut add = |group: &str, id: &str, text: &str, value: FilterValue, enabled: bool, item_value: Option<f64>| {
        out.push(TradeFilter { group: group.to_string(), id: id.to_string(), text: text.to_string(), value, enabled, item_value });
    };
    let n = |v: u32| v as f64;

    // Requirements: an item you can equip needs at most what this one needs.
    let r = &item.requirements;
    for (id, text, v) in [("lvl", "Level", r.level), ("str", "Strength", r.strength), ("dex", "Dexterity", r.dexterity), ("int", "Intelligence", r.intelligence)] {
        if let Some(v) = v {
            add("req_filters", id, &format!("Required {text}"), FilterValue::at_most(n(v)), false, Some(n(v)));
        }
    }

    // Socket colours (PoE1).
    if poe1
        && let Some(sockets) = &item.sockets
    {
        let c = sockets.colours();
        if c.red + c.green + c.blue + c.white > 0 {
            let some = |v: u32| (v > 0).then_some(v);
            let value = FilterValue::Sockets(SocketFilter { r: some(c.red), g: some(c.green), b: some(c.blue), w: some(c.white), min: None, max: None });
            add("socket_filters", "sockets", "Socket Colours", value, false, Some(n(sockets.count)));
            if c.white > 0 {
                let white = FilterValue::Sockets(SocketFilter { w: Some(c.white), ..SocketFilter::default() });
                add("socket_filters", "sockets", "White Sockets", white, exact, Some(n(c.white)));
            }
        }
    }

    // Weapon properties without a typed field.
    if let Some(w) = &item.weapon {
        let hit: f64 = w.physical.iter().chain(&w.elemental).chain(&w.chaos).map(|d| d.average()).sum();
        if hit > 0.0 {
            let group = if poe1 { "weapon_filters" } else { "equipment_filters" };
            add(group, "damage", "Damage", FilterValue::at_least(hit.floor()), false, Some(hit));
        }
        if let Some(reload) = w.reload_time.filter(|_| !poe1) {
            add("equipment_filters", "reload_time", "Reload Time", FilterValue::at_most(reload), false, Some(reload));
        }
    }

    // What a Valdo map pays out is what it is bought for.
    if let Some(reward) = item.map.as_ref().and_then(|m| m.reward.as_ref()) {
        add("map_filters", "map_completion_reward", "Map Completion Reward", FilterValue::Option(reward.clone()), true, None);
    }

    // Map / waystone properties.
    if let Some(map) = &item.map {
        let bound = |v: i32| if exact { FilterValue::exactly(v as f64) } else { FilterValue::at_least(v as f64) };
        let mut prop = |id: &str, text: &str, v: Option<i32>| {
            if let Some(v) = v {
                add("map_filters", id, text, bound(v), exact, Some(v as f64));
            }
        };
        if poe1 {
            prop("map_iiq", "Item Quantity", map.quantity);
            prop("map_iir", "Item Rarity", map.rarity);
            prop("map_packsize", "Monster Pack Size", map.pack_size);
            prop("map_bonus", "Atlas Drops", map.drop_chance);
        } else {
            prop("map_iir", "Item Rarity", map.rarity);
            prop("map_packsize", "Monster Pack Size", map.pack_size);
            prop("map_magic_monsters", "Monster Effectiveness", map.magic_monsters);
            prop("map_rare_monsters", "Monster Rarity", map.rare_monsters);
            prop("map_revives", "Revives Available", map.revives);
            prop("map_bonus", "Waystone Drop Chance", map.drop_chance);
        }
    }

    if poe1 {
        // Heist contracts and blueprints.
        if let Some(heist) = &item.heist {
            for (job, level) in &heist.jobs {
                if let Some((_, id)) = HEIST_JOBS.iter().find(|(name, _)| name == job) {
                    // The job is what matters to a buyer; any level of it is accepted unless narrowed.
                    add("heist_filters", id, &format!("Requires {job}"), FilterValue::at_least(1.0), true, Some(n(*level)));
                }
            }
            if let Some(value) = heist.target_value.as_deref()
                && let Some((_, id)) = HEIST_VALUES.iter().find(|(text, _)| *text == value)
            {
                add("heist_filters", "heist_objective_value", "Contract Objective Value", FilterValue::Option(id.to_string()), *id == "priceless" || exact, None);
            }
            for (revealed_id, total_id, text, pair) in [
                ("heist_wings", "heist_max_wings", "Wings", heist.wings()),
                ("heist_escape_routes", "heist_max_escape_routes", "Escape Routes", heist.escape_routes()),
                ("heist_reward_rooms", "heist_max_reward_rooms", "Reward Rooms", heist.reward_rooms()),
            ] {
                if let Some((revealed, total)) = pair {
                    let wings = revealed_id == "heist_wings";
                    add("heist_filters", revealed_id, &format!("{text} Revealed"), FilterValue::at_least(n(revealed)), wings || exact, Some(n(revealed)));
                    add("heist_filters", total_id, &format!("Total {text}"), FilterValue::at_least(n(total)), wings || exact, Some(n(total)));
                }
            }
        }

        // Forbidden Tome run state.
        if let Some(s) = &item.sanctum {
            for (id, text, v) in [
                ("sanctum_resolve", "Resolve", s.resolve),
                ("sanctum_max_resolve", "Maximum Resolve", s.max_resolve),
                ("sanctum_inspiration", "Inspiration", s.inspiration),
                ("sanctum_gold", "Aureus", s.aureus),
            ] {
                if let Some(v) = v {
                    add("sanctum_filters", id, text, FilterValue::at_least(n(v)), true, Some(n(v)));
                }
            }
        }

        // Inscribed Ultimatum.
        if let Some(u) = &item.ultimatum {
            if let Some(challenge) = u.challenge.as_deref()
                && let Some((_, id)) = ULTIMATUM_CHALLENGES.iter().find(|(text, _)| challenge.eq_ignore_ascii_case(text))
            {
                add("ultimatum_filters", "ultimatum_challenge", "Challenge Type", FilterValue::Option(id.to_string()), exact, None);
            }
            if let Some(reward) = u.reward.as_deref() {
                let lower = reward.to_lowercase();
                let kind = if lower.contains("currency") {
                    "DoubleCurrency"
                } else if lower.contains("divination card") {
                    "DoubleDivCards"
                } else if lower.contains("mirror") {
                    "MirrorRare"
                } else {
                    "ExchangeUnique"
                };
                add("ultimatum_filters", "ultimatum_reward", "Reward Type", FilterValue::Option(kind.to_string()), true, None);
                if kind == "ExchangeUnique" {
                    add("ultimatum_filters", "ultimatum_output", "Reward Unique", FilterValue::Option(reward.to_string()), true, None);
                }
            }
            if let Some(sacrifice) = u.sacrifice.as_deref().filter(|s| !s.to_lowercase().contains("rare item")) {
                add("ultimatum_filters", "ultimatum_input", "Required Item", FilterValue::Option(sacrifice.to_string()), true, u.sacrifice_count.map(n));
            }
        }

        if let Some(strands) = item.memory_strands {
            let on = crafting || exact || item.rarity == Rarity::Normal;
            add("misc_filters", "memory_level", "Memory Strands", FilterValue::at_least(n(strands)), on, Some(n(strands)));
        }
        if let Some(gem) = &item.gem {
            if gem.vaal {
                add("misc_filters", "gem_vaal", "Vaal Gem", FilterValue::bool(true), true, None);
            }
            if item.flags.corrupted {
                add("misc_filters", "gem_imbued", "Imbued Gem", FilterValue::bool(gem.imbued), true, None);
            }
            if let Some(progress) = gem.experience_percent() {
                add("misc_filters", "gem_level_progress", "Gem Experience %", FilterValue::at_least(progress.floor()), false, Some(progress));
            }
        }
        if let Some(kind) = item.corpse_type.as_deref() {
            add("misc_filters", "corpse_type", "Corpse Type", FilterValue::Option(kind.to_lowercase()), true, None);
        }
        if let Some(xp) = item.stored_experience {
            add("misc_filters", "stored_experience", "Stored Experience", FilterValue::at_least(xp), true, Some(xp));
        }
        if item.flags.relic {
            let id = match item.foil_variation.as_deref() {
                Some(name) => FOIL_VARIATIONS.iter().find(|(text, _)| *text == name).map(|(_, id)| *id),
                None => Some("0"),
            };
            if let Some(id) = id {
                add("misc_filters", "foil_variation", "Foil Variation", FilterValue::Option(id.to_string()), exact, None);
            }
        }
        if item.flags.crucible {
            add("misc_filters", "crucible_item", "Crucible Item", FilterValue::bool(true), true, None);
        }
        if unique || item.flags.vestigial {
            // The same unique with another implicit modifier is another item.
            add("misc_filters", "vestigial", "Vestigial", FilterValue::bool(item.flags.vestigial), unique || exact, None);
        }
    } else {
        if item.flags.desecrated {
            add("misc_filters", "desecrated", "Desecrated", FilterValue::bool(true), exact, None);
        }
        if unique && item.flags.corrupted {
            add("misc_filters", "mutated", "Cultivated Vaal Unique", FilterValue::bool(item.flags.foulborn), true, None);
        }
    }
    if item.flags.crafted {
        add("misc_filters", "crafted", "Crafted", FilterValue::bool(true), false, None);
    }
    if let Some(tier) = item.unidentified_tier {
        add("misc_filters", "unidentified_tier", "Unidentified Tier", FilterValue::at_least(tier as f64), true, Some(tier as f64));
    }
    out
}

/// What a free-text market search resolved to.
#[derive(Debug, Clone, PartialEq)]
pub enum MarketTarget<'a> {
    /// Something on the bulk exchange (currency, fragments, cards...).
    Exchange(&'a crate::data::StaticEntry),
    /// A unique item, by name.
    Unique(&'a ItemEntry),
    /// A base type or a named variant such as a transfigured gem.
    Item(&'a ItemEntry),
}

impl GameData {
    /// Resolves what the user typed into the market search: a bulk-exchange item, a unique's name, or a
    /// base type. `None` means the text should be sent as a free search term.
    pub fn market_target(&self, text: &str) -> Option<MarketTarget<'_>> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if let Some(entry) = self.static_by_name(text) {
            return Some(MarketTarget::Exchange(entry));
        }
        if let Some(entry) = self.unique(text, None).filter(|e| e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(text))) {
            return Some(MarketTarget::Unique(entry));
        }
        self.item_by_text(text).or_else(|| self.base_type(text)).map(MarketTarget::Item)
    }
}

impl PriceQuery {
    /// An empty query for `game`: no name, no stats, no filters.
    pub fn empty(game: Game, defaults: &QueryDefaults) -> PriceQuery {
        PriceQuery {
            game,
            profile: Profile::QuickPrice,
            status: defaults.status,
            name: None,
            use_name: false,
            base_type: None,
            use_base_type: false,
            discriminator: None,
            stats: Vec::new(),
            stat_groups: vec![StatGroup::new(StatGroupKind::And)],
            filters: MiscFilters {
                listed_within: defaults.listed_within,
                price: PriceFilter { currency: defaults.price_currency.clone(), min: None, max: None },
                collapse_by_account: defaults.collapse_by_account,
                ..MiscFilters::default()
            },
            exchange_id: None,
            exchange: None,
        }
    }

    /// A query for what a market text search resolved to (see [`GameData::market_target`]): a unique
    /// is searched by name and base type, anything else by type, and bulk items through the exchange.
    pub fn for_market_target(game: Game, target: &MarketTarget<'_>, defaults: &QueryDefaults) -> PriceQuery {
        let mut q = PriceQuery::empty(game, defaults);
        match target {
            MarketTarget::Exchange(entry) => {
                let mut have = if defaults.exchange_have.is_empty() { default_exchange_have(game) } else { defaults.exchange_have.clone() };
                have.retain(|h| *h != entry.id);
                q.exchange_id = Some(entry.id.clone());
                q.exchange = Some(ExchangeQuery::new(have, vec![entry.id.clone()]));
                q.base_type = Some(entry.text.clone());
                q.use_base_type = true;
            }
            MarketTarget::Unique(entry) | MarketTarget::Item(entry) => {
                q.name = entry.name.clone();
                q.use_name = q.name.is_some();
                q.base_type = Some(entry.base_type.clone());
                q.use_base_type = true;
                q.discriminator = entry.disc.clone();
            }
        }
        q
    }

    /// Adds a stat the item does not have (see [`GameData::search_stats`]), enabled, in the default
    /// group. Returns its index in [`PriceQuery::stats`].
    pub fn add_stat(&mut self, entry: &StatEntry) -> usize {
        let mut stat = StatFilter::from_entry(entry);
        stat.enabled = true;
        self.stats.push(stat);
        self.stats.len() - 1
    }

    /// Adds a stat group and returns its index for [`StatFilter::group`].
    pub fn add_stat_group(&mut self, kind: StatGroupKind) -> usize {
        if self.stat_groups.is_empty() {
            self.stat_groups.push(StatGroup::new(StatGroupKind::And));
        }
        self.stat_groups.push(StatGroup::new(kind));
        self.stat_groups.len() - 1
    }

    /// Moves a stat into a group. Out-of-range indices are ignored.
    pub fn set_stat_group(&mut self, stat: usize, group: usize) {
        if group < self.stat_groups.len().max(1)
            && let Some(s) = self.stats.get_mut(stat)
        {
            s.group = group;
        }
    }

    /// Removes a stat group (never the default one); its stats return to the default group.
    pub fn remove_stat_group(&mut self, group: usize) {
        if group == 0 || group >= self.stat_groups.len() {
            return;
        }
        self.stat_groups.remove(group);
        for s in &mut self.stats {
            if s.group == group {
                s.group = 0;
            } else if s.group > group {
                s.group -= 1;
            }
        }
    }

    /// Sets any filter of the schema, replacing an earlier value for the same filter. The status
    /// filter is routed to [`PriceQuery::status`]. Returns false when the value does not fit the
    /// filter (an option the schema does not list for a plain option filter).
    pub fn set_filter(&mut self, def: &FilterDef, value: FilterValue) -> bool {
        use crate::filters::FilterKind;
        if let (FilterKind::Option, FilterValue::Option(o)) = (def.kind, &value)
            && !def.options.iter().any(|opt| opt.id.as_deref() == Some(o.as_str()))
        {
            return false;
        }
        if def.group == "status_filters" && def.id == "status" {
            let FilterValue::Option(o) = &value else { return false };
            let Some(status) = ListingStatus::from_option(o) else { return false };
            self.status = status;
            return true;
        }
        self.filters.extra.retain(|f| !(f.group == def.group && f.id == def.id));
        self.filters.extra.push(def.filter(value));
        true
    }

    /// The first filter with this group and id among [`MiscFilters::extra`].
    pub fn filter(&self, group: &str, id: &str) -> Option<&TradeFilter> {
        self.filters.extra.iter().find(|f| f.group == group && f.id == id)
    }

    /// Mutable access to a filter of [`MiscFilters::extra`].
    pub fn filter_mut(&mut self, group: &str, id: &str) -> Option<&mut TradeFilter> {
        self.filters.extra.iter_mut().find(|f| f.group == group && f.id == id)
    }

    /// Removes every entry of [`MiscFilters::extra`] with this group and id.
    pub fn remove_filter(&mut self, group: &str, id: &str) {
        self.filters.extra.retain(|f| !(f.group == group && f.id == id));
    }

    /// What is currently sent for a filter of the schema, typed fields and extras merged; `None` when
    /// the filter is not part of the request. Lets a generic "all filters" UI show every row's state.
    pub fn sent_filter(&self, group: &str, id: &str) -> Option<Value> {
        if group == "status_filters" && id == "status" {
            return Some(option_json(self.status.option()));
        }
        let filters = match self.game {
            Game::Poe1 => self.poe1_filters(),
            Game::Poe2 => self.poe2_filters(),
        };
        filters.get(group)?.get("filters")?.get(id).cloned()
    }

    /// Builds a query for `item` with filters pre-selected according to `profile`.
    pub fn suggest(item: &ParsedItem, profile: Profile, defaults: &QueryDefaults) -> PriceQuery {
        let game = item.game;
        let gear = item.rarity.is_gear();
        let unique = item.rarity == Rarity::Unique;
        let identified = !item.flags.unidentified;
        let cat = item.category.as_deref().unwrap_or("");
        let equipment = cat.starts_with("weapon") || cat.starts_with("armour") || cat.starts_with("accessory") || (cat.starts_with("jewel") && cat != "jewel.cluster");
        let is_map = cat == "map" || cat == "map.waystone";
        let exact = profile == Profile::ExactMatch;
        // A white item is a base to craft on, whatever the check starts with.
        let white = equipment && item.rarity == Rarity::Normal;
        let crafting = profile == Profile::CraftingBase || (white && !exact);
        let auto = matches!(profile, Profile::QuickPrice | Profile::Broad) && !crafting;

        let mut f = MiscFilters {
            category: item.category.clone(),
            listed_within: defaults.listed_within,
            price: PriceFilter { currency: defaults.price_currency.clone(), min: None, max: None },
            collapse_by_account: defaults.collapse_by_account,
            ..MiscFilters::default()
        };

        // --- name / type -------------------------------------------------------------------
        let mut q_name = None;
        let mut use_name = false;
        let mut use_base_type = true;
        if unique && identified && !crafting {
            q_name = item.name.clone();
            use_name = q_name.is_some();
            if item.flags.relic {
                // A foil is a different, rarer item than the regular unique of the same name.
                f.rarity = Some("uniquefoil".into());
            }
        } else if unique && !crafting {
            f.rarity = Some(if item.flags.relic { "uniquefoil" } else { "unique" }.into());
        } else if gear {
            // All that is known of an unidentified item is its base, and "any weapon" says too little.
            let narrow = cat.contains('.') || cat == "jewel";
            if equipment && auto && identified && narrow {
                // Rares are priced by category + modifiers, not by base type.
                use_base_type = false;
                f.use_category = true;
            }
            f.rarity = Some(match (crafting, game, &item.rarity) {
                (true, Game::Poe2, Rarity::Normal) => "normal",
                (true, Game::Poe2, Rarity::Magic) => "magic",
                (true, Game::Poe2, Rarity::Rare) => "rare",
                _ => "nonunique",
            }
            .into());
        }
        if !item.known && f.category.is_some() && gear && !unique {
            // Unknown base type: searching by it would find nothing.
            use_base_type = false;
            f.use_category = true;
        }

        // --- stats -------------------------------------------------------------------------
        let fraction = match profile {
            Profile::Broad => defaults.broad_min_fraction,
            Profile::QuickPrice => defaults.quick_min_fraction,
            _ => 1.0,
        };
        let mut stats: Vec<StatFilter> = Vec::new();
        let mut absorbed: Vec<usize> = Vec::new();
        let wanted_pseudos: &[&str] = match profile {
            Profile::QuickPrice => QUICK_PSEUDOS,
            Profile::Broad => BROAD_PSEUDOS,
            _ => &[],
        };
        let pseudo_ok = gear && !unique && !is_map && identified;
        for (idx, p) in item.pseudos.iter().enumerate() {
            use crate::pseudo::PseudoKind;
            let total = p.kind == PseudoKind::Total;
            let mut enabled = pseudo_ok && total && wanted_pseudos.contains(&p.id.as_str()) && p.value > 0.0;
            if enabled {
                absorbed.extend(&p.sources);
            }
            // Facts that define what the item is, rather than how well it rolled.
            let id = p.id.as_str();
            if id.starts_with("pseudo.pseudo_logbook_faction_") || id.starts_with("imbued.") {
                enabled = profile != Profile::CraftingBase;
            } else if id.starts_with("pseudo.pseudo_logbook_area_") {
                enabled = profile == Profile::ExactMatch;
            } else if id.starts_with("pseudo.pseudo_temple_") {
                let valuable = VALUABLE_TEMPLE_ROOMS.iter().any(|room| p.text == format!("Has Room: {room}"));
                enabled = p.option == Some(1) && (profile == Profile::ExactMatch || (auto && valuable));
            } else if id == "pseudo.pseudo_number_of_uses_remaining" {
                enabled = profile != Profile::CraftingBase;
            } else if matches!(p.kind, PseudoKind::Property | PseudoKind::Flag) {
                // Alternate quality, map bonuses, eldritch implicit tiers: part of an exact search.
                // Modifier counts stay off: an exact search already names every modifier.
                enabled = profile == Profile::ExactMatch && identified;
            }
            let exact_max = profile == Profile::ExactMatch && defaults.exact_sets_max;
            let (min, max) = match p.kind {
                _ if p.option.is_some() => (None, None),
                PseudoKind::Flag => (None, None),
                PseudoKind::Count => (Some(p.value), exact_max.then_some(p.value)),
                // A negative total (a chaos resistance penalty) is not loosened: scaling it toward zero
                // would ask for more than the item has.
                PseudoKind::Total | PseudoKind::Property if p.value < 0.0 => (Some(p.value), None),
                PseudoKind::Total | PseudoKind::Property => (Some(scaled(p.value, fraction)), None),
            };
            stats.push(StatFilter {
                id: p.id.clone(),
                text: p.text.clone(),
                source: StatSource::Pseudo(idx),
                enabled,
                min,
                max,
                option: p.option,
                value: p.option.is_none().then_some(p.value),
                ..StatFilter::from_entry(&StatEntry { id: String::new(), text: String::new(), group: "pseudo".into(), local: false, option: None, scope: None })
            });
        }

        let weapon = item.is_weapon();
        let armour = item.is_armour();
        // The bounds a modifier row starts with, from the item's value and its roll range.
        let bounds = |value: Option<f64>, option: Option<i64>, roll: Option<RollRange>, text: &str, says: Says| {
            // A roll with one possible value is not made wider: every copy of the modifier has it.
            let fraction = if roll.is_some_and(|r| r.min == r.max) { 1.0 } else { fraction };
            let (mut min, mut max) = (None, None);
            if let (Some(v), None) = (value, option) {
                match says {
                    // Another number is another jewel: the same one, or whatever it does.
                    Says::Seed if profile == Profile::Broad => return (None, None),
                    Says::Seed | Says::Number => return (Some(v), Some(v)),
                    Says::Version | Says::Nothing => {}
                }
                let exact_max = profile == Profile::ExactMatch && defaults.exact_sets_max;
                if v >= 0.0 {
                    min = Some(scaled(v, fraction));
                    max = exact_max.then_some(v);
                } else if less_is_better(text) {
                    max = Some(-scaled(-v, fraction));
                    min = exact_max.then_some(v);
                } else {
                    // A penalty: as bad as this one or milder.
                    min = Some(v);
                    max = exact_max.then_some(v);
                }
                // "Adds # passive skills": fewer is better.
                if cat == "jewel.cluster" && text.starts_with("Adds # Passive Skills") {
                    min = exact_max.then_some(v);
                    max = Some(v);
                }
            }
            (min, max)
        };
        for (idx, m) in item.modifiers.iter().enumerate() {
            let Some(s) = m.searched() else {
                // The site cannot search it: keep the row so the user sees that.
                stats.push(StatFilter {
                    text: m.text.clone(),
                    source: StatSource::Modifier(idx),
                    kind: Some(m.kind),
                    searchable: false,
                    values: m.values.clone(),
                    ranges: m.ranges.clone(),
                    tier: m.info.as_ref().and_then(|i| i.tier),
                    ..StatFilter::from_entry(&StatEntry { id: String::new(), text: String::new(), group: String::new(), local: false, option: None, scope: None })
                });
                continue;
            };
            // A weapon's own damage is in its damage per second, and its other local stats
            // (leech, poison chance, stun) seldom set the price; its critical chance and
            // accuracy are searched like any other modifier.
            let local_property = (armour && (s.local || is_local_defence_mod(&s.text))) || (weapon && (is_weapon_damage_mod(&s.text) || (s.local && !is_weapon_hit_mod(&s.text))));
            let tier = m.info.as_ref().and_then(|i| i.tier);
            let says = versions::says(item, m, s);
            let enabled = match profile {
                Profile::ExactMatch => true,
                Profile::CraftingBase => m.kind == ModKind::Fractured,
                Profile::Broad => {
                    if unique {
                        says != Says::Nothing
                    } else {
                        m.kind == ModKind::Fractured
                    }
                }
                Profile::QuickPrice => {
                    if unique {
                        // Priced by name, plus whatever tells which version of the unique this is.
                        says != Says::Nothing
                    } else if s.group == "pseudo" {
                        // Lines the stats document only lists as pseudo stats (Mirrored Tablet reflections,
                        // map conversion chances) are what such an item is.
                        true
                    } else if is_map {
                        false
                    } else if m.kind == ModKind::Fractured {
                        // A fractured modifier is permanent: it is searched as such even when a pseudo
                        // total already counts its value.
                        true
                    } else if absorbed.contains(&idx) || local_property {
                        false
                    } else if cat == "jewel.cluster" {
                        m.kind == ModKind::Enchant || s.value.is_none()
                    } else {
                        match m.kind {
                            ModKind::Fractured => true,
                            ModKind::Explicit | ModKind::Desecrated => match tier {
                                Some(t) => t <= 2,
                                // Simple copy format has no tiers: jewels and flasks are defined by their
                                // few modifiers, so keep those; other equipment relies on the pseudo totals.
                                None => !item.advanced && (cat.starts_with("jewel") || cat.starts_with("flask")),
                            },
                            _ => false,
                        }
                    }
                }
            };
            let (roll, ranges) = stat_roll(m, s);
            // The advanced copy lists each modifier on its own, so one stat can come from two
            // (a hybrid prefix and a plain one). The trade site adds them up, and so does one row.
            if item.advanced
                && s.option.is_none()
                && let Some(v) = s.value
                && let Some(row) = stats.iter_mut().find(|r| {
                    matches!(r.source, StatSource::Modifier(_)) && r.searchable && r.kind == Some(m.kind) && r.id == s.ids[0] && r.option.is_none() && r.value.is_some() && r.values.len() == s.values.len()
                })
            {
                let add = |a: RollRange, b: RollRange| RollRange { min: a.min + b.min, max: a.max + b.max };
                row.value = row.value.map(|x| x + v);
                row.values.iter_mut().zip(&s.values).for_each(|(a, b)| *a += b);
                row.ranges = row.ranges.iter().zip(&ranges).map(|(a, b)| Some(add((*a)?, (*b)?))).collect();
                row.roll = row.roll.zip(roll).map(|(a, b)| add(a, b));
                row.tier = match (row.tier, tier) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                row.enabled |= enabled;
                (row.min, row.max) = bounds(row.value, None, row.roll, &row.text, says);
                continue;
            }
            let (min, max) = bounds(s.value, s.option, roll, &s.text, says);
            stats.push(StatFilter {
                id: s.ids[0].clone(),
                alt_ids: s.ids[1..].to_vec(),
                text: s.text.clone(),
                source: StatSource::Modifier(idx),
                kind: Some(m.kind),
                enabled,
                min,
                max,
                option: s.option,
                value: s.value,
                searchable: true,
                group: 0,
                weight: None,
                roll,
                values: s.values.clone(),
                ranges,
                tier,
            });
        }
        if game == Game::Poe1 {
            for &inf in &item.influences {
                if let Some(id) = influence_stat_id(inf) {
                    stats.push(StatFilter {
                        id: id.to_string(),
                        text: format!("Has {} Influence", inf.label()),
                        source: StatSource::Influence(inf),
                        enabled: !unique,
                        ..StatFilter::from_entry(&StatEntry { id: String::new(), text: String::new(), group: "pseudo".into(), local: false, option: None, scope: None })
                    });
                }
            }
            if item.influences.contains(&Influence::SearingExarch) {
                f.searing_exarch = Some(true);
            }
            if item.influences.contains(&Influence::EaterOfWorlds) {
                f.eater_of_worlds = Some(true);
            }
        }

        // --- misc filters ------------------------------------------------------------------
        let to_f = |v: u32| Some(v as f64);
        f.item_level = RangeFilter::min_if(item.useful_item_level().and_then(to_f), gear && (crafting || !(identified || unique)));
        if let Some(gem) = &item.gem {
            f.gem_level = RangeFilter::min_if(gem.level.and_then(to_f), true);
            f.quality = RangeFilter::min_if(item.quality.map(f64::from), item.quality.is_some_and(|q| q > 0));
            if game == Game::Poe1 && gem.transfigured && item.discriminator.is_none() {
                f.gem_transfigured = Some(true);
            }
            if let Some(s) = &item.sockets {
                f.gem_sockets = RangeFilter::min_if(Some(s.gem_sockets as f64), game == Game::Poe2 && s.gem_sockets >= 5);
            }
        } else {
            let q = item.quality.unwrap_or(0);
            f.quality = RangeFilter::min_if(item.quality.map(f64::from), (crafting && q > 20) || (exact && q > 0));
        }
        if let Some(s) = &item.sockets {
            match game {
                Game::Poe1 => {
                    f.links = RangeFilter::min_if(Some(s.links as f64), s.links >= 5);
                    f.sockets = RangeFilter::min_if(Some(s.count as f64), (crafting || exact) && s.count >= 6);
                }
                Game::Poe2 => {
                    f.rune_sockets = RangeFilter::min_if(Some(s.rune_sockets as f64), (crafting || exact) && s.rune_sockets > 0 && item.gem.is_none());
                }
            }
        }
        if let Some(map) = &item.map {
            if let Some(t) = map.tier {
                f.map_tier = RangeFilter::exactly(t as f64);
            }
            if game == Game::Poe1 {
                if map.blighted {
                    f.map_blighted = Some(true);
                }
                if map.blight_ravaged {
                    f.map_blight_ravaged = Some(true);
                }
            }
        }
        f.area_level = RangeFilter::min_if(item.area_level.and_then(to_f), true);
        f.stack_size = RangeFilter::min_if(item.stack_size.map(|s| s.count as f64), false);

        // The site compares these as they would be at 20% quality; it rounds on the way, hence
        // the slack.
        let max_quality = item.max_quality_factor();
        if let Some(dps) = item.dps().filter(|_| gear && !unique) {
            let scale = if exact { 1.0 } else { fraction.min(0.95) };
            let bound = |v: f64| Some((v * scale).floor());
            let (dps, slack) = match max_quality {
                m if m > 1.0 => (DpsSummary { physical: dps.physical * m, total: dps.total + dps.physical * (m - 1.0), ..dps }, 1.0),
                _ => (dps, 0.0),
            };
            let phys_weapon = dps.physical >= dps.elemental;
            // Neither kind alone says how hard a weapon hits that has much of both, or chaos damage.
            let mixed = dps.physical.max(dps.elemental) < dps.total * 2.0 / 3.0;
            f.pdps = RangeFilter::min_if(bound((dps.physical - slack).max(0.0)), auto && !mixed && phys_weapon && dps.physical > 0.0);
            f.edps = RangeFilter::min_if(bound(dps.elemental), auto && !mixed && !phys_weapon && dps.elemental > 0.0);
            f.dps = RangeFilter::min_if(bound((dps.total - slack).max(0.0)), auto && mixed);
            f.attacks_per_second = RangeFilter::min_if(Some(dps.attacks_per_second), false);
            f.crit_chance = RangeFilter::min_if(item.weapon.as_ref().and_then(|w| w.crit_chance), false);
        }
        if armour && gear && !unique {
            let scale = if exact { 1.0 } else { fraction.min(0.95) };
            let d = &item.defences;
            let at_max = |v: f64| if max_quality > 1.0 { (v * max_quality - 1.0).max(v) } else { v };
            let mk = |v: Option<f64>| RangeFilter::min_if(v.map(|v| (at_max(v) * scale).floor()), auto && v.is_some_and(|v| v > 0.0));
            f.armour = mk(d.armour);
            f.evasion = mk(d.evasion);
            f.energy_shield = mk(d.energy_shield);
            f.ward = mk(d.ward);
            f.block = RangeFilter::min_if(d.block, false);
            f.spirit = RangeFilter::min_if(d.spirit, false);
        } else if let Some(spirit) = item.defences.spirit {
            f.spirit = RangeFilter::min_if(Some(spirit), false);
        }

        let fl = &item.flags;
        f.corrupted = if fl.corrupted {
            Some(true)
        } else if (exact || crafting) && (gear || item.gem.is_some()) {
            Some(false)
        } else {
            None
        };
        f.mirrored = if fl.mirrored { Some(true) } else if crafting { Some(false) } else { None };
        f.identified = (fl.unidentified && gear).then_some(false);
        f.fractured = if fl.fractured { Some(true) } else if crafting && gear { Some(false) } else { None };
        f.synthesised = (fl.synthesised && game == Game::Poe1).then_some(true);
        f.split = (fl.split && game == Game::Poe1 && exact).then_some(true);
        f.veiled = (fl.veiled && exact).then_some(true);
        f.sanctified = (fl.sanctified && game == Game::Poe2).then_some(true);
        f.foulborn = (game == Game::Poe1 && unique).then_some(fl.foulborn);
        f.twice_corrupted = fl.twice_corrupted.then_some(true);
        f.extra = item_filters(item, profile);

        // --- bulk exchange -----------------------------------------------------------------
        let exchange = item.is_bulk().then(|| {
            let id = item.exchange_id.clone().unwrap_or_default();
            let mut have = defaults.exchange_have.clone();
            if have.is_empty() {
                have = default_exchange_have(game);
            }
            have.retain(|h| *h != id);
            let mut ex = ExchangeQuery::new(have, vec![id]);
            // The stack the user is holding is the quantity they are pricing; it scales offers through
            // `exchange_lots` but is not sent as a minimum stock unless the user asks for that.
            ex.quantity = item.stack_size.map(|s| s.count).filter(|c| *c > 1);
            ex
        });

        PriceQuery {
            game,
            profile,
            status: defaults.status,
            name: q_name,
            use_name,
            base_type: Some(item.base_type.clone()).filter(|b| !b.is_empty()),
            use_base_type,
            discriminator: item.discriminator.clone(),
            stats,
            stat_groups: vec![StatGroup::new(StatGroupKind::And)],
            filters: f,
            exchange_id: item.exchange_id.clone(),
            exchange,
        }
    }

    /// The Broad search of the item `current` was suggested for, keeping what the user chose
    /// in `current`. `broad` is the fresh Broad suggestion for the same item.
    ///
    /// Every row stays on or off as it was, and what the user added stays: custom stats, stat
    /// groups and weights, option choices, extra filters, sellers, price and account. Only the
    /// numbers that come from the item are taken from `broad`, so they are worked out from the
    /// item's own roll every time and never drift however often Broad is picked. A Crafting Base
    /// search looks for another kind of item (no name, other rarity), so from there only the
    /// seller and price settings carry over.
    pub fn broaden(current: &PriceQuery, broad: PriceQuery) -> PriceQuery {
        if current.game != broad.game || current.is_exchange() || broad.is_exchange() {
            return broad;
        }
        if current.profile == Profile::CraftingBase {
            let mut q = broad;
            q.carry_market(current);
            return q;
        }
        let mut q = current.clone();
        q.profile = Profile::Broad;
        // Rows from the item are told apart by where they come from, which also separates two
        // modifiers with the same trade id; for the same id from one source, by occurrence.
        let key = |list: &[StatFilter], i: usize| {
            let s = &list[i];
            (s.source, s.id.clone(), list[..i].iter().filter(|o| o.source == s.source && o.id == s.id).count())
        };
        let fresh: Vec<_> = (0..broad.stats.len()).map(|i| key(&broad.stats, i)).collect();
        for i in 0..q.stats.len() {
            if q.stats[i].source == StatSource::Custom {
                continue;
            }
            let k = key(&q.stats, i);
            let Some(b) = fresh.iter().position(|f| *f == k).map(|j| &broad.stats[j]) else { continue };
            let s = &mut q.stats[i];
            if s.option.is_none() {
                (s.min, s.max) = (b.min, b.max);
            }
        }
        // Numeric properties: the item's numbers again, each row as the user left it.
        let fresh = broad.filters.ranges();
        for (r, b) in q.filters.ranges_mut().into_iter().zip(fresh) {
            if b.min.is_some() || b.max.is_some() {
                (r.min, r.max) = (b.min, b.max);
                r.enabled = r.enabled && (r.min.is_some() || r.max.is_some());
            }
        }
        let fkey = |list: &[TradeFilter], i: usize| {
            let f = &list[i];
            (f.group.clone(), f.id.clone(), list[..i].iter().filter(|o| o.group == f.group && o.id == f.id).count())
        };
        let fresh: Vec<_> = (0..broad.filters.extra.len()).map(|i| fkey(&broad.filters.extra, i)).collect();
        for i in 0..q.filters.extra.len() {
            let k = fkey(&q.filters.extra, i);
            let Some(b) = fresh.iter().position(|f| *f == k).map(|j| &broad.filters.extra[j]) else { continue };
            // Only number ranges are widened; a choice (an option, a socket colour) is the user's.
            if let (FilterValue::Range { .. }, FilterValue::Range { .. }) = (&q.filters.extra[i].value, &b.value) {
                q.filters.extra[i].value = b.value.clone();
            }
        }
        q
    }

    /// Takes the seller, listing age, price and account settings of `other`.
    fn carry_market(&mut self, other: &PriceQuery) {
        self.status = other.status;
        let (f, o) = (&mut self.filters, &other.filters);
        f.listed_within = o.listed_within;
        f.price = o.price.clone();
        f.collapse_by_account = o.collapse_by_account;
        f.account = o.account.clone();
        f.sale_type = o.sale_type.clone();
        f.gold_fee = o.gold_fee;
    }

    /// True when this query should go to the bulk exchange endpoint.
    pub fn is_exchange(&self) -> bool {
        self.exchange.is_some()
    }

    /// Body for `POST /api/trade/search/{league}` (PoE1) or `/api/trade2/search/poe2/{league}` (PoE2).
    /// Only enabled filters are sent.
    pub fn to_trade_json(&self) -> Value {
        let mut query = Map::new();
        query.insert("status".into(), option_json(self.status.option()));

        let with_disc = |value: &str| match &self.discriminator {
            Some(d) => json!({ "option": value, "discriminator": d }),
            None => json!(value),
        };
        let named = self.use_name && self.name.is_some();
        if let Some(name) = self.name.as_deref().filter(|_| self.use_name) {
            query.insert("name".into(), with_disc(name));
        }
        if let Some(base) = self.base_type.as_deref().filter(|_| self.use_base_type) {
            // The discriminator belongs to the name for uniques, to the type otherwise. The type
            // `Map` only exists with one.
            let plain = named && self.discriminator.as_deref() != Some("map");
            query.insert("type".into(), if plain { json!(base) } else { with_disc(base) });
        }

        query.insert("stats".into(), Value::Array(self.stat_groups_json()));

        let filters = match self.game {
            Game::Poe1 => self.poe1_filters(),
            Game::Poe2 => self.poe2_filters(),
        };
        if !filters.is_empty() {
            query.insert("filters".into(), Value::Object(filters));
        }
        json!({ "query": Value::Object(query), "sort": { "price": "asc" } })
    }

    /// The `query.stats` array: the default "and" group first (always present, as the site sends it),
    /// then one group per stat that exists under several ids, then the user's groups.
    fn stat_groups_json(&self) -> Vec<Value> {
        let default_group = StatGroup::new(StatGroupKind::And);
        let group_count = self.stat_groups.len().max(1);
        let mut out = Vec::new();
        let mut alternatives = Vec::new();
        for gi in 0..group_count {
            let group = self.stat_groups.get(gi).unwrap_or(&default_group);
            let kind = if gi == 0 { StatGroupKind::And } else { group.kind };
            let mut filters = Vec::new();
            for s in self.stats.iter().filter(|s| s.enabled && s.searchable && !s.id.is_empty()) {
                let in_group = if s.group < group_count { s.group } else { 0 };
                if in_group != gi {
                    continue;
                }
                let mut value = Map::new();
                if let Some(v) = s.min {
                    value.insert("min".into(), num_json(v));
                }
                if let Some(v) = s.max {
                    value.insert("max".into(), num_json(v));
                }
                if let Some(o) = s.option {
                    value.insert("option".into(), json!(o));
                }
                if kind.weighted() {
                    value.insert("weight".into(), num_json(s.weight.unwrap_or(1.0)));
                }
                let filter = |id: &str| {
                    let mut m = Map::new();
                    m.insert("id".into(), json!(id));
                    if !value.is_empty() {
                        m.insert("value".into(), Value::Object(value.clone()));
                    }
                    m.insert("disabled".into(), json!(false));
                    Value::Object(m)
                };
                if s.alt_ids.is_empty() {
                    filters.push(filter(&s.id));
                } else if kind == StatGroupKind::And {
                    // The same text under several ids: any one of them satisfies the filter. The
                    // group it stands for is switched off with the user's group.
                    let mut alts = vec![filter(&s.id)];
                    alts.extend(s.alt_ids.iter().map(|id| filter(id)));
                    let mut count = json!({ "type": "count", "value": { "min": 1 }, "filters": alts });
                    if gi > 0 && !group.enabled {
                        count["disabled"] = json!(true);
                    }
                    alternatives.push(count);
                } else {
                    // In if / not / count / weighted groups every id takes part: an item only ever
                    // carries one of them, and "if" asks nothing of the ids it does not carry.
                    filters.push(filter(&s.id));
                    filters.extend(s.alt_ids.iter().map(|id| filter(id)));
                }
            }
            if gi > 0 && filters.is_empty() {
                continue;
            }
            let mut g = Map::new();
            g.insert("type".into(), json!(kind.api_type()));
            if kind.has_value() {
                let mut value = Map::new();
                if let Some(v) = group.min {
                    value.insert("min".into(), num_json(v));
                }
                if let Some(v) = group.max {
                    value.insert("max".into(), num_json(v));
                }
                if kind == StatGroupKind::Count && value.is_empty() {
                    value.insert("min".into(), json!(1));
                }
                if !value.is_empty() {
                    g.insert("value".into(), Value::Object(value));
                }
            }
            g.insert("filters".into(), Value::Array(filters));
            if gi > 0 && !group.enabled {
                g.insert("disabled".into(), json!(true));
            }
            out.push(Value::Object(g));
            if gi == 0 {
                out.append(&mut alternatives);
            }
        }
        out.append(&mut alternatives);
        out
    }

    /// Body for the bulk exchange endpoint (`/api/trade/exchange/{league}` or
    /// `/api/trade2/exchange/poe2/{league}`). `None` when the item is not a bulk item.
    pub fn to_exchange_json(&self) -> Option<Value> {
        let ex = self.exchange.as_ref()?;
        let status = if self.status == ListingStatus::Any { "any" } else { "online" };
        let mut query = Map::new();
        query.insert("status".into(), option_json(status));
        query.insert("have".into(), json!(ex.have));
        query.insert("want".into(), json!(ex.want));
        if let Some(min) = ex.minimum {
            query.insert("minimum".into(), json!(min));
        }
        if ex.include_unfulfillable {
            query.insert("fulfillable".into(), Value::Null);
        }
        if ex.collapse_by_account {
            query.insert("collapse".into(), json!(true));
        }
        Some(json!({ "query": Value::Object(query), "sort": { "have": "asc" }, "engine": "new" }))
    }

    fn type_group(&self, g: &mut Groups) {
        let f = &self.filters;
        if let Some(c) = f.category.as_deref().filter(|_| f.use_category) {
            g.put("type_filters", "category", Some(option_json(c)));
        }
        g.put("type_filters", "rarity", f.rarity.as_deref().map(option_json));
    }

    fn trade_group(&self, g: &mut Groups) {
        let f = &self.filters;
        g.put("trade_filters", "indexed", f.listed_within.map(|l| option_json(l.option())));
        if f.price.currency.is_some() || f.price.min.is_some() || f.price.max.is_some() {
            let mut m = Map::new();
            if let Some(c) = &f.price.currency {
                m.insert("option".into(), json!(c));
            }
            if let Some(v) = f.price.min {
                m.insert("min".into(), num_json(v));
            }
            if let Some(v) = f.price.max {
                m.insert("max".into(), num_json(v));
            }
            g.put("trade_filters", "price", Some(Value::Object(m)));
        }
        if f.collapse_by_account {
            g.put("trade_filters", "collapse", Some(option_json("true")));
        }
        if let Some(account) = f.account.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
            g.put("trade_filters", "account", Some(json!({ "input": account })));
        }
        g.put("trade_filters", "sale_type", f.sale_type.as_deref().filter(|s| !s.is_empty()).map(option_json));
        g.put("trade_filters", "fee", f.gold_fee.json());
        // Extras last: an enabled entry is merged over whatever the typed fields produced.
        for extra in f.extra.iter().filter(|e| e.enabled) {
            g.put(&extra.group, &extra.id, extra.value.json());
        }
    }

    fn poe1_filters(&self) -> Map<String, Value> {
        let f = &self.filters;
        let mut g = Groups::default();
        self.type_group(&mut g);
        for (key, r) in [("dps", &f.dps), ("pdps", &f.pdps), ("edps", &f.edps), ("aps", &f.attacks_per_second), ("crit", &f.crit_chance)] {
            g.put("weapon_filters", key, r.json());
        }
        for (key, r) in [("ar", &f.armour), ("ev", &f.evasion), ("es", &f.energy_shield), ("ward", &f.ward), ("block", &f.block)] {
            g.put("armour_filters", key, r.json());
        }
        g.put("socket_filters", "links", f.links.json());
        g.put("socket_filters", "sockets", f.sockets.json());
        g.put("map_filters", "map_tier", f.map_tier.json());
        g.put("map_filters", "area_level", f.area_level.json());
        g.put("map_filters", "map_blighted", f.map_blighted.map(bool_json));
        g.put("map_filters", "map_uberblighted", f.map_blight_ravaged.map(bool_json));
        g.put("misc_filters", "quality", f.quality.json());
        g.put("misc_filters", "ilvl", f.item_level.json());
        g.put("misc_filters", "gem_level", f.gem_level.json());
        g.put("misc_filters", "stack_size", f.stack_size.json());
        for (key, v) in [
            ("gem_transfigured", f.gem_transfigured),
            ("fractured_item", f.fractured),
            ("synthesised_item", f.synthesised),
            ("searing_item", f.searing_exarch),
            ("tangled_item", f.eater_of_worlds),
            ("identified", f.identified),
            ("corrupted", f.corrupted),
            ("mirrored", f.mirrored),
            ("split", f.split),
            ("veiled", f.veiled),
            ("mutated", f.foulborn),
            ("twice_corrupted", f.twice_corrupted),
        ] {
            g.put("misc_filters", key, v.map(bool_json));
        }
        self.trade_group(&mut g);
        g.finish()
    }

    fn poe2_filters(&self) -> Map<String, Value> {
        let f = &self.filters;
        let mut g = Groups::default();
        self.type_group(&mut g);
        g.put("type_filters", "ilvl", f.item_level.json());
        g.put("type_filters", "quality", f.quality.json());
        for (key, r) in [
            ("dps", &f.dps),
            ("pdps", &f.pdps),
            ("edps", &f.edps),
            ("aps", &f.attacks_per_second),
            ("crit", &f.crit_chance),
            ("ar", &f.armour),
            ("ev", &f.evasion),
            ("es", &f.energy_shield),
            ("ward", &f.ward),
            ("block", &f.block),
            ("spirit", &f.spirit),
            ("rune_sockets", &f.rune_sockets),
        ] {
            g.put("equipment_filters", key, r.json());
        }
        g.put("map_filters", "map_tier", f.map_tier.json());
        g.put("misc_filters", "gem_level", f.gem_level.json());
        g.put("misc_filters", "gem_sockets", f.gem_sockets.json());
        g.put("misc_filters", "area_level", f.area_level.json());
        g.put("misc_filters", "stack_size", f.stack_size.json());
        for (key, v) in [
            ("identified", f.identified),
            ("fractured_item", f.fractured),
            ("corrupted", f.corrupted),
            ("sanctified", f.sanctified),
            ("veiled", f.veiled),
            ("mirrored", f.mirrored),
            ("twice_corrupted", f.twice_corrupted),
        ] {
            g.put("misc_filters", key, v.map(bool_json));
        }
        self.trade_group(&mut g);
        g.finish()
    }
}

/// Accumulates `{group: {"filters": {key: value}}}` objects, keeping insertion order.
/// Putting an object under a key that already holds one merges the two (the later keys win).
#[derive(Default)]
struct Groups {
    groups: Vec<(String, Map<String, Value>)>,
}

impl Groups {
    fn put(&mut self, group: &str, key: &str, value: Option<Value>) {
        let Some(value) = value else { return };
        let idx = match self.groups.iter().position(|(g, _)| g == group) {
            Some(i) => i,
            None => {
                self.groups.push((group.to_string(), Map::new()));
                self.groups.len() - 1
            }
        };
        let m = &mut self.groups[idx].1;
        match (m.get_mut(key), value) {
            (Some(Value::Object(old)), Value::Object(new)) => old.extend(new),
            (_, value) => {
                m.insert(key.to_string(), value);
            }
        }
    }

    fn finish(self) -> Map<String, Value> {
        let mut out = Map::new();
        for (group, filters) in self.groups {
            out.insert(group, json!({ "filters": Value::Object(filters) }));
        }
        out
    }
}
