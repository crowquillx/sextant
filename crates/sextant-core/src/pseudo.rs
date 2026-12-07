//! Pseudo stat totals (total resistances, life, attributes...) computed from an item's modifiers.

use serde::{Deserialize, Serialize};

use crate::data::{GameData, template_key};
use crate::item::Modifier;

/// One pseudo total of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PseudoStat {
    /// Trade id, e.g. `pseudo.pseudo_total_elemental_resistance`.
    pub id: String,
    /// Trade text, e.g. `+#% total Elemental Resistance`.
    pub text: String,
    /// Summed value.
    pub value: f64,
    /// Indices into `ParsedItem::modifiers` of the modifiers this pseudo absorbs.
    pub sources: Vec<usize>,
}

struct Rule {
    id: &'static str,
    parts: &'static [(&'static str, f64)],
}

const FIRE: &[(&str, f64)] = &[
    ("#% to fire resistance", 1.0),
    ("#% to all elemental resistances", 1.0),
    ("#% to fire and cold resistances", 1.0),
    ("#% to fire and lightning resistances", 1.0),
    ("#% to fire and chaos resistances", 1.0),
];
const COLD: &[(&str, f64)] = &[
    ("#% to cold resistance", 1.0),
    ("#% to all elemental resistances", 1.0),
    ("#% to fire and cold resistances", 1.0),
    ("#% to cold and lightning resistances", 1.0),
    ("#% to cold and chaos resistances", 1.0),
];
const LIGHTNING: &[(&str, f64)] = &[
    ("#% to lightning resistance", 1.0),
    ("#% to all elemental resistances", 1.0),
    ("#% to fire and lightning resistances", 1.0),
    ("#% to cold and lightning resistances", 1.0),
    ("#% to lightning and chaos resistances", 1.0),
];
const CHAOS: &[(&str, f64)] = &[
    ("#% to chaos resistance", 1.0),
    ("#% to fire and chaos resistances", 1.0),
    ("#% to cold and chaos resistances", 1.0),
    ("#% to lightning and chaos resistances", 1.0),
];
const ELEMENTAL: &[(&str, f64)] = &[
    ("#% to fire resistance", 1.0),
    ("#% to cold resistance", 1.0),
    ("#% to lightning resistance", 1.0),
    ("#% to all elemental resistances", 3.0),
    ("#% to fire and cold resistances", 2.0),
    ("#% to fire and lightning resistances", 2.0),
    ("#% to cold and lightning resistances", 2.0),
    ("#% to fire and chaos resistances", 1.0),
    ("#% to cold and chaos resistances", 1.0),
    ("#% to lightning and chaos resistances", 1.0),
];
const ALL_RES: &[(&str, f64)] = &[
    ("#% to fire resistance", 1.0),
    ("#% to cold resistance", 1.0),
    ("#% to lightning resistance", 1.0),
    ("#% to chaos resistance", 1.0),
    ("#% to all elemental resistances", 3.0),
    ("#% to fire and cold resistances", 2.0),
    ("#% to fire and lightning resistances", 2.0),
    ("#% to cold and lightning resistances", 2.0),
    ("#% to fire and chaos resistances", 2.0),
    ("#% to cold and chaos resistances", 2.0),
    ("#% to lightning and chaos resistances", 2.0),
];
const STR: &[(&str, f64)] =
    &[("# to strength", 1.0), ("# to strength and dexterity", 1.0), ("# to strength and intelligence", 1.0), ("# to all attributes", 1.0)];
const DEX: &[(&str, f64)] =
    &[("# to dexterity", 1.0), ("# to strength and dexterity", 1.0), ("# to dexterity and intelligence", 1.0), ("# to all attributes", 1.0)];
const INT: &[(&str, f64)] =
    &[("# to intelligence", 1.0), ("# to strength and intelligence", 1.0), ("# to dexterity and intelligence", 1.0), ("# to all attributes", 1.0)];
const ATTRIBUTES: &[(&str, f64)] = &[
    ("# to strength", 1.0),
    ("# to dexterity", 1.0),
    ("# to intelligence", 1.0),
    ("# to strength and dexterity", 2.0),
    ("# to strength and intelligence", 2.0),
    ("# to dexterity and intelligence", 2.0),
    ("# to all attributes", 3.0),
];

const RULES: &[Rule] = &[
    Rule { id: "pseudo.pseudo_total_elemental_resistance", parts: ELEMENTAL },
    Rule { id: "pseudo.pseudo_total_resistance", parts: ALL_RES },
    Rule { id: "pseudo.pseudo_total_fire_resistance", parts: FIRE },
    Rule { id: "pseudo.pseudo_total_cold_resistance", parts: COLD },
    Rule { id: "pseudo.pseudo_total_lightning_resistance", parts: LIGHTNING },
    Rule { id: "pseudo.pseudo_total_chaos_resistance", parts: CHAOS },
    Rule { id: "pseudo.pseudo_total_all_elemental_resistances", parts: &[("#% to all elemental resistances", 1.0)] },
    Rule { id: "pseudo.pseudo_total_life", parts: &[("# to maximum life", 1.0)] },
    Rule { id: "pseudo.pseudo_total_mana", parts: &[("# to maximum mana", 1.0)] },
    Rule { id: "pseudo.pseudo_total_energy_shield", parts: &[("# to maximum energy shield", 1.0)] },
    Rule { id: "pseudo.pseudo_increased_energy_shield", parts: &[("#% increased maximum energy shield", 1.0)] },
    Rule { id: "pseudo.pseudo_total_strength", parts: STR },
    Rule { id: "pseudo.pseudo_total_dexterity", parts: DEX },
    Rule { id: "pseudo.pseudo_total_intelligence", parts: INT },
    Rule { id: "pseudo.pseudo_total_all_attributes", parts: &[("# to all attributes", 1.0)] },
    Rule { id: "pseudo.pseudo_total_attributes", parts: ATTRIBUTES },
    Rule { id: "pseudo.pseudo_increased_movement_speed", parts: &[("#% increased movement speed", 1.0)] },
    Rule { id: "pseudo.pseudo_increased_rarity", parts: &[("#% increased rarity of items found", 1.0)] },
    Rule { id: "pseudo.pseudo_total_attack_speed", parts: &[("#% increased attack speed", 1.0)] },
    Rule { id: "pseudo.pseudo_total_cast_speed", parts: &[("#% increased cast speed", 1.0)] },
    Rule { id: "pseudo.pseudo_global_critical_strike_chance", parts: &[("#% increased global critical strike chance", 1.0)] },
    Rule { id: "pseudo.pseudo_global_critical_strike_multiplier", parts: &[("#% to global critical strike multiplier", 1.0)] },
    Rule { id: "pseudo.pseudo_increased_spell_damage", parts: &[("#% increased spell damage", 1.0)] },
    Rule { id: "pseudo.pseudo_total_life_regen", parts: &[("regenerate # life per second", 1.0)] },
    Rule { id: "pseudo.pseudo_increased_mana_regen", parts: &[("#% increased mana regeneration rate", 1.0)] },
];

/// Ids of the pseudo stats this crate can compute, in priority order.
pub fn supported_pseudo_ids() -> impl Iterator<Item = &'static str> {
    RULES.iter().map(|r| r.id)
}

/// Computes every supported pseudo total that exists in `data` and is non-zero for `modifiers`.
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
    for rule in RULES {
        let Some(entry) = data.stat(rule.id) else { continue };
        let mut value = 0.0;
        let mut sources = Vec::new();
        for (idx, key) in keys.iter().enumerate() {
            let Some((key, v)) = key else { continue };
            if let Some((_, weight)) = rule.parts.iter().find(|(text, _)| text == key) {
                value += v * weight;
                sources.push(idx);
            }
        }
        if !sources.is_empty() && value != 0.0 {
            out.push(PseudoStat { id: rule.id.to_string(), text: entry.text.clone(), value: (value * 100.0).round() / 100.0, sources });
        }
    }
    out
}
