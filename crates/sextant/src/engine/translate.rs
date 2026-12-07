//! Turns the core crate's item and query types into the plain view models the UI draws, and
//! applies the user's edits back onto a query.

use sextant_core::{
    Affix, DangerRule, ListedWithin, ListingStatus, MiscFilters, ModKind, ParsedItem, PriceQuery, Profile, RangeFilter as CoreRange, Rarity as CoreRarity,
    Severity, analyze_map_mods, craft_of_exile_url, poedb_url, wiki_url,
};
use sextant_core::Game;

use crate::ui::model::*;

/// Numeric filters: id, label, field.
macro_rules! range_table {
    ($($id:literal, $label:literal, $field:ident;)*) => {
        fn range_fields(f: &MiscFilters) -> Vec<(&'static str, &'static str, CoreRange)> {
            vec![$(($id, $label, f.$field)),*]
        }
        fn set_range(f: &mut MiscFilters, id: &str, r: CoreRange) {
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
}

const STATUSES: [(ListingStatus, &str); 4] = [
    (ListingStatus::Online, "online"),
    (ListingStatus::Available, "online + instant"),
    (ListingStatus::Securable, "instant buyout"),
    (ListingStatus::Any, "any"),
];

const LISTED: [(Option<ListedWithin>, &str); 6] = [
    (None, "any time"),
    (Some(ListedWithin::Day1), "1 day"),
    (Some(ListedWithin::Days3), "3 days"),
    (Some(ListedWithin::Week1), "1 week"),
    (Some(ListedWithin::Weeks2), "2 weeks"),
    (Some(ListedWithin::Month1), "1 month"),
];

fn price_currencies(game: Game) -> &'static [(&'static str, &'static str)] {
    match game {
        Game::Poe1 => &[("", "any"), ("chaos_divine", "chaos or divine"), ("chaos", "chaos"), ("divine", "divine")],
        Game::Poe2 => &[("", "any"), ("exalted", "exalted"), ("chaos", "chaos"), ("divine", "divine")],
    }
}

/// Parses the config's `listed_within` value.
pub fn listed_within_from(s: &str) -> Option<ListedWithin> {
    match s.trim().to_lowercase().as_str() {
        "1day" | "1 day" | "day" => Some(ListedWithin::Day1),
        "3days" | "3 days" => Some(ListedWithin::Days3),
        "1week" | "1 week" | "week" => Some(ListedWithin::Week1),
        "2weeks" | "2 weeks" => Some(ListedWithin::Weeks2),
        "1month" | "1 month" | "month" => Some(ListedWithin::Month1),
        _ => None,
    }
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

fn rarity(r: &CoreRarity) -> Rarity {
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
            tags.push(Tag::new(format!("{} rune sockets", s.rune_sockets), Tone::Neutral));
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
    let f = &item.flags;
    for (on, label, tone) in [
        (f.unidentified, "Unidentified", Tone::Warn),
        (f.fractured, "Fractured", Tone::Accent),
        (f.synthesised, "Synthesised", Tone::Info),
        (f.split, "Split", Tone::Neutral),
        (f.veiled, "Veiled", Tone::Info),
        (f.sanctified, "Sanctified", Tone::Info),
        (f.foulborn, "Foulborn", Tone::Info),
        (f.mirrored, "Mirrored", Tone::Info),
        (f.twice_corrupted, "Twice corrupted", Tone::Bad),
        (f.corrupted && !f.twice_corrupted, "Corrupted", Tone::Bad),
    ] {
        if on {
            tags.push(Tag::new(label, tone));
        }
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

    let warnings = if item.map.is_some() || item.item_class.as_deref().is_some_and(|c| c.contains("Map") || c.contains("Waystone") || c.contains("Tablet")) {
        analyze_map_mods(item, rules)
            .into_iter()
            .map(|w| WarningView {
                text: w.text.replace('\n', " · "),
                note: w.label,
                tone: match w.severity {
                    Severity::Deadly => Tone::Bad,
                    Severity::Warning => Tone::Warn,
                    Severity::Info => Tone::Info,
                },
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut links = vec![("Wiki".to_owned(), wiki_url(item)), ("PoEDB".to_owned(), poedb_url(item))];
    if let Some(u) = craft_of_exile_url(item) {
        links.push(("Craft of Exile".to_owned(), u));
    }

    ItemView { name, base, rarity: rarity(&item.rarity), tags, props, mods, warnings, links }
}

/// Builds the editable filter list for a suggested query.
pub fn query_view(item: &ParsedItem, q: &PriceQuery) -> QueryView {
    let stats = q
        .stats
        .iter()
        .map(|s| {
            let tier = match s.source {
                sextant_core::StatSource::Modifier(i) => item.modifiers.get(i).and_then(|m| m.info.as_ref()).and_then(|i| i.tier).map(|t| format!("T{t}")).unwrap_or_default(),
                _ => String::new(),
            };
            StatRow {
                text: s.text.replace('\n', " · "),
                kind: s.kind.map(|k| k.label()).unwrap_or("pseudo").into(),
                tier,
                enabled: s.enabled,
                min: s.min,
                max: s.max,
                value: s.value,
                searchable: true,
            }
        })
        .collect();

    let ranges = range_fields(&q.filters)
        .into_iter()
        .filter(|(_, _, r)| r.enabled || r.min.is_some() || r.max.is_some())
        .map(|(id, label, r)| RangeFilter { id: id.into(), label: label.into(), enabled: r.enabled, min: r.min, max: r.max })
        .collect();

    let gear = item.rarity.is_gear();
    let toggles = toggle_fields(&q.filters)
        .into_iter()
        .filter(|(id, _, v)| v.is_some() || (gear && matches!(*id, "corrupted" | "mirrored")))
        .map(|(id, label, state)| Toggle { id: id.into(), label: label.into(), state })
        .collect();

    let currencies = price_currencies(q.game);
    let cur = q.filters.price.currency.as_deref().unwrap_or("");
    let choices = vec![
        Choice {
            id: "status".into(),
            label: "Sellers".into(),
            options: STATUSES.iter().map(|(_, l)| (*l).to_owned()).collect(),
            selected: STATUSES.iter().position(|(s, _)| *s == q.status).unwrap_or(0),
        },
        Choice {
            id: "listed".into(),
            label: "Listed".into(),
            options: LISTED.iter().map(|(_, l)| (*l).to_owned()).collect(),
            selected: LISTED.iter().position(|(w, _)| *w == q.filters.listed_within).unwrap_or(0),
        },
        Choice {
            id: "currency".into(),
            label: "Price in".into(),
            options: currencies.iter().map(|(_, l)| (*l).to_owned()).collect(),
            selected: currencies.iter().position(|(id, _)| *id == cur).unwrap_or(0),
        },
    ];

    let bulk = q.is_exchange();
    QueryView {
        profiles: if bulk { Vec::new() } else { profile_names() },
        profile: Profile::ALL.iter().position(|p| *p == q.profile).unwrap_or(0),
        stats: if bulk { Vec::new() } else { stats },
        toggles: if bulk { Vec::new() } else { toggles },
        ranges: if bulk { Vec::new() } else { ranges },
        choices: if bulk { choices.into_iter().take(1).collect() } else { choices },
        bulk,
    }
}

/// Applies the user's edits (in `view` index order) to the query the view was built from.
pub fn apply_edits(q: &mut PriceQuery, view: &QueryView, edits: &QueryEdits) {
    if !view.bulk {
        for (s, (enabled, min, max)) in q.stats.iter_mut().zip(&edits.stats) {
            s.enabled = *enabled;
            s.min = *min;
            s.max = *max;
        }
    }
    for (r, (enabled, min, max)) in view.ranges.iter().zip(&edits.ranges) {
        set_range(&mut q.filters, &r.id, CoreRange { enabled: *enabled && (min.is_some() || max.is_some()), min: *min, max: *max });
    }
    for (t, state) in view.toggles.iter().zip(&edits.toggles) {
        set_toggle(&mut q.filters, &t.id, *state);
    }
    for (c, selected) in view.choices.iter().zip(&edits.choices) {
        match c.id.as_str() {
            "status" => {
                if let Some((s, _)) = STATUSES.get(*selected) {
                    q.status = *s;
                }
            }
            "listed" => {
                if let Some((w, _)) = LISTED.get(*selected) {
                    q.filters.listed_within = *w;
                }
            }
            "currency" => {
                if let Some((id, _)) = price_currencies(q.game).get(*selected) {
                    q.filters.price.currency = (!id.is_empty()).then(|| (*id).to_owned());
                }
            }
            _ => {}
        }
    }
}
