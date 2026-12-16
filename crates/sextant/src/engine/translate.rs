//! Turns the core crate's item and query types into the plain view models the UI draws, and
//! applies the user's edits back onto a query.

use sextant_core::{
    Affix, DangerRule, ListedWithin, ListingStatus, MiscFilters, ModKind, ParsedItem, PriceQuery, Profile, RangeFilter as CoreRange, Rarity as CoreRarity,
    craft_of_exile_url, poedb_url, wiki_url,
};
use sextant_core::Game;
use sextant_core::query::{StatFilter, StatSource};
use sextant_core::item::RollRange;
use sextant_core::{FilterKind, FilterSchema, FilterValue, GameData, SocketFilter, StatGroupKind, TradeFilter, price_currency_options, resolve_exchange_paying};

use crate::ui::model::*;

/// Numeric filters: id, label, field.
macro_rules! range_table {
    ($($id:literal, $label:literal, $field:ident;)*) => {
        pub(super) fn range_fields(f: &MiscFilters) -> Vec<(&'static str, &'static str, CoreRange)> {
            vec![$(($id, $label, f.$field)),*]
        }
        pub(super) fn set_range(f: &mut MiscFilters, id: &str, r: CoreRange) {
            match id { $($id => f.$field = r,)* _ => {} }
        }
    };
}

range_table! {
    "dps", "Total DPS", dps;
    "pdps", "Physical DPS", pdps;
    "edps", "Elemental DPS", edps;
    "aps", "Attacks per second", attacks_per_second;
    "crit", "Critical hit chance", crit_chance;
    "armour", "Armour", armour;
    "evasion", "Evasion", evasion;
    "es", "Energy shield", energy_shield;
    "ward", "Ward", ward;
    "block", "Block chance", block;
    "spirit", "Spirit", spirit;
    "ilvl", "Item level", item_level;
    "quality", "Quality", quality;
    "links", "Linked sockets", links;
    "sockets", "Sockets", sockets;
    "rune_sockets", "Rune sockets", rune_sockets;
    "gem_level", "Gem level", gem_level;
    "gem_sockets", "Support sockets", gem_sockets;
    "map_tier", "Tier", map_tier;
    "area_level", "Area level", area_level;
    "stack", "Stack size", stack_size;
    "fee", "Gold fee", gold_fee;
}

/// Tri-state filters: id, label, field.
macro_rules! toggle_table {
    ($($id:literal, $label:literal, $field:ident;)*) => {
        fn toggle_fields(f: &MiscFilters) -> Vec<(&'static str, &'static str, Option<bool>)> {
            vec![$(($id, $label, f.$field)),*]
        }
        fn set_toggle(f: &mut MiscFilters, id: &str, v: Option<bool>) {
            match id { $($id => f.$field = v,)* _ => {} }
        }
    };
}

toggle_table! {
    "corrupted", "Corrupted", corrupted;
    "mirrored", "Mirrored", mirrored;
    "identified", "Identified", identified;
    "fractured", "Fractured", fractured;
    "synthesised", "Synthesised", synthesised;
    "split", "Split", split;
    "veiled", "Veiled", veiled;
    "sanctified", "Sanctified", sanctified;
    "foulborn", "Foulborn", foulborn;
    "searing_exarch", "Searing Exarch", searing_exarch;
    "eater_of_worlds", "Eater of Worlds", eater_of_worlds;
    "gem_transfigured", "Transfigured", gem_transfigured;
    "map_blighted", "Blighted", map_blighted;
    "map_blight_ravaged", "Blight-ravaged", map_blight_ravaged;
    "twice_corrupted", "Twice corrupted", twice_corrupted;
}

/// Parses the config's `listed_within` value: one of the trade site's option ids, or the older
/// spellings.
pub fn listed_within_from(s: &str) -> Option<ListedWithin> {
    let t = s.trim().to_lowercase();
    ListedWithin::from_option(&t).or(match t.as_str() {
        "1 hour" | "hour" => Some(ListedWithin::Hour1),
        "3 hours" => Some(ListedWithin::Hours3),
        "12 hours" => Some(ListedWithin::Hours12),
        "1 day" | "day" => Some(ListedWithin::Day1),
        "3 days" => Some(ListedWithin::Days3),
        "1 week" | "week" => Some(ListedWithin::Week1),
        "2 weeks" => Some(ListedWithin::Weeks2),
        "1 month" | "month" => Some(ListedWithin::Month1),
        "2 months" => Some(ListedWithin::Months2),
        _ => None,
    })
}

/// The listing status a search starts with: the `status` key when it names one, else what the
/// two older switches say. Sellers one can buy from now are those online *and* those selling by
/// instant buyout: the site's "online" alone leaves out every instant buyout listing, which is
/// most of the market and its cheap end.
pub fn status_from(status: &str, online_only: bool, instant_only: bool) -> ListingStatus {
    ListingStatus::from_option(status.trim().to_lowercase().as_str()).unwrap_or(if instant_only {
        ListingStatus::Securable
    } else if online_only {
        ListingStatus::Available
    } else {
        ListingStatus::Any
    })
}

/// Parses the config's `default_profile` value.
pub fn profile_from(s: &str) -> Profile {
    match s.trim().to_lowercase().as_str() {
        "exact" => Profile::ExactMatch,
        "broad" => Profile::Broad,
        "base" | "crafting" => Profile::CraftingBase,
        _ => Profile::QuickPrice,
    }
}

pub fn profile_names() -> Vec<String> {
    vec!["Quick".into(), "Exact".into(), "Broad".into(), "Base".into()]
}

pub(super) fn rarity(r: &CoreRarity) -> Rarity {
    match r {
        CoreRarity::Normal => Rarity::Normal,
        CoreRarity::Magic => Rarity::Magic,
        CoreRarity::Rare => Rarity::Rare,
        CoreRarity::Unique => Rarity::Unique,
        CoreRarity::Gem => Rarity::Gem,
        CoreRarity::Currency => Rarity::Currency,
        CoreRarity::DivinationCard => Rarity::Card,
        CoreRarity::Quest => Rarity::Quest,
        CoreRarity::Other(_) => Rarity::Normal,
    }
}

fn fmt1(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 { format!("{}", v.round() as i64) } else { format!("{v:.1}") }
}

/// Builds the header / inspect view of an item.
pub fn item_view(item: &ParsedItem, rules: &[DangerRule]) -> ItemView {
    let name = item.display_name().to_owned();
    let base = if name == item.base_type { String::new() } else { item.base_type.clone() };

    let mut tags = Vec::new();
    if let Some(l) = item.item_level {
        tags.push(Tag::new(format!("ilvl {l}"), Tone::Neutral));
    }
    if let Some(q) = item.quality.filter(|q| *q != 0) {
        tags.push(Tag::new(format!("Quality {q}%"), Tone::Neutral));
    }
    if let Some(g) = &item.gem {
        if let Some(l) = g.level {
            tags.push(Tag::new(format!("Level {l}"), Tone::Accent));
        }
        if g.transfigured {
            tags.push(Tag::new("Transfigured", Tone::Info));
        }
        if g.imbued {
            tags.push(Tag::new("Imbued", Tone::Info));
        }
    }
    if let Some(m) = &item.map {
        if let Some(t) = m.tier {
            tags.push(Tag::new(format!("Tier {t}"), Tone::Accent));
        }
        if m.blight_ravaged {
            tags.push(Tag::new("Blight-ravaged", Tone::Info));
        } else if m.blighted {
            tags.push(Tag::new("Blighted", Tone::Info));
        }
    }
    if let Some(s) = &item.sockets {
        if s.links >= 5 {
            tags.push(Tag::new(format!("{}L", s.links), Tone::Accent));
        } else if s.count > 0 {
            tags.push(Tag::new(format!("{}S", s.count), Tone::Neutral));
        }
        if s.rune_sockets > 0 {
            tags.push(Tag::new(format!("{} rune {}", s.rune_sockets, if s.rune_sockets == 1 { "socket" } else { "sockets" }), Tone::Neutral));
        }
    }
    if let Some(s) = &item.stack_size
        && s.count > 1
    {
        tags.push(Tag::new(format!("Stack {}", s.count), Tone::Neutral));
    }
    for i in &item.influences {
        tags.push(Tag::new(i.label(), Tone::Info));
    }
    if let Some(n) = item.memory_strands {
        tags.push(Tag::new(format!("Memory strands {n}"), Tone::Info));
    }
    if let Some(t) = item.talisman_tier {
        tags.push(Tag::new(format!("Talisman tier {t}"), Tone::Accent));
    }
    if let Some(t) = item.unidentified_tier {
        tags.push(Tag::new(format!("Unidentified tier {t}"), Tone::Accent));
    }
    if let Some(c) = &item.corpse_type {
        tags.push(Tag::new(format!("{c} corpse"), Tone::Neutral));
    }
    if item.flags.relic {
        tags.push(Tag::new(match &item.foil_variation {
            Some(v) => format!("Foil ({v})"),
            None => "Foil".to_owned(),
        }, Tone::Accent));
    }
    let f = &item.flags;
    for (on, label, tone) in [
        (f.unidentified, "Unidentified", Tone::Warn),
        (f.fractured, "Fractured", Tone::Accent),
        (f.synthesised, "Synthesised", Tone::Info),
        (f.split, "Split", Tone::Neutral),
        (f.veiled, "Veiled", Tone::Info),
        (f.sanctified, "Sanctified", Tone::Info),
        (f.foulborn, if item.game == Game::Poe1 { "Foulborn" } else { "Cultivated" }, Tone::Info),
        (f.vestigial, "Vestigial", Tone::Info),
        (f.mirrored, "Mirrored", Tone::Info),
        (f.twice_corrupted, "Twice corrupted", Tone::Bad),
        (f.corrupted && !f.twice_corrupted, "Corrupted", Tone::Bad),
        (f.crafted, "Crafted", Tone::Neutral),
        (f.desecrated, "Desecrated", Tone::Info),
        (f.crucible, "Crucible", Tone::Info),
        (f.scourged, "Scourged", Tone::Info),
        (f.unmodifiable, "Unmodifiable", Tone::Warn),
    ] {
        if on {
            tags.push(Tag::new(label, tone));
        }
    }

    if let Some(dust) = sextant_core::dust_value(item) {
        let amount = if dust.amount >= 10_000 { format!("{}k", dust.amount / 1000) } else { dust.amount.to_string() };
        tags.push(Tag::new(format!("{}{amount} dust", if dust.exact { "" } else { "≈ " }), Tone::Neutral));
    }

    let mut props: Vec<(String, String)> = Vec::new();
    if let Some(d) = item.dps() {
        props.push(("Total DPS".into(), fmt1(d.total)));
        if d.physical > 0.0 {
            props.push(("Physical DPS".into(), fmt1(d.physical)));
        }
        if d.elemental > 0.0 {
            props.push(("Elemental DPS".into(), fmt1(d.elemental)));
        }
        if d.chaos > 0.0 {
            props.push(("Chaos DPS".into(), fmt1(d.chaos)));
        }
    }
    for p in &item.properties {
        if !p.value.is_empty() {
            // The header tags already show the item level, and some items list a line twice.
            if p.name != "Item Level" && !props.iter().any(|(n, v)| *n == p.name && *v == p.value) {
                props.push((p.name.clone(), p.value.clone()));
            }
        }
    }
    let r = &item.requirements;
    let reqs: Vec<String> = [("Level", r.level), ("Str", r.strength), ("Dex", r.dexterity), ("Int", r.intelligence)]
        .iter()
        .filter_map(|(k, v)| v.map(|v| format!("{k} {v}")))
        .collect();
    if !reqs.is_empty() {
        props.push(("Requires".into(), reqs.join(" · ")));
    }
    if let Some(n) = &item.note {
        props.push(("Note".into(), n.clone()));
    }
    if let Some(u) = &item.ultimatum {
        if let Some(c) = &u.challenge {
            props.push(("Challenge".into(), c.clone()));
        }
        if let Some(r) = &u.reward {
            props.push(("Reward".into(), r.clone()));
        }
        if let Some(s) = &u.sacrifice {
            props.push(("Sacrifice".into(), match u.sacrifice_count {
                Some(n) => format!("{s} ×{n}"),
                None => s.clone(),
            }));
        }
    }
    if let Some(s) = &item.sanctum {
        match (s.resolve, s.max_resolve) {
            (Some(r), Some(m)) => props.push(("Resolve".into(), format!("{r} / {m}"))),
            (Some(r), None) => props.push(("Resolve".into(), r.to_string())),
            (None, Some(m)) => props.push(("Maximum resolve".into(), m.to_string())),
            (None, None) => {}
        }
        if let Some(v) = s.inspiration {
            props.push(("Inspiration".into(), v.to_string()));
        }
        if let Some(v) = s.aureus {
            props.push(("Aureus".into(), v.to_string()));
        }
    }
    if let Some(xp) = item.stored_experience {
        props.push(("Stored experience".into(), format!("{xp:.0}")));
    }
    for room in &item.temple {
        props.push((if room.open { "Open room".into() } else { "Obstructed room".into() }, room.name.clone()));
    }

    let mods = item
        .modifiers
        .iter()
        .map(|m| {
            let info = m.info.as_ref();
            let kind = match (m.kind, info.and_then(|i| i.affix)) {
                (ModKind::Explicit, Some(Affix::Prefix)) => "prefix",
                (ModKind::Explicit, Some(Affix::Suffix)) => "suffix",
                (k, _) => k.label(),
            };
            let tier = info.and_then(|i| i.tier).map(|t| format!("T{t}")).or_else(|| info.and_then(|i| i.rank).map(|r| format!("R{r}"))).unwrap_or_default();
            // Roll quality: average position of each value inside its range.
            let mut fractions = Vec::new();
            let mut ranges = Vec::new();
            for (v, r) in m.values.iter().zip(&m.ranges) {
                if let Some(r) = r {
                    let span = r.max - r.min;
                    if span.abs() > f64::EPSILON {
                        fractions.push(((v - r.min) / span).clamp(0.0, 1.0) as f32);
                    }
                    ranges.push(format!("{}–{}", fmt1(r.min), fmt1(r.max)));
                }
            }
            let roll = (!fractions.is_empty()).then(|| fractions.iter().sum::<f32>() / fractions.len() as f32);
            ModView { text: m.text.replace('\n', " · "), kind: kind.into(), tier, roll, range: ranges.join(", ") }
        })
        .collect();

    // Maps, waystones and the like: the whole check, and its reported lines in the older list.
    let map = super::tools::check_item(item, rules);
    let warnings = map.as_ref().map(warnings_of).unwrap_or_default();

    let mut links = vec![("Wiki".to_owned(), wiki_url(item)), ("PoEDB".to_owned(), poedb_url(item))];
    if let Some(u) = craft_of_exile_url(item) {
        links.push(("Craft of Exile".to_owned(), u));
    }

    ItemView { name, base, rarity: rarity(&item.rarity), tags, props, mods, warnings, links, map }
}

/// The reported lines of a map check, dangers first: what the price tab's summary reads.
pub fn warnings_of(map: &MapCheckView) -> Vec<WarningView> {
    map.dangers.iter().chain(&map.good).map(|l| WarningView { text: l.text.clone(), note: l.label.clone(), tone: l.tone }).collect()
}

/// What building or editing a query's view needs besides the query.
#[derive(Clone, Copy, Default)]
pub struct ViewCtx<'a> {
    /// The trade site's filter list, once it has been loaded.
    pub schema: Option<&'a FilterSchema>,
    pub data: Option<&'a GameData>,
    /// Range and toggle filters the user added that hold no value yet; they stay visible.
    pub pinned: &'a [String],
}

/// A filter of the trade site that the panel has a control of its own for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    Range(&'static str),
    Toggle(&'static str),
    /// Sellers, listed, price, account, sale type, category, rarity: always on screen.
    Fixed,
}

/// Which of the panel's own controls stands for a filter of the site's list, if any.
pub fn typed_filter(game: Game, group: &str, id: &str) -> Option<Typed> {
    use Typed::*;
    let poe1 = game == Game::Poe1;
    Some(match (group, id) {
        ("status_filters", "status") => Fixed,
        ("type_filters", "category" | "rarity") => Fixed,
        ("trade_filters", "indexed" | "price" | "account" | "sale_type") => Fixed,
        ("trade_filters", "collapse") => Toggle("collapse"),
        ("trade_filters", "fee") => Range("fee"),
        ("weapon_filters", "dps") if poe1 => Range("dps"),
        ("weapon_filters", "pdps") if poe1 => Range("pdps"),
        ("weapon_filters", "edps") if poe1 => Range("edps"),
        ("weapon_filters", "aps") if poe1 => Range("aps"),
        ("weapon_filters", "crit") if poe1 => Range("crit"),
        ("armour_filters", "ar") if poe1 => Range("armour"),
        ("armour_filters", "ev") if poe1 => Range("evasion"),
        ("armour_filters", "es") if poe1 => Range("es"),
        ("armour_filters", "ward") if poe1 => Range("ward"),
        ("armour_filters", "block") if poe1 => Range("block"),
        ("equipment_filters", "dps") if !poe1 => Range("dps"),
        ("equipment_filters", "pdps") if !poe1 => Range("pdps"),
        ("equipment_filters", "edps") if !poe1 => Range("edps"),
        ("equipment_filters", "aps") if !poe1 => Range("aps"),
        ("equipment_filters", "crit") if !poe1 => Range("crit"),
        ("equipment_filters", "ar") if !poe1 => Range("armour"),
        ("equipment_filters", "ev") if !poe1 => Range("evasion"),
        ("equipment_filters", "es") if !poe1 => Range("es"),
        ("equipment_filters", "ward") if !poe1 => Range("ward"),
        ("equipment_filters", "block") if !poe1 => Range("block"),
        ("equipment_filters", "spirit") if !poe1 => Range("spirit"),
        ("equipment_filters", "rune_sockets") if !poe1 => Range("rune_sockets"),
        ("type_filters", "ilvl") if !poe1 => Range("ilvl"),
        ("type_filters", "quality") if !poe1 => Range("quality"),
        ("misc_filters", "ilvl") if poe1 => Range("ilvl"),
        ("misc_filters", "quality") if poe1 => Range("quality"),
        ("map_filters", "map_tier") => Range("map_tier"),
        ("map_filters", "area_level") if poe1 => Range("area_level"),
        ("misc_filters", "area_level") if !poe1 => Range("area_level"),
        ("map_filters", "map_blighted") if poe1 => Toggle("map_blighted"),
        ("map_filters", "map_uberblighted") if poe1 => Toggle("map_blight_ravaged"),
        ("misc_filters", "gem_level") => Range("gem_level"),
        ("misc_filters", "gem_sockets") if !poe1 => Range("gem_sockets"),
        ("misc_filters", "stack_size") => Range("stack"),
        ("misc_filters", "identified") => Toggle("identified"),
        ("misc_filters", "corrupted") => Toggle("corrupted"),
        ("misc_filters", "mirrored") => Toggle("mirrored"),
        ("misc_filters", "twice_corrupted") => Toggle("twice_corrupted"),
        ("misc_filters", "fractured_item") => Toggle("fractured"),
        ("misc_filters", "veiled") => Toggle("veiled"),
        ("misc_filters", "sanctified") if !poe1 => Toggle("sanctified"),
        ("misc_filters", "synthesised_item") if poe1 => Toggle("synthesised"),
        ("misc_filters", "searing_item") if poe1 => Toggle("searing_exarch"),
        ("misc_filters", "tangled_item") if poe1 => Toggle("eater_of_worlds"),
        ("misc_filters", "split") if poe1 => Toggle("split"),
        ("misc_filters", "mutated") if poe1 => Toggle("foulborn"),
        ("misc_filters", "gem_transfigured") if poe1 => Toggle("gem_transfigured"),
        _ => return None,
    })
}

/// Every filter of the site's list that can be added to a search, in the site's order. Filters
/// the panel always shows a control for are left out.
pub fn filter_catalog(schema: &FilterSchema) -> Vec<FilterChoice> {
    let mut out = Vec::new();
    for g in &schema.groups {
        let section = g.title.clone().unwrap_or_default();
        for f in &g.filters {
            if typed_filter(schema.game, &f.group, &f.id) == Some(Typed::Fixed) {
                continue;
            }
            out.push(FilterChoice { group: f.group.clone(), id: f.id.clone(), label: f.text.clone(), section: section.clone() });
        }
    }
    out
}

/// Options of an option filter of the schema as `(id, text)`; the site's "any" entry gets an
/// empty id. `fallback` is used while the schema is not loaded.
fn schema_options(ctx: &ViewCtx, group: &str, id: &str, fallback: &[(&str, &str)]) -> Vec<(String, String)> {
    match ctx.schema.and_then(|s| s.find(group, id)).filter(|f| !f.options.is_empty()) {
        Some(def) => def.options.iter().map(|o| (o.id.clone().unwrap_or_default(), o.text.clone())).collect(),
        None => fallback.iter().map(|(i, t)| ((*i).to_owned(), (*t).to_owned())).collect(),
    }
}

/// Buyout currency choices: id (empty = any) and label.
pub fn currency_choices(game: Game, ctx: &ViewCtx) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = match (ctx.schema, ctx.data) {
        (Some(schema), Some(data)) => price_currency_options(schema, data).into_iter().map(|o| (o.id.unwrap_or_default(), o.text)).collect(),
        _ => match game {
            Game::Poe1 => [("chaos_divine", "Chaos or Divine Orbs"), ("chaos", "Chaos Orb"), ("divine", "Divine Orb"), ("exalted", "Exalted Orb"), ("mirror", "Mirror of Kalandra")].iter().map(|(i, t)| ((*i).to_owned(), (*t).to_owned())).collect(),
            Game::Poe2 => [("exalted", "Exalted Orb"), ("chaos", "Chaos Orb"), ("divine", "Divine Orb")].iter().map(|(i, t)| ((*i).to_owned(), (*t).to_owned())).collect(),
        },
    };
    // The entry without an id is the site's "equivalent" default: any currency.
    match out.iter().position(|(id, _)| id.is_empty()) {
        Some(at) => {
            let any = out.remove(at);
            out.insert(0, (String::new(), format!("Any ({})", any.1)));
        }
        None => out.insert(0, (String::new(), "Any currency".into())),
    }
    out
}

const SALE_TYPES: &[(&str, &str)] = &[("", "Buyout or Fixed Price"), ("any", "Any"), ("priced_with_info", "Price with Note"), ("unpriced", "No Listed Price")];
const RARITIES: &[(&str, &str)] = &[("", "Any"), ("normal", "Normal"), ("magic", "Magic"), ("rare", "Rare"), ("unique", "Unique"), ("nonunique", "Any Non-Unique")];

fn sale_choices(ctx: &ViewCtx) -> Vec<(String, String)> {
    let mut out = schema_options(ctx, "trade_filters", "sale_type", SALE_TYPES);
    // The default (no id) first, so the chip reads as "unset" when nothing was chosen.
    if let Some(at) = out.iter().position(|(id, _)| id.is_empty()) {
        let d = out.remove(at);
        out.insert(0, d);
    }
    out
}

fn category_choices(ctx: &ViewCtx, current: Option<&str>) -> Vec<(String, String)> {
    let mut out = schema_options(ctx, "type_filters", "category", &[("", "Any")]);
    if let Some(c) = current.filter(|c| !out.iter().any(|(id, _)| id == c)) {
        out.push((c.to_owned(), c.to_owned()));
    }
    out
}

fn rarity_choices(ctx: &ViewCtx, current: Option<&str>) -> Vec<(String, String)> {
    let mut out = schema_options(ctx, "type_filters", "rarity", RARITIES);
    if let Some(c) = current.filter(|c| !out.iter().any(|(id, _)| id == c)) {
        out.push((c.to_owned(), c.to_owned()));
    }
    out
}

fn choice(id: &str, label: &str, options: &[(String, String)], current: &str) -> Choice {
    Choice { id: id.into(), label: label.into(), options: options.iter().map(|(_, t)| t.clone()).collect(), selected: options.iter().position(|(i, _)| i == current).unwrap_or(0) }
}

fn fmt_roll(r: &RollRange) -> String {
    format!("{}–{}", fmt1(r.min), fmt1(r.max))
}

fn stat_row(item: Option<&ParsedItem>, s: &StatFilter) -> StatRow {
    let tier = s.tier.map(|t| format!("T{t}")).or_else(|| match (s.source, item) {
        (StatSource::Modifier(i), Some(item)) => {
            let info = item.modifiers.get(i).and_then(|m| m.info.as_ref());
            info.and_then(|i| i.tier).map(|t| format!("T{t}")).or_else(|| info.and_then(|i| i.rank).map(|r| format!("R{r}")))
        }
        _ => None,
    });
    let have = if s.values.len() > 1 { s.values.iter().map(|v| fmt1(*v)).collect::<Vec<_>>().join("–") } else { s.values.first().copied().or(s.value).map(fmt1).unwrap_or_default() };
    let ranges: Vec<String> = s.ranges.iter().flatten().map(fmt_roll).collect();
    let roll = if !ranges.is_empty() && ranges.len() == s.values.len() { ranges.join(", ") } else { s.roll.as_ref().map(fmt_roll).unwrap_or_default() };
    StatRow {
        text: s.text.replace('\n', " · "),
        kind: match (s.kind, s.source) {
            (Some(k), _) => k.label().into(),
            (None, StatSource::Custom) => s.id.split('.').next().unwrap_or("stat").into(),
            (None, _) => "pseudo".into(),
        },
        tier: tier.unwrap_or_default(),
        enabled: s.enabled,
        min: s.min,
        max: s.max,
        value: s.value,
        searchable: s.searchable,
        reason: if s.searchable { String::new() } else { "The trade site has no filter for this modifier, so it is not part of the search.".into() },
        have,
        roll,
        group: s.group,
        weight: s.weight,
        custom: s.source == StatSource::Custom,
    }
}

fn filter_row(f: &TradeFilter, ctx: &ViewCtx) -> FilterRow {
    let def = ctx.schema.and_then(|s| s.find(&f.group, &f.id));
    let mut row = FilterRow {
        group: f.group.clone(),
        id: f.id.clone(),
        label: f.text.clone(),
        tip: def.and_then(|d| d.tip.clone()).unwrap_or_default(),
        // The site's "Any" has no id; it is kept so the choice can be taken back.
        options: def.map(|d| d.options.iter().map(|o| (o.id.clone().unwrap_or_default(), o.text.clone())).collect()).unwrap_or_default(),
        enabled: f.enabled,
        item_value: f.item_value,
        ..FilterRow::default()
    };
    let known = def.is_some_and(|d| d.kind == FilterKind::KnownItem);
    match &f.value {
        FilterValue::Range { min, max } => {
            row.editor = FilterEditor::Range;
            (row.min, row.max) = (*min, *max);
        }
        FilterValue::Option(o) if known => {
            row.editor = FilterEditor::KnownItem;
            row.text = o.clone();
        }
        FilterValue::Option(o) => {
            row.editor = FilterEditor::Option;
            row.option = o.clone();
            if !o.is_empty() && !row.options.iter().any(|(id, _)| id == o) {
                // Without the site's list (or for a value it does not list) the id is all there is.
                let text = match o.as_str() {
                    "true" => "Yes".to_owned(),
                    "false" => "No".to_owned(),
                    other => other.to_owned(),
                };
                row.options.push((o.clone(), text));
            }
        }
        FilterValue::OptionRange { option, min, max } => {
            row.editor = FilterEditor::OptionRange;
            row.option = option.clone().unwrap_or_default();
            (row.min, row.max) = (*min, *max);
        }
        FilterValue::Sockets(s) => {
            row.editor = FilterEditor::Sockets;
            row.sockets = [s.r, s.g, s.b, s.w];
            (row.min, row.max) = (s.min, s.max);
        }
        FilterValue::Input(t) => {
            row.editor = FilterEditor::Input;
            row.text = t.clone();
        }
    }
    row
}

/// Builds the editable filter list for a query. `item` is the item the query was suggested
/// for, when there is one (a market search has none).
pub fn query_view(item: Option<&ParsedItem>, q: &PriceQuery, ctx: &ViewCtx) -> QueryView {
    let stats = q.stats.iter().map(|s| stat_row(item, s)).collect();

    let at_max_quality = item.is_some_and(|i| i.max_quality_factor() > 1.0);
    let ranges = range_fields(&q.filters)
        .into_iter()
        .filter(|(id, _, r)| r.enabled || r.min.is_some() || r.max.is_some() || ctx.pinned.iter().any(|p| p == id))
        .map(|(id, label, r)| RangeFilter {
            id: id.into(),
            // The number differs from the one on the item; say why.
            label: if at_max_quality && matches!(id, "dps" | "pdps" | "armour" | "evasion" | "es" | "ward") { format!("{label} at 20% quality") } else { label.into() }, enabled: r.enabled, min: r.min, max: r.max })
        .collect();

    let gear = item.is_some_and(|i| i.rarity.is_gear());
    let mut toggles: Vec<Toggle> = toggle_fields(&q.filters)
        .into_iter()
        .filter(|(id, _, v)| v.is_some() || (gear && matches!(*id, "corrupted" | "mirrored")) || ctx.pinned.iter().any(|p| p == id))
        .map(|(id, label, state)| Toggle { id: id.into(), label: label.into(), state })
        .collect();
    toggles.push(Toggle { id: "collapse".into(), label: "One listing per seller".into(), state: q.filters.collapse_by_account.then_some(true) });

    let statuses: Vec<(String, String)> = ListingStatus::ALL.iter().map(|s| (s.option().to_owned(), s.label().to_owned())).collect();
    let mut listed: Vec<(String, String)> = vec![(String::new(), "Any time".into())];
    listed.extend(ListedWithin::ALL.iter().map(|w| (w.option().to_owned(), w.label().to_owned())));
    let f = &q.filters;
    let category = f.category.as_deref().filter(|_| f.use_category);
    let choices = vec![
        choice("status", "Sellers", &statuses, q.status.option()),
        choice("listed", "Listed", &listed, f.listed_within.map(|w| w.option()).unwrap_or("")),
        choice("currency", "Price in", &currency_choices(q.game, ctx), f.price.currency.as_deref().unwrap_or("")),
        choice("sale", "Sale type", &sale_choices(ctx), f.sale_type.as_deref().unwrap_or("")),
        choice("rarity", "Rarity", &rarity_choices(ctx, f.rarity.as_deref()), f.rarity.as_deref().unwrap_or("")),
        choice("category", "Category", &category_choices(ctx, f.category.as_deref()), category.unwrap_or("")),
    ];

    let groups = q
        .stat_groups
        .iter()
        .map(|g| StatGroupRow {
            kind: StatGroupKind::ALL.iter().position(|k| *k == g.kind).unwrap_or(0),
            label: g.kind.label().into(),
            has_value: g.kind.has_value(),
            weighted: g.kind.weighted(),
            min: g.min,
            max: g.max,
            enabled: g.enabled,
        })
        .collect();

    let bulk = q.is_exchange();
    let exchange = q.exchange.as_ref().map(|ex| ExchangeOptions { have: ex.have.join(", "), quantity: ex.quantity, include_unfulfillable: ex.include_unfulfillable, collapse: ex.collapse_by_account });
    QueryView {
        profiles: if bulk || item.is_none() { Vec::new() } else { profile_names() },
        profile: Profile::ALL.iter().position(|p| *p == q.profile).unwrap_or(0),
        stats: if bulk { Vec::new() } else { stats },
        toggles: if bulk { Vec::new() } else { toggles },
        ranges: if bulk { Vec::new() } else { ranges },
        choices: if bulk { choices.into_iter().take(1).collect() } else { choices },
        bulk,
        groups: if bulk { Vec::new() } else { groups },
        group_kinds: StatGroupKind::ALL.iter().map(|k| k.label().to_owned()).collect(),
        filters: if bulk { Vec::new() } else { f.extra.iter().map(|x| filter_row(x, ctx)).collect() },
        price_min: f.price.min,
        price_max: f.price.max,
        account: f.account.clone().unwrap_or_default(),
        exchange,
    }
}

/// Applies the user's edits (in `view` index order) to the query the view was built from.
/// Fails only when a bulk exchange currency the user typed is not one the exchange lists.
/// `usual`: the currencies the user pays with when "pay with" is left empty.
pub fn apply_edits(q: &mut PriceQuery, view: &QueryView, edits: &QueryEdits, ctx: &ViewCtx, usual: &[String]) -> Result<(), String> {
    if let (Some(ex), Some(e)) = (q.exchange.as_mut(), edits.exchange.as_ref()) {
        if e.have.trim() != ex.have.join(", ") {
            let Some(data) = ctx.data else { return Err("The game's currency list is still loading; try again in a moment.".into()) };
            ex.have = resolve_exchange_paying(data, &e.have, &ex.want.join(","), usual).map_err(|e| e.to_string())?.have;
        }
        // The quantity starts as the stack being priced, which scales offers without asking
        // sellers for that much stock: only a quantity the user typed sets a minimum, the
        // stack's own number typed again included.
        if edits.quantity_typed || e.quantity != ex.quantity {
            ex.want_quantity(e.quantity);
        }
        ex.include_unfulfillable = e.include_unfulfillable;
        ex.collapse_by_account = e.collapse;
    }
    if !view.bulk {
        for (i, (s, (enabled, min, max))) in q.stats.iter_mut().zip(&edits.stats).enumerate() {
            s.enabled = *enabled && s.searchable;
            s.min = *min;
            s.max = *max;
            if let Some(w) = edits.weights.get(i) {
                s.weight = *w;
            }
        }
        // The default group is always an enabled "and" without a value.
        for (g, (enabled, min, max)) in q.stat_groups.iter_mut().zip(&edits.groups).skip(1) {
            g.enabled = *enabled;
            (g.min, g.max) = if g.kind.has_value() { (*min, *max) } else { (None, None) };
        }
        for ((f, row), e) in q.filters.extra.iter_mut().zip(&view.filters).zip(&edits.filters) {
            // An option filter set to the site's "Any" filters nothing.
            f.enabled = e.enabled && !(matches!(f.value, FilterValue::Option(_)) && row.editor != FilterEditor::KnownItem && e.option.is_empty());
            f.value = match (&f.value, row.editor) {
                (FilterValue::Range { .. }, _) => FilterValue::Range { min: e.min, max: e.max },
                (FilterValue::Option(_), FilterEditor::KnownItem) => FilterValue::Option(e.text.trim().to_owned()),
                (FilterValue::Option(_), _) => FilterValue::Option(e.option.clone()),
                (FilterValue::OptionRange { .. }, _) => FilterValue::OptionRange { option: (!e.option.is_empty()).then(|| e.option.clone()), min: e.min, max: e.max },
                (FilterValue::Sockets(_), _) => FilterValue::Sockets(SocketFilter { r: e.sockets[0], g: e.sockets[1], b: e.sockets[2], w: e.sockets[3], min: e.min, max: e.max }),
                (FilterValue::Input(_), _) => FilterValue::Input(e.text.trim().to_owned()),
            };
        }
        q.filters.price.min = edits.price_min;
        q.filters.price.max = edits.price_max;
        q.filters.account = Some(edits.account.trim().to_owned()).filter(|a| !a.is_empty());
    }
    for (r, (enabled, min, max)) in view.ranges.iter().zip(&edits.ranges) {
        set_range(&mut q.filters, &r.id, CoreRange { enabled: *enabled && (min.is_some() || max.is_some()), min: *min, max: *max });
    }
    for (t, state) in view.toggles.iter().zip(&edits.toggles) {
        if t.id == "collapse" {
            q.filters.collapse_by_account = *state == Some(true);
        } else {
            set_toggle(&mut q.filters, &t.id, *state);
        }
    }
    let pick = |options: &[(String, String)], selected: usize| options.get(selected).map(|(id, _)| id.clone()).filter(|id| !id.is_empty());
    for (c, selected) in view.choices.iter().zip(&edits.choices) {
        match c.id.as_str() {
            "status" => {
                if let Some(s) = ListingStatus::ALL.get(*selected) {
                    q.status = *s;
                }
            }
            "listed" => q.filters.listed_within = selected.checked_sub(1).and_then(|i| ListedWithin::ALL.get(i)).copied(),
            "currency" => q.filters.price.currency = pick(&currency_choices(q.game, ctx), *selected),
            "sale" => q.filters.sale_type = pick(&sale_choices(ctx), *selected),
            "rarity" => q.filters.rarity = pick(&rarity_choices(ctx, q.filters.rarity.as_deref()), *selected),
            "category" => {
                let chosen = pick(&category_choices(ctx, q.filters.category.as_deref()), *selected);
                q.filters.use_category = chosen.is_some();
                if chosen.is_some() {
                    q.filters.category = chosen;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Applies a structural change to a query. `pinned` collects the range and toggle filters the
/// user added, so they stay on screen while still empty.
pub fn apply_op(q: &mut PriceQuery, op: &QueryOp, ctx: &ViewCtx, pinned: &mut Vec<String>) -> Result<(), String> {
    match op {
        QueryOp::AddStat(id, option) => {
            let entry = ctx.data.and_then(|d| d.stat_option(id, *option)).ok_or("That stat is no longer in the trade site's list.")?;
            if q.stats.iter().any(|s| s.id == entry.id && s.option == entry.option && s.source == StatSource::Custom) {
                return Err("That stat is already in the search.".into());
            }
            q.add_stat(entry);
        }
        QueryOp::RemoveStat(i) => {
            if q.stats.get(*i).is_some_and(|s| s.source == StatSource::Custom) {
                q.stats.remove(*i);
            }
        }
        QueryOp::AddGroup(kind) => {
            let kind = *StatGroupKind::ALL.get(*kind).ok_or("Unknown group type.")?;
            q.add_stat_group(kind);
        }
        QueryOp::RemoveGroup(g) => q.remove_stat_group(*g),
        QueryOp::GroupKind { group, kind } => {
            let kind = *StatGroupKind::ALL.get(*kind).ok_or("Unknown group type.")?;
            if let Some(g) = q.stat_groups.get_mut(*group).filter(|_| *group > 0) {
                g.kind = kind;
                if !kind.has_value() {
                    (g.min, g.max) = (None, None);
                }
            }
        }
        QueryOp::StatGroup { stat, group } => q.set_stat_group(*stat, *group),
        QueryOp::AddFilter { group, id } => match typed_filter(q.game, group, id) {
            Some(Typed::Fixed) => {}
            Some(Typed::Range(key)) => {
                if !pinned.iter().any(|p| p == key) {
                    pinned.push(key.to_owned());
                }
                if let Some((_, _, mut r)) = range_fields(&q.filters).into_iter().find(|(k, _, _)| *k == key) {
                    r.enabled = true;
                    set_range(&mut q.filters, key, r);
                }
            }
            Some(Typed::Toggle(key)) => {
                if key == "collapse" {
                    q.filters.collapse_by_account = true;
                } else {
                    if !pinned.iter().any(|p| p == key) {
                        pinned.push(key.to_owned());
                    }
                    if toggle_fields(&q.filters).into_iter().any(|(k, _, v)| k == key && v.is_none()) {
                        set_toggle(&mut q.filters, key, Some(true));
                    }
                }
            }
            None => {
                let def = ctx.schema.and_then(|s| s.find(group, id)).ok_or("The trade site's filter list is still loading. Try again in a moment.")?;
                if q.filter(group, id).is_some() {
                    return Err(format!("“{}” is already in the search.", def.text));
                }
                // A yes/no filter starts at "yes": that is why someone adds it.
                let value = match def.kind {
                    FilterKind::Option if def.options.iter().any(|o| o.id.as_deref() == Some("true")) => FilterValue::bool(true),
                    FilterKind::Option => def.options.iter().find_map(|o| o.id.clone()).map(FilterValue::Option).unwrap_or_else(|| def.empty_value()),
                    _ => def.empty_value(),
                };
                if !q.set_filter(def, value) {
                    return Err(format!("“{}” could not be added.", def.text));
                }
            }
        },
        QueryOp::RemoveFilter(i) => {
            if *i < q.filters.extra.len() {
                q.filters.extra.remove(*i);
            }
        }
    }
    Ok(())
}
