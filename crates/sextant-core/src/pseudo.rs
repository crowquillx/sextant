//! Pseudo stat totals (total resistances, life, attributes...) computed from an item's modifiers.

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::data::{GameData, StatEntry, template_key};
use crate::item::{Affix, Influence, ModKind, Modifier, ParsedItem, Rarity};
use crate::stats::{Seg, tokenize};

/// What a pseudo stat expresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PseudoKind {
    /// Sum of modifier values (`+#% total Elemental Resistance`).
    #[default]
    Total,
    /// Number of modifiers of some kind (`# Empty Prefix Modifiers`).
    Count,
    /// A property of the item expressed as a stat (`More Maps: #%`, `Quality (Resistance Modifiers): #%`).
    Property,
    /// A yes/no or option fact (`Has Room: ...`, `Has Logbook Faction: ...`, eldritch implicit tier).
    Flag,
}

/// One pseudo total of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PseudoStat {
    /// Trade id, e.g. `pseudo.pseudo_total_elemental_resistance`.
    pub id: String,
    /// Trade text, e.g. `+#% total Elemental Resistance`.
    pub text: String,
    /// Summed value.
    pub value: f64,
    /// Indices into `ParsedItem::modifiers` of the modifiers this pseudo absorbs: a search on the
    /// pseudo makes a separate filter on them redundant.
    pub sources: Vec<usize>,
    /// Every modifier that contributes to `value`, including those that also matter on their own
    /// (strength adds to total life but is not replaced by it).
    pub contributors: Vec<usize>,
    /// Option id for option-type pseudo stats (temple rooms, eldritch implicit tiers).
    pub option: Option<i64>,
    pub kind: PseudoKind,
}

/// One summing rule: `parts` are `(normalised stat text, weight, keep)`. A kept part contributes to the
/// total without being absorbed by it.
struct Rule {
    id: &'static str,
    parts: Vec<(String, f64, bool)>,
    /// When set, the rule only applies if a modifier with this text is present.
    required: Option<&'static str>,
}

fn rule(id: &'static str, parts: &[(&str, f64)]) -> Rule {
    Rule { id, parts: parts.iter().map(|(t, w)| (t.to_string(), *w, false)).collect(), required: None }
}

fn rule_req(id: &'static str, required: &'static str, extra: &[&str]) -> Rule {
    let mut parts = vec![(required.to_string(), 1.0, false)];
    parts.extend(extra.iter().map(|t| (t.to_string(), 1.0, true)));
    Rule { id, parts, required: Some(required) }
}

/// `(stat text, elements it grants, grants chaos)`.
const RESISTANCES: &[(&str, &[&str], bool)] = &[
    ("#% to all resistances", &["fire", "cold", "lightning"], true),
    ("#% to all elemental resistances", &["fire", "cold", "lightning"], false),
    ("#% to fire resistance", &["fire"], false),
    ("#% to cold resistance", &["cold"], false),
    ("#% to lightning resistance", &["lightning"], false),
    ("#% to fire and cold resistances", &["fire", "cold"], false),
    ("#% to fire and lightning resistances", &["fire", "lightning"], false),
    ("#% to cold and lightning resistances", &["cold", "lightning"], false),
    ("#% to chaos resistance", &[], true),
    ("#% to fire and chaos resistances", &["fire"], true),
    ("#% to cold and chaos resistances", &["cold"], true),
    ("#% to lightning and chaos resistances", &["lightning"], true),
];

/// `(stat text, attributes it grants)`.
const ATTRIBUTES: &[(&str, &[&str])] = &[
    ("# to all attributes", &["str", "dex", "int"]),
    ("# to strength", &["str"]),
    ("# to dexterity", &["dex"]),
    ("# to intelligence", &["int"]),
    ("# to strength and dexterity", &["str", "dex"]),
    ("# to strength and intelligence", &["str", "int"]),
    ("# to dexterity and intelligence", &["dex", "int"]),
];

const DAMAGE_TYPES: [&str; 5] = ["physical", "fire", "cold", "lightning", "chaos"];
const ELEMENTS: [&str; 3] = ["fire", "cold", "lightning"];

/// Gem tags with a `+# total to Level of Socketed <Tag> Gems` pseudo: `(id part, text part)`.
const GEM_LEVEL_TAGS: &[(&str, &str)] = &[
    ("elemental", "elemental"),
    ("fire", "fire"),
    ("cold", "cold"),
    ("lightning", "lightning"),
    ("chaos", "chaos"),
    ("spell", "spell"),
    ("projectile", "projectile"),
    ("bow", "bow"),
    ("melee", "melee"),
    ("minion", "minion"),
    ("strength", "strength"),
    ("dexterity", "dexterity"),
    ("intelligence", "intelligence"),
    ("aura", "aura"),
    ("movement", "movement"),
    ("curse", "curse"),
    ("vaal", "vaal"),
    ("support", "support"),
    ("skill", "skill"),
    ("warcry", "warcry"),
    ("golem", "golem"),
];

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// The summing rules of one game, in priority order.
fn rules(game: Game) -> &'static [Rule] {
    static POE1: std::sync::OnceLock<Vec<Rule>> = std::sync::OnceLock::new();
    static POE2: std::sync::OnceLock<Vec<Rule>> = std::sync::OnceLock::new();
    match game {
        Game::Poe1 => POE1.get_or_init(|| build_rules(Game::Poe1)),
        Game::Poe2 => POE2.get_or_init(|| build_rules(Game::Poe2)),
    }
}

fn build_rules(game: Game) -> Vec<Rule> {
    let res = |id: &'static str, weight: &dyn Fn(&[&str], bool) -> f64| Rule {
        id,
        parts: RESISTANCES.iter().map(|(t, el, chaos)| (t.to_string(), weight(el, *chaos), false)).filter(|p| p.1 > 0.0).collect(),
        required: None,
    };
    let has = |el: &[&str], name: &str| if el.contains(&name) { 1.0 } else { 0.0 };
    let attr = |id: &'static str, name: &'static str| Rule {
        id,
        parts: ATTRIBUTES.iter().filter(|(_, a)| a.contains(&name)).map(|(t, _)| (t.to_string(), 1.0, false)).collect(),
        required: None,
    };
    // Attributes feed life and mana: 1 life per 2 strength in PoE1, 2 life per strength in PoE2 (same for
    // intelligence and mana). The trade site's totals include it, as do Awakened PoE Trade and Exiled Exchange 2.
    let per_attribute = match game {
        Game::Poe1 => 0.5,
        Game::Poe2 => 2.0,
    };
    let with_attribute = |id: &'static str, flat: &'static str, name: &'static str| {
        let mut parts = vec![(flat.to_string(), 1.0, false)];
        parts.extend(ATTRIBUTES.iter().filter(|(_, a)| a.contains(&name)).map(|(t, _)| (t.to_string(), per_attribute, true)));
        Rule { id, parts, required: Some(flat) }
    };

    let mut r = vec![
        res("pseudo.pseudo_total_elemental_resistance", &|el, _| el.len() as f64),
        res("pseudo.pseudo_total_resistance", &|el, chaos| el.len() as f64 + if chaos { 1.0 } else { 0.0 }),
        res("pseudo.pseudo_total_fire_resistance", &|el, _| has(el, "fire")),
        res("pseudo.pseudo_total_cold_resistance", &|el, _| has(el, "cold")),
        res("pseudo.pseudo_total_lightning_resistance", &|el, _| has(el, "lightning")),
        res("pseudo.pseudo_total_chaos_resistance", &|_, chaos| if chaos { 1.0 } else { 0.0 }),
        rule("pseudo.pseudo_total_all_elemental_resistances", &[("#% to all elemental resistances", 1.0), ("#% to all resistances", 1.0)]),
        with_attribute("pseudo.pseudo_total_life", "# to maximum life", "str"),
        with_attribute("pseudo.pseudo_total_mana", "# to maximum mana", "int"),
        rule("pseudo.pseudo_total_energy_shield", &[("# to maximum energy shield", 1.0)]),
        rule("pseudo.pseudo_increased_energy_shield", &[("#% increased maximum energy shield", 1.0)]),
        attr("pseudo.pseudo_total_strength", "str"),
        attr("pseudo.pseudo_total_dexterity", "dex"),
        attr("pseudo.pseudo_total_intelligence", "int"),
        rule("pseudo.pseudo_total_all_attributes", &[("# to all attributes", 1.0)]),
        Rule {
            id: "pseudo.pseudo_total_attributes",
            parts: ATTRIBUTES.iter().map(|(t, a)| (t.to_string(), a.len() as f64, false)).collect(),
            required: None,
        },
        rule("pseudo.pseudo_increased_movement_speed", &[("#% increased movement speed", 1.0)]),
        // Path of Exile writes the same stat as "+#% to Item Rarity" now; Path of Exile 2 and
        // older items as "increased Rarity of Items found".
        rule("pseudo.pseudo_increased_rarity", &[("#% increased rarity of items found", 1.0), ("#% to item rarity", 1.0)]),
        rule("pseudo.pseudo_total_attack_speed", &[("#% increased attack speed", 1.0)]),
        rule("pseudo.pseudo_total_cast_speed", &[("#% increased cast speed", 1.0)]),
        rule("pseudo.pseudo_increased_physical_damage", &[("#% increased global physical damage", 1.0)]),
        rule("pseudo.pseudo_global_critical_strike_chance", &[("#% increased global critical strike chance", 1.0)]),
        rule_req("pseudo.pseudo_critical_strike_chance_for_spells", "#% increased spell critical strike chance", &["#% increased global critical strike chance"]),
        rule("pseudo.pseudo_global_critical_strike_multiplier", &[("#% to global critical strike multiplier", 1.0)]),
        rule("pseudo.pseudo_increased_elemental_damage", &[("#% increased elemental damage", 1.0)]),
        rule("pseudo.pseudo_increased_spell_damage", &[("#% increased spell damage", 1.0)]),
        rule_req("pseudo.pseudo_increased_elemental_damage_with_attack_skills", "#% increased elemental damage with attack skills", &["#% increased elemental damage"]),
        rule_req("pseudo.pseudo_increased_burning_damage", "#% increased burning damage", &["#% increased fire damage", "#% increased elemental damage"]),
        rule("pseudo.pseudo_total_life_regen", &[("regenerate # life per second", 1.0)]),
        rule("pseudo.pseudo_percent_life_regen", &[("regenerate #% of life per second", 1.0)]),
        rule("pseudo.pseudo_physical_attack_damage_leeched_as_life", &[("#% of physical attack damage leeched as life", 1.0)]),
        rule("pseudo.pseudo_physical_attack_damage_leeched_as_mana", &[("#% of physical attack damage leeched as mana", 1.0)]),
        rule("pseudo.pseudo_increased_mana_regen", &[("#% increased mana regeneration rate", 1.0)]),
        rule("pseudo.pseudo_total_additional_gem_levels", &[("# to level of socketed gems", 1.0)]),
    ];

    for el in ELEMENTS {
        let own = leak(format!("#% increased {el} damage"));
        r.push(rule_req(leak(format!("pseudo.pseudo_increased_{el}_damage")), own, &["#% increased elemental damage"]));
        r.push(rule_req(
            leak(format!("pseudo.pseudo_increased_{el}_spell_damage")),
            leak(format!("#% increased {el} spell damage")),
            &["#% increased spell damage"],
        ));
        r.push(rule_req(
            leak(format!("pseudo.pseudo_increased_{el}_damage_with_attack_skills")),
            leak(format!("#% increased {el} damage with attack skills")),
            &[own, "#% increased elemental damage", "#% increased elemental damage with attack skills"],
        ));
    }

    // Added damage. The generic stat counts for attacks and spells alike.
    for (suffix, id_suffix) in [("", ""), (" to attacks", "_to_attacks"), (" to spells", "_to_spells")] {
        let text = |ty: &str| format!("adds # to # {ty} damage{suffix}");
        let generic = |ty: &str| format!("adds # to # {ty} damage");
        let mut all: Vec<(String, f64, bool)> = Vec::new();
        let mut elemental: Vec<(String, f64, bool)> = Vec::new();
        for ty in DAMAGE_TYPES {
            let mut parts = vec![(text(ty), 1.0, false)];
            if !suffix.is_empty() {
                parts.push((generic(ty), 1.0, true));
            }
            all.extend(parts.iter().cloned());
            if ELEMENTS.contains(&ty) {
                elemental.extend(parts.iter().cloned());
            }
            r.push(Rule { id: leak(format!("pseudo.pseudo_adds_{ty}_damage{id_suffix}")), parts, required: None });
        }
        r.push(Rule { id: leak(format!("pseudo.pseudo_adds_elemental_damage{id_suffix}")), parts: elemental, required: None });
        r.push(Rule { id: leak(format!("pseudo.pseudo_adds_damage{id_suffix}")), parts: all, required: None });
    }

    // Socketed gem levels: the specific stat plus everything broader that also applies to such gems.
    for (id_part, tag) in GEM_LEVEL_TAGS {
        let own = leak(format!("# to level of socketed {tag} gems"));
        let mut extra = vec!["# to level of socketed gems"];
        if ELEMENTS.contains(tag) {
            extra.push("# to level of socketed elemental gems");
        }
        r.push(rule_req(leak(format!("pseudo.pseudo_total_additional_{id_part}_gem_levels")), own, &extra));
    }
    r
}

/// Ids of the pseudo stats this crate computes by summing modifiers, in priority order.
pub fn supported_pseudo_ids() -> impl Iterator<Item = &'static str> {
    let mut ids: Vec<&'static str> = Vec::new();
    for game in Game::ALL {
        for r in rules(game) {
            if !ids.contains(&r.id) {
                ids.push(r.id);
            }
        }
    }
    ids.into_iter()
}

/// Every pseudo stat id of the stats documents this crate can produce for some item, whether by
/// summing modifiers, counting them, or from item properties. Ids not listed here can still be
/// searched by adding the stat to a query by hand.
pub fn is_supported_pseudo(id: &str) -> bool {
    const OTHER: &[&str] = &[
        "pseudo.pseudo_count_resistances",
        "pseudo.pseudo_count_elemental_resistances",
        "pseudo.pseudo_number_of_enchant_mods",
        "pseudo.pseudo_number_of_implicit_mods",
        "pseudo.pseudo_number_of_prefix_mods",
        "pseudo.pseudo_number_of_suffix_mods",
        "pseudo.pseudo_number_of_affix_mods",
        "pseudo.pseudo_number_of_crafted_prefix_mods",
        "pseudo.pseudo_number_of_crafted_suffix_mods",
        "pseudo.pseudo_number_of_crafted_mods",
        "pseudo.pseudo_number_of_desecrated_prefix_mods",
        "pseudo.pseudo_number_of_desecrated_suffix_mods",
        "pseudo.pseudo_number_of_desecrated_mods",
        "pseudo.pseudo_number_of_unrevealed_prefix_mods",
        "pseudo.pseudo_number_of_unrevealed_suffix_mods",
        "pseudo.pseudo_number_of_unrevealed_mods",
        "pseudo.pseudo_number_of_empty_prefix_mods",
        "pseudo.pseudo_number_of_empty_suffix_mods",
        "pseudo.pseudo_number_of_empty_affix_mods",
        "pseudo.pseudo_number_of_fractured_mods",
        "pseudo.pseudo_number_of_notable_passive_skills",
        "pseudo.pseudo_number_of_uses_remaining",
        "pseudo.pseudo_has_influence_count",
        "pseudo.pseudo_searing_implicit_tier",
        "pseudo.pseudo_tangled_implicit_tier",
        // Offered by the query builder straight from `ParsedItem::influences`.
        "pseudo.pseudo_has_shaper_influence",
        "pseudo.pseudo_has_elder_influence",
        "pseudo.pseudo_has_crusader_influence",
        "pseudo.pseudo_has_redeemer_influence",
        "pseudo.pseudo_has_hunter_influence",
        "pseudo.pseudo_has_warlord_influence",
    ];
    // Matched by text from properties, rooms, logbook areas or the item's own lines.
    const PREFIXES: &[&str] = &[
        "pseudo.pseudo_temple_",
        "pseudo.pseudo_logbook_",
        "pseudo.pseudo_jewellery_",
        "pseudo.pseudo_map_",
        "pseudo.pseudo_ritual_",
        "pseudo.lake_",
    ];
    OTHER.contains(&id) || PREFIXES.iter().any(|p| id.starts_with(p)) || supported_pseudo_ids().any(|s| s == id)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Computes every summed pseudo total that exists in `data` and is non-zero for `modifiers`.
/// Local modifiers (weapon / armour base properties) never contribute.
pub fn compute_pseudos(data: &GameData, modifiers: &[Modifier]) -> Vec<PseudoStat> {
    let keys: Vec<Option<(String, f64)>> = modifiers
        .iter()
        .map(|m| {
            let s = m.stat.as_ref()?;
            if s.local || s.group == "pseudo" {
                return None;
            }
            Some((template_key(&s.text), s.value?))
        })
        .collect();
    let mut out = Vec::new();
    for rule in rules(data.game) {
        let Some(entry) = data.stat(rule.id) else { continue };
        if let Some(required) = rule.required
            && !keys.iter().flatten().any(|(k, _)| k == required)
        {
            continue;
        }
        let mut value = 0.0;
        let mut sources = Vec::new();
        let mut contributors = Vec::new();
        for (idx, key) in keys.iter().enumerate() {
            let Some((key, v)) = key else { continue };
            if let Some((_, weight, keep)) = rule.parts.iter().find(|(text, _, _)| text == key) {
                value += v * weight;
                contributors.push(idx);
                if !keep {
                    sources.push(idx);
                }
            }
        }
        if !sources.is_empty() && value != 0.0 {
            // Half points from attributes (1 life per 2 strength) do not exist in game.
            if rule.parts.iter().any(|(_, w, _)| w.fract() != 0.0) {
                value = value.floor();
            }
            out.push(PseudoStat { id: rule.id.to_string(), text: entry.text.clone(), value: round2(value), sources, contributors, option: None, kind: PseudoKind::Total });
        }
    }

    // Number of different resistances the item grants.
    let mut granted = [false; 4];
    let mut res_sources = Vec::new();
    for (idx, key) in keys.iter().enumerate() {
        let Some((key, v)) = key else { continue };
        if *v <= 0.0 {
            continue;
        }
        if let Some((_, elements, chaos)) = RESISTANCES.iter().find(|(text, _, _)| text == key) {
            for (i, el) in ELEMENTS.iter().enumerate() {
                granted[i] |= elements.contains(el);
            }
            granted[3] |= *chaos;
            res_sources.push(idx);
        }
    }
    let elemental = granted[..3].iter().filter(|g| **g).count();
    let all = granted.iter().filter(|g| **g).count();
    for (id, n) in [("pseudo.pseudo_count_resistances", all), ("pseudo.pseudo_count_elemental_resistances", elemental)] {
        if n > 0
            && let Some(entry) = data.stat(id)
        {
            out.push(PseudoStat {
                id: id.to_string(),
                text: entry.text.clone(),
                value: n as f64,
                sources: Vec::new(),
                contributors: res_sources.clone(),
                option: None,
                kind: PseudoKind::Count,
            });
        }
    }
    out
}

fn pseudo_entry<'a>(data: &'a GameData, text: &str) -> Option<&'a StatEntry> {
    data.stats_by_template(&template_key(text)).iter().map(|&i| &data.stats[i as usize]).find(|s| s.group == "pseudo")
}

/// Replaces every number of `line` with `#` and returns the numbers.
fn templated(line: &str) -> (String, Vec<f64>) {
    let mut out = String::new();
    let mut values = Vec::new();
    for seg in tokenize(line) {
        match seg {
            Seg::Text(t) => out.push_str(&t),
            Seg::Num { value, .. } => {
                out.push('#');
                values.push(value);
            }
        }
    }
    (out, values)
}

/// How many prefixes and suffixes the item can hold, when this crate is sure of it.
fn affix_limits(item: &ParsedItem) -> Option<[f64; 2]> {
    let cat = item.category.as_deref().unwrap_or("");
    let equipment = cat.starts_with("weapon") || cat.starts_with("armour") || cat.starts_with("accessory");
    let jewel = cat.starts_with("jewel");
    let map = cat == "map" || cat == "map.waystone";
    let mut limits = match item.rarity {
        Rarity::Rare if equipment || map => [3.0; 2],
        Rarity::Rare if jewel => [2.0; 2],
        Rarity::Magic if equipment || jewel || map || cat.starts_with("flask") => [1.0; 2],
        _ => return None,
    };
    // Some bases and modifiers change them: "+3 Prefix Modifiers allowed", "-1 Suffix Modifier allowed".
    for line in item.modifiers.iter().flat_map(|m| m.text.split('\n')) {
        let Some(rest) = line.strip_suffix(" Modifier allowed").or_else(|| line.strip_suffix(" Modifiers allowed")) else { continue };
        for (limit, affix) in limits.iter_mut().zip([" Prefix", " Suffix"]) {
            *limit += rest.strip_suffix(affix).and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0);
        }
    }
    Some(limits.map(|n| n.max(0.0)))
}

/// Computes every pseudo stat of `item`: summed totals, modifier counts, and the properties, rooms,
/// areas and factions the stats document expresses as pseudo stats.
pub fn compute_item_pseudos(data: &GameData, item: &ParsedItem) -> Vec<PseudoStat> {
    let mut out = compute_pseudos(data, &item.modifiers);
    let mods = &item.modifiers;
    let mut push = |id: &str, value: f64, option: Option<i64>, kind: PseudoKind, contributors: Vec<usize>, text: Option<&str>| {
        if out.iter().any(|p| p.id == id && p.option == option) {
            return;
        }
        if let Some(entry) = data.stat(id) {
            let text = text.unwrap_or(&entry.text).to_string();
            out.push(PseudoStat { id: id.to_string(), text, value, sources: Vec::new(), contributors, option, kind });
        }
    };

    // --- modifier counts ---------------------------------------------------------------------
    // One annotated modifier can hold several stats: count annotation groups in the advanced format.
    // The simple format has no grouping, so each line counts as one modifier there.
    let count = |pred: &dyn Fn(&Modifier) -> bool| -> (f64, Vec<usize>) {
        let idx: Vec<usize> = mods.iter().enumerate().filter(|(_, m)| pred(m)).map(|(i, _)| i).collect();
        let n = if item.advanced {
            let mut groups: Vec<usize> = idx.iter().map(|&i| mods[i].group).collect();
            groups.sort_unstable();
            groups.dedup();
            groups.len()
        } else {
            idx.len()
        };
        (n as f64, idx)
    };
    let identified = !item.flags.unidentified;
    for (id, kind) in [
        ("pseudo.pseudo_number_of_enchant_mods", ModKind::Enchant),
        ("pseudo.pseudo_number_of_implicit_mods", ModKind::Implicit),
        ("pseudo.pseudo_number_of_crafted_mods", ModKind::Crafted),
        ("pseudo.pseudo_number_of_fractured_mods", ModKind::Fractured),
        ("pseudo.pseudo_number_of_desecrated_mods", ModKind::Desecrated),
        ("pseudo.pseudo_number_of_unrevealed_mods", ModKind::Veiled),
    ] {
        let (n, idx) = count(&|m| m.kind == kind);
        // A logbook's implicit lines describe its areas; they are not implicit modifiers of the item.
        if n > 0.0 && (item.logbook.is_empty() || kind != ModKind::Implicit) {
            push(id, n, None, PseudoKind::Count, idx, None);
        }
    }
    // `Grants Skill: ...` sits among the modifiers in PoE2 but is a property of the base, not an affix.
    let is_affix = |m: &Modifier| {
        matches!(m.kind, ModKind::Explicit | ModKind::Crafted | ModKind::Fractured | ModKind::Desecrated | ModKind::Veiled) && !m.text.starts_with("Grants Skill: ")
    };
    let affix_of = |m: &Modifier| m.info.as_ref().and_then(|i| i.affix);
    let affixes_known = item.advanced && item.rarity != Rarity::Unique && identified && mods.iter().filter(|m| is_affix(m)).all(|m| affix_of(m).is_some());
    if affixes_known && item.rarity.is_gear() {
        let (prefixes, p_idx) = count(&|m| is_affix(m) && affix_of(m) == Some(Affix::Prefix));
        let (suffixes, s_idx) = count(&|m| is_affix(m) && affix_of(m) == Some(Affix::Suffix));
        if matches!(item.rarity, Rarity::Magic | Rarity::Rare) {
            let both: Vec<usize> = p_idx.iter().chain(&s_idx).copied().collect();
            push("pseudo.pseudo_number_of_prefix_mods", prefixes, None, PseudoKind::Count, p_idx, None);
            push("pseudo.pseudo_number_of_suffix_mods", suffixes, None, PseudoKind::Count, s_idx, None);
            push("pseudo.pseudo_number_of_affix_mods", prefixes + suffixes, None, PseudoKind::Count, both, None);
            if let Some([p, s]) = affix_limits(item) {
                let (ep, es) = ((p - prefixes).max(0.0), (s - suffixes).max(0.0));
                push("pseudo.pseudo_number_of_empty_prefix_mods", ep, None, PseudoKind::Count, Vec::new(), None);
                push("pseudo.pseudo_number_of_empty_suffix_mods", es, None, PseudoKind::Count, Vec::new(), None);
                push("pseudo.pseudo_number_of_empty_affix_mods", ep + es, None, PseudoKind::Count, Vec::new(), None);
            }
        }
        for (kind, prefix_id, suffix_id) in [
            (ModKind::Crafted, "pseudo.pseudo_number_of_crafted_prefix_mods", "pseudo.pseudo_number_of_crafted_suffix_mods"),
            (ModKind::Desecrated, "pseudo.pseudo_number_of_desecrated_prefix_mods", "pseudo.pseudo_number_of_desecrated_suffix_mods"),
            (ModKind::Veiled, "pseudo.pseudo_number_of_unrevealed_prefix_mods", "pseudo.pseudo_number_of_unrevealed_suffix_mods"),
        ] {
            for (id, affix) in [(prefix_id, Affix::Prefix), (suffix_id, Affix::Suffix)] {
                let (n, idx) = count(&|m| m.kind == kind && affix_of(m) == Some(affix));
                if n > 0.0 {
                    push(id, n, None, PseudoKind::Count, idx, None);
                }
            }
        }
    }

    // --- influences, eldritch tiers, cluster jewels, tablets -----------------------------------
    let conqueror = item.influences.iter().filter(|i| !matches!(i, Influence::SearingExarch | Influence::EaterOfWorlds)).count();
    if conqueror > 0 {
        push("pseudo.pseudo_has_influence_count", conqueror as f64, None, PseudoKind::Count, Vec::new(), None);
    }
    for (idx, m) in mods.iter().enumerate() {
        let Some(info) = &m.info else { continue };
        let (Some(owner), Some(tier)) = (info.eldritch, info.eldritch_tier.as_deref()) else { continue };
        let (id, label) = match owner {
            Influence::SearingExarch => ("pseudo.pseudo_searing_implicit_tier", "Searing Exarch Implicit Modifier"),
            Influence::EaterOfWorlds => ("pseudo.pseudo_tangled_implicit_tier", "Eater of Worlds Implicit Modifier"),
            _ => continue,
        };
        let full = format!("{label} ({tier})");
        if let Some(entry) = pseudo_entry(data, &full) {
            push(id, entry.option.unwrap_or(0) as f64, entry.option, PseudoKind::Flag, vec![idx], Some(&full));
        }
    }
    if let Some(cluster) = &item.cluster_jewel
        && !cluster.notables.is_empty()
    {
        let idx: Vec<usize> = mods.iter().enumerate().filter(|(_, m)| m.text.contains("Added Passive Skill is ")).map(|(i, _)| i).collect();
        push("pseudo.pseudo_number_of_notable_passive_skills", cluster.notables.len() as f64, None, PseudoKind::Count, idx, None);
    }
    for (idx, m) in mods.iter().enumerate() {
        for line in m.text.split('\n') {
            if let Some(rest) = line.strip_suffix(" uses remaining").or_else(|| line.strip_suffix(" use remaining"))
                && let Ok(n) = rest.trim().parse::<f64>()
            {
                push("pseudo.pseudo_number_of_uses_remaining", n, None, PseudoKind::Count, vec![idx], None);
            }
        }
    }

    // --- properties the stats document also lists as pseudo stats ------------------------------
    // `More Maps: +40%`, `Quality (Resistance Modifiers): +20%`, `Quality (Divination Cards): +20%`...
    for p in &item.properties {
        let Some(v) = p.value.trim_start_matches('+').trim_end_matches('%').replace(',', "").parse::<f64>().ok() else { continue };
        // The stats document calls scarabs "Threads" where the item text still says "Scarabs" (and vice versa).
        let renamed = if p.name.contains("Scarabs") { p.name.replace("Scarabs", "Threads") } else { p.name.replace("Threads", "Scarabs") };
        for template in [format!("{}: #%", p.name), format!("{}: #", p.name), format!("{renamed}: #%")] {
            if let Some(entry) = pseudo_entry(data, &template) {
                push(&entry.id, v, None, PseudoKind::Property, Vec::new(), None);
                break;
            }
        }
    }

    // --- logbooks, temples, and lines that are pseudo stats verbatim ----------------------------
    for area in &item.logbook {
        if let Some(entry) = pseudo_entry(data, &format!("Has Logbook Area: {}", area.area)) {
            push(&entry.id, 1.0, None, PseudoKind::Flag, Vec::new(), None);
        }
        if let Some(entry) = area.faction.as_deref().and_then(|f| pseudo_entry(data, &format!("Has Logbook Faction: {f}"))) {
            push(&entry.id, 1.0, None, PseudoKind::Flag, Vec::new(), None);
        }
    }
    for room in &item.temple {
        let state = if room.open { "Open Room" } else { "Closed Room" };
        if let Some(entry) = pseudo_entry(data, &format!("Has Room: {}: {state}", room.name)) {
            let text = format!("Has Room: {}{}", room.name, if room.open { "" } else { " (obstructed)" });
            push(&entry.id, entry.option.unwrap_or(1) as f64, entry.option, PseudoKind::Flag, Vec::new(), Some(&text));
        }
    }
    // The support an imbued gem carries: "Supported by Level 1 Knockback".
    if item.gem.as_ref().is_some_and(|g| g.imbued) {
        for line in item.other_text.iter().flat_map(|s| s.split('\n')) {
            if let Some(entry) = data.stats.iter().find(|s| s.group == "imbued" && s.text.eq_ignore_ascii_case(line)) {
                push(&entry.id, 1.0, None, PseudoKind::Flag, Vec::new(), None);
            }
        }
    }
    // Mirrored Tablet reflections, Blood-Filled Vessel monster counts: lines the stats document lists
    // word for word in its pseudo group.
    for line in item.other_text.iter().flat_map(|s| s.split('\n')) {
        let (template, values) = templated(line);
        if values.is_empty() {
            continue;
        }
        if let Some(entry) = pseudo_entry(data, &template).filter(|e| e.option.is_none()) {
            push(&entry.id, values[0], None, PseudoKind::Property, Vec::new(), None);
        }
    }
    out
}
