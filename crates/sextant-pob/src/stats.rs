//! What Path of Building reports about a build, and how an item changes it.

use serde::{Deserialize, Serialize};

/// The numbers Sextant reads from Path of Building's calculations, by PoB's own names. A number
/// PoB did not calculate for the build (spirit in Path of Exile 1, spell suppression in Path of
/// Exile 2, minion damage without minions) is `None`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Stats {
    /// Damage of every skill marked for Full DPS together.
    #[serde(rename = "FullDPS", skip_serializing_if = "Option::is_none")]
    pub full_dps: Option<f64>,
    /// Damage of the main skill: hits, damage over time and ailments together.
    #[serde(rename = "CombinedDPS", skip_serializing_if = "Option::is_none")]
    pub combined_dps: Option<f64>,
    /// Hit damage of the main skill.
    #[serde(rename = "TotalDPS", skip_serializing_if = "Option::is_none")]
    pub hit_dps: Option<f64>,
    /// Damage over time of the main skill.
    #[serde(rename = "TotalDot", skip_serializing_if = "Option::is_none")]
    pub dot_dps: Option<f64>,
    /// Damage of the main skill's minions.
    #[serde(rename = "MinionDPS", skip_serializing_if = "Option::is_none")]
    pub minion_dps: Option<f64>,
    #[serde(rename = "Life", skip_serializing_if = "Option::is_none")]
    pub life: Option<f64>,
    #[serde(rename = "EnergyShield", skip_serializing_if = "Option::is_none")]
    pub energy_shield: Option<f64>,
    #[serde(rename = "Mana", skip_serializing_if = "Option::is_none")]
    pub mana: Option<f64>,
    #[serde(rename = "Spirit", skip_serializing_if = "Option::is_none")]
    pub spirit: Option<f64>,
    #[serde(rename = "Ward", skip_serializing_if = "Option::is_none")]
    pub ward: Option<f64>,
    /// Effective hit pool: how much raw damage the character survives, after its defences.
    #[serde(rename = "TotalEHP", skip_serializing_if = "Option::is_none")]
    pub ehp: Option<f64>,
    #[serde(rename = "Armour", skip_serializing_if = "Option::is_none")]
    pub armour: Option<f64>,
    #[serde(rename = "Evasion", skip_serializing_if = "Option::is_none")]
    pub evasion: Option<f64>,
    /// Resistances after their caps, in percent.
    #[serde(rename = "FireResist", skip_serializing_if = "Option::is_none")]
    pub fire_res: Option<f64>,
    #[serde(rename = "ColdResist", skip_serializing_if = "Option::is_none")]
    pub cold_res: Option<f64>,
    #[serde(rename = "LightningResist", skip_serializing_if = "Option::is_none")]
    pub lightning_res: Option<f64>,
    #[serde(rename = "ChaosResist", skip_serializing_if = "Option::is_none")]
    pub chaos_res: Option<f64>,
    /// Chance to block attacks, in percent.
    #[serde(rename = "BlockChance", skip_serializing_if = "Option::is_none")]
    pub block: Option<f64>,
    #[serde(rename = "SpellBlockChance", skip_serializing_if = "Option::is_none")]
    pub spell_block: Option<f64>,
    #[serde(rename = "SpellSuppressionChance", skip_serializing_if = "Option::is_none")]
    pub spell_suppression: Option<f64>,
    /// Movement speed as a multiplier: 1.3 is 30% faster than base.
    #[serde(rename = "EffectiveMovementSpeedMod", skip_serializing_if = "Option::is_none")]
    pub movement_speed: Option<f64>,
    /// Life recovered per second.
    #[serde(rename = "LifeRegenRecovery", skip_serializing_if = "Option::is_none")]
    pub life_regen: Option<f64>,
    #[serde(rename = "Str", skip_serializing_if = "Option::is_none")]
    pub strength: Option<f64>,
    #[serde(rename = "Dex", skip_serializing_if = "Option::is_none")]
    pub dexterity: Option<f64>,
    #[serde(rename = "Int", skip_serializing_if = "Option::is_none")]
    pub intelligence: Option<f64>,
}

/// How a number is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// A whole number, such as life.
    Count,
    /// Damage per second, written with one decimal below 1000.
    Dps,
    /// A percentage such as a resistance.
    Percent,
    /// A multiplier shown as a percentage change: movement speed.
    Multiplier,
    /// A rate per second with one decimal.
    PerSecond,
}

/// One number that equipping an item changes.
#[derive(Clone, Debug, PartialEq)]
pub struct StatChange {
    pub label: &'static str,
    pub unit: Unit,
    pub before: f64,
    pub after: f64,
}

impl StatChange {
    pub fn delta(&self) -> f64 {
        self.after - self.before
    }

    /// The change in percent of the old value, when the old value is not zero.
    pub fn percent(&self) -> Option<f64> {
        (self.before.abs() > f64::EPSILON).then(|| self.delta() / self.before.abs() * 100.0)
    }

    /// Every number Sextant shows is better higher.
    pub fn better(&self) -> bool {
        self.after > self.before
    }
}

/// Smaller differences are rounding in PoB's calculations, not a change.
const NOISE: f64 = 1e-6;

impl Stats {
    /// Every number with its label and unit, in the order Sextant lists them.
    pub fn fields(&self) -> [(&'static str, Unit, Option<f64>); 25] {
        use Unit::*;
        [
            ("Full DPS", Dps, self.full_dps),
            ("Combined DPS", Dps, self.combined_dps),
            ("Hit DPS", Dps, self.hit_dps),
            ("Damage over time", Dps, self.dot_dps),
            ("Minion DPS", Dps, self.minion_dps),
            ("Life", Count, self.life),
            ("Energy shield", Count, self.energy_shield),
            ("Mana", Count, self.mana),
            ("Spirit", Count, self.spirit),
            ("Ward", Count, self.ward),
            ("Effective hit pool", Count, self.ehp),
            ("Armour", Count, self.armour),
            ("Evasion", Count, self.evasion),
            ("Fire resistance", Percent, self.fire_res),
            ("Cold resistance", Percent, self.cold_res),
            ("Lightning resistance", Percent, self.lightning_res),
            ("Chaos resistance", Percent, self.chaos_res),
            ("Block", Percent, self.block),
            ("Spell block", Percent, self.spell_block),
            ("Spell suppression", Percent, self.spell_suppression),
            ("Movement speed", Multiplier, self.movement_speed),
            ("Life regeneration", PerSecond, self.life_regen),
            ("Strength", Count, self.strength),
            ("Dexterity", Count, self.dexterity),
            ("Intelligence", Count, self.intelligence),
        ]
    }

    /// The damage number that best describes the build, as PoB's sidebar leads with it: Full DPS
    /// when skills are marked for it, otherwise the main skill's combined damage, otherwise its
    /// minions' damage.
    pub fn dps(&self) -> Option<f64> {
        [self.full_dps, self.combined_dps, self.minion_dps].into_iter().flatten().find(|v| *v > 0.0).or(self.combined_dps)
    }

    /// The numbers that differ between `self` (before) and `after`, in [`Stats::fields`] order.
    /// A number only one side has counts from zero.
    pub fn changes(&self, after: &Stats) -> Vec<StatChange> {
        self.fields()
            .into_iter()
            .zip(after.fields())
            .filter_map(|((label, unit, b), (_, _, a))| {
                if b.is_none() && a.is_none() {
                    return None;
                }
                let (before, after) = (b.unwrap_or(0.0), a.unwrap_or(0.0));
                ((after - before).abs() > NOISE * before.abs().max(1.0)).then_some(StatChange { label, unit, before, after })
            })
            .collect()
    }
}

/// A build as Path of Building calculates it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Baseline {
    /// Path of Building's version, from its `manifest.xml`.
    pub pob_version: String,
    pub level: Option<u32>,
    pub class: Option<String>,
    pub ascendancy: Option<String>,
    /// The skill PoB calculates damage for.
    pub main_skill: Option<String>,
    pub stats: Stats,
}

/// What equipping one item would do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Comparison {
    /// The item as PoB names it.
    pub item: String,
    /// The build as it is.
    pub before: Stats,
    /// Every slot the item fits, in the order PoB's tooltip lists them (an empty slot first,
    /// then the one most like the item, then by damage and effective hit pool). Empty when the
    /// item fits nowhere, such as a flask or a gem.
    pub slots: Vec<SlotComparison>,
}

/// The item equipped in one slot.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlotComparison {
    /// PoB's slot name, such as `Ring 2` or `Weapon 1 Swap`; pass it back to compare one slot.
    pub slot: String,
    /// What PoB shows for the slot.
    pub label: String,
    /// The item worn there now, if any.
    pub replaces: Option<String>,
    pub after: Stats,
}

impl Comparison {
    /// What changes in each slot, in [`Comparison::slots`] order.
    pub fn changes(&self) -> Vec<(&SlotComparison, Vec<StatChange>)> {
        self.slots.iter().map(|s| (s, self.before.changes(&s.after))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(json: &str) -> Stats {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn pob_names_are_read_and_written() {
        let s = stats(r#"{"CombinedDPS": 1500.5, "Life": 4961, "TotalEHP": 23846.4, "Spirit": 100, "Unknown": 3}"#);
        assert_eq!(s.combined_dps, Some(1500.5));
        assert_eq!(s.life, Some(4961.0));
        assert_eq!(s.spirit, Some(100.0));
        assert_eq!(s.mana, None);
        let back: serde_json::Value = serde_json::to_value(&s).unwrap();
        assert_eq!(back["TotalEHP"], 23846.4);
        assert!(back.get("Mana").is_none());
    }

    #[test]
    fn changes_list_only_what_moved() {
        let before = stats(r#"{"CombinedDPS": 1000, "Life": 5000, "ColdResist": 75, "Mana": 600}"#);
        let after = stats(r#"{"CombinedDPS": 1100, "Life": 4800, "ColdResist": 75, "Mana": 600.0000000001, "Spirit": 30}"#);
        let changes = before.changes(&after);
        let labels: Vec<_> = changes.iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Combined DPS", "Life", "Spirit"]);
        assert!(changes[0].better());
        assert_eq!(changes[0].percent(), Some(10.0));
        assert!(!changes[1].better());
        assert_eq!(changes[1].delta(), -200.0);
        assert_eq!(changes[2].before, 0.0);
        assert_eq!(changes[2].percent(), None);
    }

    #[test]
    fn dps_follows_the_sidebar() {
        assert_eq!(stats(r#"{"FullDPS": 0, "CombinedDPS": 40}"#).dps(), Some(40.0));
        assert_eq!(stats(r#"{"FullDPS": 90, "CombinedDPS": 40}"#).dps(), Some(90.0));
        assert_eq!(stats(r#"{"CombinedDPS": 0, "MinionDPS": 7}"#).dps(), Some(7.0));
        assert_eq!(stats(r#"{"CombinedDPS": 0}"#).dps(), Some(0.0));
        assert_eq!(Stats::default().dps(), None);
    }
}
