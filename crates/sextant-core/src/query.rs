//! Editable price-check query and its serialisation to the official trade API.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Game;
use crate::item::{Influence, ModKind, ParsedItem, Rarity};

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
    pub filters: MiscFilters,
    /// Exchange id of the item when it is tradable on the bulk exchange.
    pub exchange_id: Option<String>,
    /// Bulk exchange query; `Some` when the item should be priced through the exchange.
    pub exchange: Option<ExchangeQuery>,
}

fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 { json!(v as i64) } else { json!(v) }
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

fn is_weapon_damage_mod(text: &str) -> bool {
    let t = text.to_lowercase();
    (t.starts_with("adds # to # ") && t.ends_with(" damage"))
        || t == "#% increased physical damage"
        || t.starts_with("#% increased attack speed")
        || t.starts_with("+#% to critical") && t.contains("chance")
        || t.starts_with("#% to critical") && t.contains("chance")
        || t.starts_with("#% increased critical") && t.contains("chance")
}

/// Modifiers on armour pieces that only feed the item's own defence numbers.
fn is_local_defence_mod(text: &str) -> bool {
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

impl PriceQuery {
    /// Builds a query for `item` with filters pre-selected according to `profile`.
    pub fn suggest(item: &ParsedItem, profile: Profile, defaults: &QueryDefaults) -> PriceQuery {
        let game = item.game;
        let gear = item.rarity.is_gear();
        let unique = item.rarity == Rarity::Unique;
        let identified = !item.flags.unidentified;
        let cat = item.category.as_deref().unwrap_or("");
        let equipment = cat.starts_with("weapon") || cat.starts_with("armour") || cat.starts_with("accessory") || (cat.starts_with("jewel") && cat != "jewel.cluster");
        let is_map = cat == "map" || cat == "map.waystone";
        let crafting = profile == Profile::CraftingBase;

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
        } else if unique && !crafting {
            f.rarity = Some("unique".into());
        } else if gear {
            if equipment && !crafting && profile != Profile::ExactMatch && item.rarity != Rarity::Normal {
                // Rares are priced by category + modifiers, not by base type.
                use_base_type = false;
                f.use_category = f.category.is_some();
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
            let enabled = pseudo_ok && wanted_pseudos.contains(&p.id.as_str()) && p.value > 0.0;
            if enabled {
                absorbed.extend(&p.sources);
            }
            stats.push(StatFilter {
                id: p.id.clone(),
                alt_ids: Vec::new(),
                text: p.text.clone(),
                source: StatSource::Pseudo(idx),
                kind: None,
                enabled,
                min: Some(scaled(p.value, fraction)),
                max: None,
                option: None,
                value: Some(p.value),
            });
        }

        let weapon = item.is_weapon();
        let armour = item.is_armour();
        for (idx, m) in item.modifiers.iter().enumerate() {
            let Some(s) = &m.stat else { continue };
            let local_property = (armour && (s.local || is_local_defence_mod(&s.text))) || (weapon && (s.local || is_weapon_damage_mod(&s.text)));
            let tier = m.info.as_ref().and_then(|i| i.tier);
            let enabled = match profile {
                Profile::ExactMatch => true,
                Profile::CraftingBase => m.kind == ModKind::Fractured,
                Profile::Broad => m.kind == ModKind::Fractured && !unique,
                Profile::QuickPrice => {
                    if unique || is_map || absorbed.contains(&idx) {
                        false
                    } else if m.kind == ModKind::Fractured {
                        true
                    } else if local_property {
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
            let (mut min, mut max) = (None, None);
            if let (Some(v), None) = (s.value, s.option) {
                let exact_max = profile == Profile::ExactMatch && defaults.exact_sets_max;
                if v >= 0.0 {
                    min = Some(scaled(v, fraction));
                    max = exact_max.then_some(v);
                } else {
                    // Negative values (penalties, inverted "reduced" stats): lower is better.
                    max = Some(-scaled(-v, fraction));
                    min = exact_max.then_some(v);
                }
                // "Adds # passive skills": fewer is better.
                if cat == "jewel.cluster" && s.text.starts_with("Adds # Passive Skills") {
                    min = exact_max.then_some(v);
                    max = Some(v);
                }
            }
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
            });
        }
        if game == Game::Poe1 {
            for &inf in &item.influences {
                if let Some(id) = influence_stat_id(inf) {
                    stats.push(StatFilter {
                        id: id.to_string(),
                        alt_ids: Vec::new(),
                        text: format!("Has {} Influence", inf.label()),
                        source: StatSource::Influence(inf),
                        kind: None,
                        enabled: !unique,
                        min: None,
                        max: None,
                        option: None,
                        value: None,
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
        let exact = profile == Profile::ExactMatch;
        let auto = matches!(profile, Profile::QuickPrice | Profile::Broad);
        let to_f = |v: u32| Some(v as f64);
        f.item_level = RangeFilter::min_if(item.item_level.and_then(to_f), crafting && gear);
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

        if let Some(dps) = item.dps().filter(|_| gear && !unique) {
            let scale = if exact { 1.0 } else { fraction.min(0.95) };
            let bound = |v: f64| Some((v * scale).floor());
            let phys_weapon = dps.physical >= dps.elemental;
            f.pdps = RangeFilter::min_if(bound(dps.physical), auto && phys_weapon && dps.physical > 0.0);
            f.edps = RangeFilter::min_if(bound(dps.elemental), auto && !phys_weapon && dps.elemental > 0.0);
            f.dps = RangeFilter::min_if(bound(dps.total), false);
            f.attacks_per_second = RangeFilter::min_if(Some(dps.attacks_per_second), false);
            f.crit_chance = RangeFilter::min_if(item.weapon.as_ref().and_then(|w| w.crit_chance), false);
        }
        if armour && gear && !unique {
            let scale = if exact { 1.0 } else { fraction.min(0.95) };
            let d = &item.defences;
            let mk = |v: Option<f64>| RangeFilter::min_if(v.map(|v| (v * scale).floor()), auto && v.is_some_and(|v| v > 0.0));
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

        // --- bulk exchange -----------------------------------------------------------------
        let exchange = item.is_bulk().then(|| {
            let id = item.exchange_id.clone().unwrap_or_default();
            let mut have = defaults.exchange_have.clone();
            if have.is_empty() {
                have = match game {
                    Game::Poe1 => vec!["chaos".to_string(), "divine".to_string()],
                    Game::Poe2 => vec!["exalted".to_string(), "divine".to_string(), "chaos".to_string()],
                };
            }
            have.retain(|h| *h != id);
            ExchangeQuery { have, want: vec![id], minimum: None }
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
            filters: f,
            exchange_id: item.exchange_id.clone(),
            exchange,
        }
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
            // The discriminator belongs to the name for uniques, to the type otherwise.
            query.insert("type".into(), if named { json!(base) } else { with_disc(base) });
        }

        let mut and_filters = Vec::new();
        let mut groups = Vec::new();
        for s in self.stats.iter().filter(|s| s.enabled) {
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
                and_filters.push(filter(&s.id));
            } else {
                let mut alts = vec![filter(&s.id)];
                alts.extend(s.alt_ids.iter().map(|id| filter(id)));
                groups.push(json!({ "type": "count", "value": { "min": 1 }, "filters": alts }));
            }
        }
        let mut stat_groups = vec![json!({ "type": "and", "filters": and_filters })];
        stat_groups.extend(groups);
        query.insert("stats".into(), Value::Array(stat_groups));

        let filters = match self.game {
            Game::Poe1 => self.poe1_filters(),
            Game::Poe2 => self.poe2_filters(),
        };
        if !filters.is_empty() {
            query.insert("filters".into(), Value::Object(filters));
        }
        json!({ "query": Value::Object(query), "sort": { "price": "asc" } })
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
        ] {
            g.put("misc_filters", key, v.map(bool_json));
        }
        self.trade_group(&mut g);
        g.finish()
    }
}

/// Accumulates `{group: {"filters": {key: value}}}` objects, keeping insertion order.
#[derive(Default)]
struct Groups {
    groups: Vec<(&'static str, Map<String, Value>)>,
}

impl Groups {
    fn put(&mut self, group: &'static str, key: &str, value: Option<Value>) {
        let Some(value) = value else { return };
        match self.groups.iter_mut().find(|(g, _)| *g == group) {
            Some((_, m)) => {
                m.insert(key.to_string(), value);
            }
            None => {
                let mut m = Map::new();
                m.insert(key.to_string(), value);
                self.groups.push((group, m));
            }
        }
    }

    fn finish(self) -> Map<String, Value> {
        let mut out = Map::new();
        for (group, filters) in self.groups {
            out.insert(group.to_string(), json!({ "filters": Value::Object(filters) }));
        }
        out
    }
}
