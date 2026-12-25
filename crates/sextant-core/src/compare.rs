//! "Is this an upgrade?": an item beside what a build wears in the same slot, stat by stat.
//!
//! These are the items' own numbers: weapon damage, defences, life, resistances and the like.
//! They are not the character's. A weapon with more damage per second can still be worse for a
//! build whose skill does not use it, and resistances past the cap are worth nothing; only a
//! calculation of the whole character (Path of Building) can say that.
//!
//! The item under the cursor carries its numbers in its text. A build's item carries only its
//! modifiers, so its weapon damage and defences are worked out from its base as Path of Building
//! does (`Classes/Item.lua`, `BuildModListForSlotNum`): flat additions, then increases, then
//! quality.

use std::collections::BTreeMap;

use crate::build::{BuildItem, ItemSet, SLOT_INVENTORY_IDS, settle, split_camel_case};
use crate::category::trade_category;
use crate::item::{DamageRange, Defences, ModKind, ParsedItem, WeaponStats, parse_item};
use crate::modref::{BaseProps, ModTable};
use crate::{Game, GameData};

/// A number the comparison shows, in the order it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CompareStat {
    PhysicalDps,
    ElementalDps,
    ChaosDps,
    TotalDps,
    AttacksPerSecond,
    CritChance,
    Armour,
    Evasion,
    EnergyShield,
    Ward,
    Spirit,
    Life,
    Mana,
    FireResistance,
    ColdResistance,
    LightningResistance,
    ChaosResistance,
    TotalResistance,
    Strength,
    Dexterity,
    Intelligence,
    MovementSpeed,
}

impl CompareStat {
    pub const ALL: [CompareStat; 22] = [
        CompareStat::PhysicalDps,
        CompareStat::ElementalDps,
        CompareStat::ChaosDps,
        CompareStat::TotalDps,
        CompareStat::AttacksPerSecond,
        CompareStat::CritChance,
        CompareStat::Armour,
        CompareStat::Evasion,
        CompareStat::EnergyShield,
        CompareStat::Ward,
        CompareStat::Spirit,
        CompareStat::Life,
        CompareStat::Mana,
        CompareStat::FireResistance,
        CompareStat::ColdResistance,
        CompareStat::LightningResistance,
        CompareStat::ChaosResistance,
        CompareStat::TotalResistance,
        CompareStat::Strength,
        CompareStat::Dexterity,
        CompareStat::Intelligence,
        CompareStat::MovementSpeed,
    ];

    /// What the player reads.
    pub fn label(self) -> &'static str {
        match self {
            CompareStat::PhysicalDps => "Physical DPS",
            CompareStat::ElementalDps => "Elemental DPS",
            CompareStat::ChaosDps => "Chaos DPS",
            CompareStat::TotalDps => "Total DPS",
            CompareStat::AttacksPerSecond => "Attacks per second",
            CompareStat::CritChance => "Critical chance",
            CompareStat::Armour => "Armour",
            CompareStat::Evasion => "Evasion",
            CompareStat::EnergyShield => "Energy shield",
            CompareStat::Ward => "Ward",
            CompareStat::Spirit => "Spirit",
            CompareStat::Life => "Life, with strength",
            CompareStat::Mana => "Mana, with intelligence",
            CompareStat::FireResistance => "Fire resistance",
            CompareStat::ColdResistance => "Cold resistance",
            CompareStat::LightningResistance => "Lightning resistance",
            CompareStat::ChaosResistance => "Chaos resistance",
            CompareStat::TotalResistance => "All resistances added up",
            CompareStat::Strength => "Strength",
            CompareStat::Dexterity => "Dexterity",
            CompareStat::Intelligence => "Intelligence",
            CompareStat::MovementSpeed => "Movement speed",
        }
    }

    /// Written with a percent sign.
    pub fn percent(self) -> bool {
        matches!(
            self,
            CompareStat::CritChance
                | CompareStat::FireResistance
                | CompareStat::ColdResistance
                | CompareStat::LightningResistance
                | CompareStat::ChaosResistance
                | CompareStat::TotalResistance
                | CompareStat::MovementSpeed
        )
    }

    /// Decimals worth showing.
    pub fn decimals(self) -> usize {
        match self {
            CompareStat::PhysicalDps | CompareStat::ElementalDps | CompareStat::ChaosDps | CompareStat::TotalDps => 1,
            CompareStat::AttacksPerSecond | CompareStat::CritChance => 2,
            _ => 0,
        }
    }

    fn weapon(self) -> bool {
        matches!(self, CompareStat::PhysicalDps | CompareStat::ElementalDps | CompareStat::ChaosDps | CompareStat::TotalDps | CompareStat::AttacksPerSecond | CompareStat::CritChance)
    }

    fn defence(self) -> bool {
        matches!(self, CompareStat::Armour | CompareStat::Evasion | CompareStat::EnergyShield | CompareStat::Ward)
    }
}

/// What one item brings, stat by stat.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemNumbers {
    /// The stats it has; any other is 0.
    pub values: BTreeMap<CompareStat, f64>,
    /// Stats that could not be told: the weapon damage or defences of an item whose base the
    /// game data does not (yet) have.
    pub unknown: Vec<CompareStat>,
}

impl ItemNumbers {
    /// The item's value of `stat`; `None` when it cannot be told.
    pub fn get(&self, stat: CompareStat) -> Option<f64> {
        if self.unknown.contains(&stat) { None } else { Some(self.values.get(&stat).copied().unwrap_or(0.0)) }
    }

    fn add(&mut self, stat: CompareStat, value: f64) {
        if value != 0.0 {
            *self.values.entry(stat).or_default() += value;
        }
    }
}

/// One stat of two items.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatDiff {
    pub stat: CompareStat,
    /// The build's item; `None` when it cannot be told.
    pub equipped: Option<f64>,
    /// The item under the cursor.
    pub hovered: Option<f64>,
}

impl StatDiff {
    /// What changes when the hovered item replaces the equipped one.
    pub fn change(&self) -> Option<f64> {
        Some(self.hovered? - self.equipped?)
    }
}

/// The stats either item has, in display order.
pub fn diff(hovered: &ItemNumbers, equipped: &ItemNumbers) -> Vec<StatDiff> {
    CompareStat::ALL
        .into_iter()
        .map(|stat| StatDiff { stat, equipped: equipped.get(stat), hovered: hovered.get(stat) })
        .filter(|d| d.equipped.unwrap_or(0.0) != 0.0 || d.hovered.unwrap_or(0.0) != 0.0)
        .collect()
}

/// The hovered item against one item of the build.
#[derive(Debug, Clone, PartialEq)]
pub struct SlotComparison {
    /// Path of Building's name of the slot (`Ring 2`, `Weapon 1 Swap`).
    pub slot: String,
    /// The build's item there.
    pub item: BuildItem,
    /// The stats either has. Empty for flasks and charms, which are told apart by their
    /// modifiers.
    pub rows: Vec<StatDiff>,
}

/// Where an item is worn. Only what has a slot of its own: jewels, gems and the rest are not
/// compared.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Family {
    Weapon { two_handed: bool },
    /// Shield, focus, buckler.
    Offhand,
    Quiver,
    Body,
    Helmet,
    Gloves,
    Boots,
    Amulet,
    Ring,
    Belt,
    /// A flask of one item class (`Life Flasks`), told apart by it.
    Flask(String),
    Charm,
}

impl Family {
    fn of(item: &ParsedItem) -> Option<Family> {
        let category = item.category.as_deref()?;
        let class = || item.item_class.clone().unwrap_or_default();
        Some(match category {
            c if c.starts_with("weapon") => Family::Weapon { two_handed: TWO_HANDED.contains(&c) },
            "armour.shield" | "armour.focus" | "armour.buckler" => Family::Offhand,
            "armour.quiver" => Family::Quiver,
            "armour.chest" => Family::Body,
            "armour.helmet" => Family::Helmet,
            "armour.gloves" => Family::Gloves,
            "armour.boots" => Family::Boots,
            "accessory.amulet" => Family::Amulet,
            "accessory.ring" => Family::Ring,
            "accessory.belt" => Family::Belt,
            "flask.charm" => Family::Charm,
            "flask" | "flask.life" | "flask.mana" => Family::Flask(if category == "flask" { class() } else { category.to_owned() }),
            _ => return None,
        })
    }

    /// Whether the build's item in `slot` (Path of Building's name) can be swapped for this one.
    fn fits(&self, slot: &str) -> bool {
        let weapon = |n: &str| slot == n || slot.strip_prefix(n).is_some_and(|rest| rest.starts_with(' '));
        let numbered = |n: &str| slot.strip_prefix(n).is_some_and(|rest| rest.trim().parse::<u32>().is_ok());
        match self {
            Family::Weapon { two_handed } => weapon("Weapon 1") || (!two_handed && weapon("Weapon 2")),
            Family::Offhand | Family::Quiver => weapon("Weapon 2"),
            Family::Body => slot == "Body Armour",
            Family::Helmet => slot == "Helmet",
            Family::Gloves => slot == "Gloves",
            Family::Boots => slot == "Boots",
            Family::Amulet => slot == "Amulet",
            Family::Ring => numbered("Ring "),
            Family::Belt => slot == "Belt",
            Family::Flask(_) => numbered("Flask "),
            Family::Charm => numbered("Charm "),
        }
    }

    /// Two weapons are alike whatever their hands: a dual wielder may take a two-hander.
    fn alike(&self, other: &Family) -> bool {
        match (self, other) {
            (Family::Weapon { .. }, Family::Weapon { .. }) => true,
            _ => self == other,
        }
    }

    fn has_numbers(&self) -> bool {
        !matches!(self, Family::Flask(_) | Family::Charm)
    }
}

/// Trade categories of the weapons held in both hands.
const TWO_HANDED: &[&str] = &[
    "weapon.bow",
    "weapon.basestaff",
    "weapon.staff",
    "weapon.warstaff",
    "weapon.twosword",
    "weapon.twoaxe",
    "weapon.twomace",
    "weapon.crossbow",
    "weapon.talisman",
    "weapon.rod",
];

/// Path of Building's slot name for the game's inventory ids a `.build` file uses (`Ring1`), and
/// for the flask inventory with a column.
fn pob_slot(slot: &str, item: &BuildItem) -> String {
    let slot = slot.trim();
    // Flasks take the first two columns, charms the ones after them.
    if slot == "Flask1" {
        let x = item.slot_x.unwrap_or(0);
        return if x < 2 { format!("Flask {}", x + 1) } else { format!("Charm {}", x - 1) };
    }
    SLOT_INVENTORY_IDS.iter().find(|(_, id)| *id == slot).map_or(slot, |(name, _)| *name).to_string()
}

/// The `Item Class:` line the game writes for an item class of the game data (`LifeFlask` is
/// `Life Flasks`); `None` when the trade site has no category for it.
pub fn item_class_line(game: Game, data_class: &str) -> Option<String> {
    let spaced = split_camel_case(data_class);
    let line = match (game, spaced.as_str()) {
        (_, "Staff") => "Staves".to_owned(),
        (Game::Poe1, "Warstaff") => "Warstaves".to_owned(),
        (Game::Poe2, "Warstaff") => "Quarterstaves".to_owned(),
        (_, "Focus") => "Foci".to_owned(),
        (_, "Trap Tool") => "Traps".to_owned(),
        (Game::Poe2, "Utility Flask") => "Charms".to_owned(),
        (_, "Boots" | "Gloves") => spaced.clone(),
        (_, other) => format!("{other}s"),
    };
    trade_category(game, &line, "").map(|_| line)
}

/// A build's item written as the game copies an item, for [`parse_item`]: what the game data
/// can tell about it is then read the same way as for the item under the cursor. `item_class` is
/// the `Item Class:` line, when the base is known.
pub fn clipboard_text(item: &BuildItem, item_class: Option<&str>) -> String {
    let rarity = if item.unique {
        "Unique"
    } else {
        match item.rarity.as_str() {
            "Normal" | "Magic" | "Rare" | "Unique" => item.rarity.as_str(),
            "Relic" => "Unique",
            _ if item.name == item.base || item.name.is_empty() => "Normal",
            _ => "Rare",
        }
    };
    let mut sections: Vec<Vec<String>> = Vec::new();
    let mut header = Vec::new();
    if let Some(class) = item_class {
        header.push(format!("Item Class: {class}"));
    }
    header.push(format!("Rarity: {rarity}"));
    if !item.name.is_empty() {
        header.push(item.name.clone());
    }
    if matches!(rarity, "Rare" | "Unique") && !item.base.is_empty() && item.base != item.name {
        header.push(item.base.clone());
    }
    sections.push(header);
    if let Some(q) = item.quality.filter(|q| *q > 0) {
        sections.push(vec![format!("Quality: +{q}% (augmented)")]);
    }
    // Path of Exile's coloured sockets: the gems of a build only work in them. Path of Exile 2's
    // rune sockets are left out, as what the runes add is among the modifiers already.
    if let Some(sockets) = item.sockets.as_deref().filter(|s| s.contains(['R', 'G', 'B', 'W', 'A']) && !s.contains(['S', 'J'])) {
        sections.push(vec![format!("Sockets: {sockets}")]);
    }
    if let Some(level) = item.item_level {
        sections.push(vec![format!("Item Level: {level}")]);
    }
    let implicits = item.implicit_count.min(item.mods.len());
    let line = |m: &String| settle(m).filter(|l| !l.ends_with(" (disabled)"));
    let (enchants, implicit): (Vec<String>, Vec<String>) = item.mods[..implicits].iter().filter_map(line).partition(|l| l.ends_with(" (enchant)"));
    let implicit: Vec<String> = implicit.into_iter().map(|l| if l.ends_with(')') && l.rsplit_once(" (").is_some_and(|(_, m)| !m.contains(' ')) { l } else { format!("{l} (implicit)") }).collect();
    let explicit: Vec<String> = item.mods[implicits..].iter().filter_map(line).collect();
    for part in [enchants, implicit, explicit] {
        if !part.is_empty() {
            sections.push(part);
        }
    }
    if item.corrupted {
        sections.push(vec!["Corrupted".to_owned()]);
    }
    sections.into_iter().map(|s| s.join("\n")).collect::<Vec<_>>().join("\n--------\n")
}

/// What Path of Building wrote of a build item's defences: the numbers the game showed, for an
/// item imported from a character, or where in its base's range each one rolled.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct WrittenDefences {
    /// Armour, evasion, energy shield and ward as written.
    pub values: [Option<f64>; 4],
    /// The same, as a fraction of the base's range. Path of Building takes the top of the range
    /// (1) when it says nothing.
    pub percentiles: [Option<f64>; 4],
}

impl WrittenDefences {
    /// Reads them from Path of Building's item text.
    pub fn read(raw: &str) -> WrittenDefences {
        let mut out = WrittenDefences::default();
        for line in raw.lines() {
            let Some((key, value)) = line.split_once(':') else { continue };
            let Ok(number) = value.trim().parse::<f64>() else { continue };
            let (i, percentile) = match key.trim() {
                "Armour" => (0, false),
                "Evasion" | "Evasion Rating" => (1, false),
                "Energy Shield" => (2, false),
                "Ward" | "Runic Ward" => (3, false),
                "ArmourBasePercentile" => (0, true),
                "EvasionBasePercentile" => (1, true),
                "EnergyShieldBasePercentile" => (2, true),
                "WardBasePercentile" => (3, true),
                _ => continue,
            };
            if percentile {
                out.percentiles[i] = Some(number.clamp(0.0, 1.0));
            } else if number > 0.0 {
                out.values[i] = Some(number);
            }
        }
        out
    }
}

/// A modifier line in lower case with every number made `#`, and the numbers, signed. A
/// "reduced" reads as a negative "increased".
fn shape(text: &str) -> (String, Vec<f64>) {
    let chars: Vec<char> = text.chars().collect();
    let (mut key, mut values) = (String::with_capacity(text.len()), Vec::new());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let digit_at = |j: usize| chars.get(j).is_some_and(char::is_ascii_digit);
        let signed = matches!(c, '+' | '-') && digit_at(i + 1) && (i == 0 || !chars[i - 1].is_alphanumeric());
        if c.is_ascii_digit() || signed {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || (chars[i] == '.' && digit_at(i + 1))) {
                i += 1;
            }
            let number: String = chars[start..i].iter().collect();
            values.push(number.trim_start_matches('+').parse().unwrap_or(0.0));
            key.push('#');
        } else {
            key.extend(c.to_lowercase());
            i += 1;
        }
    }
    if let Some(at) = key.find("% reduced ") {
        key.replace_range(at..at + "% reduced ".len(), "% increased ");
        if let Some(v) = values.first_mut() {
            *v = -*v;
        }
    }
    (key, values)
}

/// What the local modifiers of an item add up to.
#[derive(Debug, Default)]
struct Local {
    physical: (f64, f64),
    physical_inc: f64,
    /// Added fire, cold and lightning damage.
    elemental: [(f64, f64); 3],
    chaos: (f64, f64),
    speed_inc: f64,
    crit_inc: f64,
    crit_flat: f64,
    /// Armour, evasion, energy shield and ward: flat, then increased.
    flat: [f64; 4],
    inc: [f64; 4],
    /// Flat armour and evasion that are not local: on jewellery and belts.
    global: [f64; 2],
    spirit: f64,
}

impl Local {
    fn read(item: &ParsedItem) -> Local {
        let (weapon, armour) = (item.is_weapon(), item.is_armour());
        let mut l = Local::default();
        for m in item.modifiers.iter().filter(|m| m.kind != ModKind::Veiled) {
            for line in m.text.lines() {
                let (key, v) = shape(line);
                let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
                let pair = (at(0), at(1));
                let add = |into: &mut (f64, f64)| {
                    into.0 += pair.0;
                    into.1 += pair.1;
                };
                match key.as_str() {
                    "# to spirit" => l.spirit += at(0),
                    "adds # to # physical damage" if weapon => add(&mut l.physical),
                    "adds # to # fire damage" if weapon => add(&mut l.elemental[0]),
                    "adds # to # cold damage" if weapon => add(&mut l.elemental[1]),
                    "adds # to # lightning damage" if weapon => add(&mut l.elemental[2]),
                    "adds # to # chaos damage" if weapon => add(&mut l.chaos),
                    "#% increased physical damage" if weapon => l.physical_inc += at(0),
                    "#% increased attack speed" if weapon => l.speed_inc += at(0),
                    "#% increased critical strike chance" | "#% increased critical hit chance" if weapon => l.crit_inc += at(0),
                    "#% to critical strike chance" | "#% to critical hit chance" if weapon => l.crit_flat += at(0),
                    "# to armour" if armour => l.flat[0] += at(0),
                    "# to evasion rating" if armour => l.flat[1] += at(0),
                    "# to armour" => l.global[0] += at(0),
                    "# to evasion rating" => l.global[1] += at(0),
                    "# to maximum energy shield" if armour => l.flat[2] += at(0),
                    "# to ward" | "# to maximum runic ward" if armour => l.flat[3] += at(0),
                    _ if armour => {
                        let raised: &[usize] = match key.as_str() {
                            "#% increased armour" => &[0],
                            "#% increased evasion rating" => &[1],
                            "#% increased energy shield" | "#% increased maximum energy shield" => &[2],
                            "#% increased ward" | "#% increased runic ward" => &[3],
                            "#% increased armour and evasion" | "#% increased armour and evasion rating" => &[0, 1],
                            "#% increased armour and energy shield" => &[0, 2],
                            "#% increased evasion and energy shield" | "#% increased evasion rating and energy shield" => &[1, 2],
                            "#% increased armour, evasion and energy shield" | "#% increased armour, evasion rating and energy shield" => &[0, 1, 2],
                            _ => &[],
                        };
                        for i in raised {
                            l.inc[*i] += at(0);
                        }
                    }
                    _ => {}
                }
            }
        }
        l
    }

    /// The weapon's damage as Path of Building works it out.
    fn weapon(&self, base: &BaseProps, quality: f64) -> Option<WeaponStats> {
        let (min, max) = base.physical?;
        let scale = (1.0 + self.physical_inc / 100.0) * (1.0 + quality / 100.0);
        let range = |(min, max): (f64, f64), element: &str| (max > 0.0).then(|| DamageRange { min: min.round(), max: max.round(), element: element.to_owned() });
        let physical = range(((f64::from(min) + self.physical.0) * scale, (f64::from(max) + self.physical.1) * scale), "physical");
        let elemental = ["fire", "cold", "lightning"].iter().zip(self.elemental).filter_map(|(e, r)| range(r, e)).collect();
        let round2 = |v: f64| (v * 100.0).round() / 100.0;
        let attacks_per_second = base.attack_time.map(|t| round2(1000.0 / f64::from(t) * (1.0 + self.speed_inc / 100.0)));
        let crit_chance = base.crit.map(|c| round2((f64::from(c) / 100.0 + self.crit_flat) * (1.0 + self.crit_inc / 100.0)));
        Some(WeaponStats { physical, elemental, chaos: range(self.chaos, "chaos"), attacks_per_second, crit_chance, reload_time: None })
    }

    /// The defences as Path of Building works them out.
    fn defences(&self, base: &BaseProps, quality: f64, written: &WrittenDefences) -> Defences {
        let ranges = [base.armour, base.evasion, base.energy_shield, base.ward];
        let mut out = [None; 4];
        for i in 0..4 {
            out[i] = written.values[i].or_else(|| {
                let at = written.percentiles[i].unwrap_or(1.0);
                let base = ranges[i].map_or(0.0, |(lo, hi)| f64::from(lo) + f64::from(hi - lo) * at);
                let value = ((base + self.flat[i]) * (1.0 + self.inc[i] / 100.0) * (1.0 + quality / 100.0)).round();
                (value > 0.0).then_some(value)
            });
        }
        Defences { armour: out[0], evasion: out[1], energy_shield: out[2], ward: out[3], ..Defences::default() }
    }
}

/// What an item brings. Its weapon damage and defences are those its text shows; an item without
/// them (a build's item) has them worked out from `base`, and they are unknown without it.
pub fn item_numbers(item: &ParsedItem, base: Option<&BaseProps>, written: &WrittenDefences) -> ItemNumbers {
    let local = Local::read(item);
    let quality = f64::from(item.quality.unwrap_or(0).max(0));
    let mut n = ItemNumbers::default();
    if item.is_weapon() {
        match item.weapon.clone().or_else(|| local.weapon(base?, quality)).as_ref().and_then(|w| Some((w, w.dps()?))) {
            Some((weapon, dps)) => {
                n.add(CompareStat::PhysicalDps, dps.physical);
                n.add(CompareStat::ElementalDps, dps.elemental);
                n.add(CompareStat::ChaosDps, dps.chaos);
                n.add(CompareStat::TotalDps, dps.total);
                n.add(CompareStat::AttacksPerSecond, dps.attacks_per_second);
                n.add(CompareStat::CritChance, weapon.crit_chance.unwrap_or(0.0));
            }
            None => n.unknown.extend(CompareStat::ALL.into_iter().filter(|s| s.weapon())),
        }
    }
    let defences = if !item.defences.is_empty() || !item.is_armour() {
        Some(item.defences)
    } else {
        base.map(|b| local.defences(b, quality, written))
    };
    match defences {
        Some(d) => {
            n.add(CompareStat::Armour, d.armour.unwrap_or(0.0) + local.global[0]);
            n.add(CompareStat::Evasion, d.evasion.unwrap_or(0.0) + local.global[1]);
            n.add(CompareStat::EnergyShield, d.energy_shield.unwrap_or(0.0));
            n.add(CompareStat::Ward, d.ward.unwrap_or(0.0));
            n.add(CompareStat::Spirit, d.spirit.unwrap_or(local.spirit));
        }
        None => {
            n.unknown.extend(CompareStat::ALL.into_iter().filter(|s| s.defence()));
            n.add(CompareStat::Spirit, local.spirit);
        }
    }
    // The trade site's totals, which the item's text gives the same way for both items.
    for (stat, id) in [
        (CompareStat::EnergyShield, "pseudo.pseudo_total_energy_shield"),
        (CompareStat::Life, "pseudo.pseudo_total_life"),
        (CompareStat::Mana, "pseudo.pseudo_total_mana"),
        (CompareStat::FireResistance, "pseudo.pseudo_total_fire_resistance"),
        (CompareStat::ColdResistance, "pseudo.pseudo_total_cold_resistance"),
        (CompareStat::LightningResistance, "pseudo.pseudo_total_lightning_resistance"),
        (CompareStat::ChaosResistance, "pseudo.pseudo_total_chaos_resistance"),
        (CompareStat::TotalResistance, "pseudo.pseudo_total_resistance"),
        (CompareStat::Strength, "pseudo.pseudo_total_strength"),
        (CompareStat::Dexterity, "pseudo.pseudo_total_dexterity"),
        (CompareStat::Intelligence, "pseudo.pseudo_total_intelligence"),
        (CompareStat::MovementSpeed, "pseudo.pseudo_increased_movement_speed"),
    ] {
        if let Some(p) = item.pseudos.iter().find(|p| p.id == id) {
            n.add(stat, p.value);
        }
    }
    n
}

/// Whether the item is worn in a slot a build's item can be compared with: gear, flasks and
/// charms, not jewels.
pub fn has_slot(item: &ParsedItem) -> bool {
    Family::of(item).is_some()
}

/// The hovered item against every item of `set` it could take the place of. `base` gives the
/// game data's item class id (`Body Armour`) and numbers of a base type, when it has them.
pub fn compare_with_bases(hovered: &ParsedItem, set: &ItemSet, data: &GameData, base: &dyn Fn(&str) -> Option<(String, BaseProps)>) -> Vec<SlotComparison> {
    let Some(family) = Family::of(hovered) else { return Vec::new() };
    let game = hovered.game;
    let hovered_numbers = family.has_numbers().then(|| item_numbers(hovered, base(&hovered.base_type).map(|(_, p)| p).as_ref(), &WrittenDefences::default()));
    let mut out = Vec::new();
    for (slot, item) in &set.slots {
        let slot = pob_slot(slot, item);
        if !family.fits(&slot) || (item.name.trim().is_empty() && item.base.trim().is_empty()) {
            continue;
        }
        let read = |known: &Option<(String, BaseProps)>| {
            let class = known.as_ref().and_then(|(class, _)| item_class_line(game, class));
            parse_item(&clipboard_text(item, class.as_deref()), game, data).ok()
        };
        // A magic item's base is inside its name: the item text finds it.
        let mut known = base(&item.base);
        let mut parsed = read(&known);
        if known.is_none()
            && let Some(found) = parsed.as_ref().and_then(|p| base(&p.base_type))
        {
            known = Some(found);
            parsed = read(&known);
        }
        let Some(parsed) = parsed else { continue };
        match Family::of(&parsed) {
            Some(theirs) if !theirs.alike(&family) => continue,
            // Without the base it may be anything: only a slot that holds one kind of item tells.
            None if slot.starts_with("Weapon 2") => continue,
            _ => {}
        }
        let rows = match &hovered_numbers {
            Some(mine) => {
                let written = WrittenDefences::read(item.raw.as_deref().unwrap_or(""));
                diff(mine, &item_numbers(&parsed, known.as_ref().map(|(_, p)| p), &written))
            }
            None => Vec::new(),
        };
        out.push(SlotComparison { slot, item: item.clone(), rows });
    }
    out
}

/// [`compare_with_bases`] with the bases of the game's modifier table, when it is loaded.
pub fn compare_with_set(hovered: &ParsedItem, set: &ItemSet, data: &GameData, table: Option<&ModTable>) -> Vec<SlotComparison> {
    let base = |name: &str| table.and_then(|t| t.base(name)).map(|b| (b.item_class.clone(), b.props));
    compare_with_bases(hovered, set, data, &base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_pob_xml;

    fn data(game: Game) -> &'static GameData {
        use std::sync::OnceLock;
        static POE1: OnceLock<GameData> = OnceLock::new();
        static POE2: OnceLock<GameData> = OnceLock::new();
        let load = || {
            let prefix = if game == Game::Poe1 { "trade" } else { "trade2" };
            let read = |what: &str| std::fs::read_to_string(format!("{}/../../testdata/api/{prefix}_data_{what}.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
            GameData::from_json(game, &read("stats"), &read("items"), &read("static")).unwrap()
        };
        match game {
            Game::Poe1 => POE1.get_or_init(load),
            Game::Poe2 => POE2.get_or_init(load),
        }
    }

    fn fixture(game: Game, name: &str) -> ParsedItem {
        let text = std::fs::read_to_string(format!("{}/../../testdata/items/{}/{name}.txt", env!("CARGO_MANIFEST_DIR"), game.short())).unwrap();
        parse_item(&text, game, data(game)).unwrap()
    }

    /// Bases as the game data of December 2026 has them (RePoE 3.30.0.6 and 1.0.0.4.3).
    fn bases(name: &str) -> Option<(String, BaseProps)> {
        let weapon = |class: &str, physical, attack_time, crit| Some((class.to_owned(), BaseProps { physical: Some(physical), attack_time: Some(attack_time), crit: Some(crit), ..BaseProps::default() }));
        let armour = |class: &str, props: BaseProps| Some((class.to_owned(), props));
        match name {
            "Despot Axe" => weapon("Two Hand Axe", (90, 122), 714, 500),
            "Vaal Axe" => weapon("Two Hand Axe", (104, 174), 870, 500),
            "Imbued Wand" => weapon("Wand", (27, 50), 625, 800),
            "Secutor Helm" => armour("Helmet", BaseProps { armour: Some((98, 116)), evasion: Some((98, 116)), ..BaseProps::default() }),
            "Visored Helm" => armour("Helmet", BaseProps { armour: Some((54, 54)), evasion: Some((46, 46)), ..BaseProps::default() }),
            "Royal Burgonet" => armour("Helmet", BaseProps { armour: Some((377, 434)), ..BaseProps::default() }),
            "Glorious Plate" => armour("Body Armour", BaseProps { armour: Some((776, 892)), ..BaseProps::default() }),
            "Vaal Regalia" => armour("Body Armour", BaseProps { energy_shield: Some((171, 197)), ..BaseProps::default() }),
            "Sapphire Ring" | "Ruby Ring" => Some(("Ring".to_owned(), BaseProps::default())),
            "Divine Life Flask" | "Hallowed Life Flask" => Some(("LifeFlask".to_owned(), BaseProps::default())),
            _ => None,
        }
    }

    /// The same item with the numbers of its text taken away: what is left is worked out.
    fn worked_out(item: &ParsedItem, written: WrittenDefences) -> ItemNumbers {
        let mut bare = item.clone();
        bare.weapon = None;
        bare.defences = Defences::default();
        item_numbers(&bare, bases(&item.base_type).map(|(_, p)| p).as_ref(), &written)
    }

    #[test]
    fn weapon_damage_is_worked_out_as_the_game_shows_it() {
        for name in ["weapon_brood_butcher", "weapon_frosted_vaal_axeof_recuperation"] {
            let item = fixture(Game::Poe1, name);
            assert_eq!(worked_out(&item, WrittenDefences::default()), item_numbers(&item, None, &WrittenDefences::default()), "{name}");
        }
        let brood = item_numbers(&fixture(Game::Poe1, "weapon_brood_butcher"), None, &WrittenDefences::default());
        assert_eq!(brood.get(CompareStat::PhysicalDps), Some(198.1));
        assert_eq!(brood.get(CompareStat::AttacksPerSecond), Some(1.4));
        assert_eq!(brood.get(CompareStat::CritChance), Some(5.0));
    }

    #[test]
    fn defences_are_worked_out_as_the_game_shows_them() {
        // Path of Exile 2 bases have one value.
        let ironride = fixture(Game::Poe2, "helmet_ironride");
        assert_eq!(worked_out(&ironride, WrittenDefences::default()), item_numbers(&ironride, None, &WrittenDefences::default()));
        // A Path of Exile base rolls within a range; this one at its bottom.
        let havoc = fixture(Game::Poe1, "helmet_havoc_ward");
        let bottom = WrittenDefences { percentiles: [Some(0.0), Some(0.0), None, None], ..WrittenDefences::default() };
        assert_eq!(worked_out(&havoc, bottom).get(CompareStat::Armour), Some(163.0));
        assert_eq!(item_numbers(&havoc, None, &WrittenDefences::default()).get(CompareStat::Armour), Some(164.0));
        // What Path of Building wrote down wins over the range.
        let written = WrittenDefences { values: [Some(164.0), Some(164.0), None, None], ..WrittenDefences::default() };
        assert_eq!(worked_out(&havoc, written), item_numbers(&havoc, None, &WrittenDefences::default()));
        // Without the base nothing is guessed.
        let mut bare = havoc.clone();
        bare.defences = Defences::default();
        assert_eq!(item_numbers(&bare, None, &WrittenDefences::default()).get(CompareStat::Armour), None);
    }

    #[test]
    fn runic_ward_modifiers_count_as_ward() {
        let text = "Item Class: Body Armours\nRarity: Rare\nDoom Shell\nTest Vest\n--------\nItem Level: 80\n--------\n+25 to maximum Runic Ward (rune)\n20% increased Runic Ward\n";
        let item = parse_item(text, Game::Poe2, data(Game::Poe2)).unwrap();
        let base = BaseProps { ward: Some((75, 75)), ..BaseProps::default() };
        assert_eq!(item_numbers(&item, Some(&base), &WrittenDefences::default()).get(CompareStat::Ward), Some(120.0));
    }

    #[test]
    fn written_defences_are_read() {
        let w = WrittenDefences::read("Rarity: RARE\nX\nY\nArmourBasePercentile: 0.25\nEvasion: 312\nEnergy Shield: 0\nWardBasePercentile: 3");
        assert_eq!(w.percentiles, [Some(0.25), None, None, Some(1.0)]);
        assert_eq!(w.values, [None, Some(312.0), None, None]);
    }

    #[test]
    fn shapes_read_signs_and_reductions() {
        assert_eq!(shape("Adds 23 to 48 Physical Damage"), ("adds # to # physical damage".to_owned(), vec![23.0, 48.0]));
        assert_eq!(shape("+1.5% to Critical Hit Chance"), ("#% to critical hit chance".to_owned(), vec![1.5]));
        assert_eq!(shape("8% reduced Attack Speed"), ("#% increased attack speed".to_owned(), vec![-8.0]));
        assert_eq!(shape("-12% to Chaos Resistance"), ("#% to chaos resistance".to_owned(), vec![-12.0]));
        assert_eq!(shape("Two-Toned Boots"), ("two-toned boots".to_owned(), vec![]));
    }

    #[test]
    fn item_classes_follow_the_game() {
        assert_eq!(item_class_line(Game::Poe1, "Body Armour").as_deref(), Some("Body Armours"));
        assert_eq!(item_class_line(Game::Poe1, "LifeFlask").as_deref(), Some("Life Flasks"));
        assert_eq!(item_class_line(Game::Poe1, "Warstaff").as_deref(), Some("Warstaves"));
        assert_eq!(item_class_line(Game::Poe2, "Warstaff").as_deref(), Some("Quarterstaves"));
        assert_eq!(item_class_line(Game::Poe2, "UtilityFlask").as_deref(), Some("Charms"));
        assert_eq!(item_class_line(Game::Poe2, "TowerShield").as_deref(), Some("Tower Shields"));
        assert_eq!(item_class_line(Game::Poe1, "Boots").as_deref(), Some("Boots"));
        assert_eq!(item_class_line(Game::Poe1, "StackableCurrency"), None);
    }

    fn build_set(xml: &str) -> ItemSet {
        let build = parse_pob_xml(&std::fs::read_to_string(format!("{}/../../testdata/builds/{xml}", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap();
        build.item_sets.into_iter().find(|s| s.active).unwrap()
    }

    #[test]
    fn a_helmet_is_compared_with_the_builds_helmet() {
        let set = build_set("pob_poe1.xml");
        let hovered = fixture(Game::Poe1, "helmet_havoc_ward");
        let found = compare_with_bases(&hovered, &set, data(Game::Poe1), &bases);
        assert_eq!(found.iter().map(|c| c.slot.as_str()).collect::<Vec<_>>(), ["Helmet"]);
        let rows: BTreeMap<CompareStat, (Option<f64>, Option<f64>)> = found[0].rows.iter().map(|d| (d.stat, (d.equipped, d.hovered))).collect();
        // Dread Crown: the top of Royal Burgonet's range with 20% quality, 92 life, 10% (crafted,
        // settled at a quarter of 9-12) and 45% fire, 28% cold (the middle of 25-30: no roll written).
        assert_eq!(rows[&CompareStat::Armour], (Some(521.0), Some(164.0)));
        assert_eq!(rows[&CompareStat::Life], (Some(92.0), Some(0.0)));
        assert_eq!(rows[&CompareStat::FireResistance], (Some(55.0), Some(0.0)));
        assert_eq!(rows[&CompareStat::ColdResistance], (Some(28.0), Some(0.0)));
        assert_eq!(rows[&CompareStat::LightningResistance], (Some(0.0), Some(24.0)));
        assert_eq!(rows[&CompareStat::TotalResistance], (Some(83.0), Some(24.0)));
        assert_eq!(rows[&CompareStat::Evasion], (Some(0.0), Some(164.0)));
        assert!(found[0].rows.iter().find(|d| d.stat == CompareStat::Armour).unwrap().change() == Some(164.0 - 521.0));
    }

    #[test]
    fn without_the_base_defences_are_unknown_but_modifiers_count() {
        let set = build_set("pob_poe1.xml");
        let hovered = fixture(Game::Poe1, "helmet_havoc_ward");
        let found = compare_with_bases(&hovered, &set, data(Game::Poe1), &|_| None);
        assert_eq!(found.len(), 1);
        let armour = found[0].rows.iter().find(|d| d.stat == CompareStat::Armour).unwrap();
        assert_eq!((armour.equipped, armour.change()), (None, None));
        assert!(found[0].rows.iter().any(|d| d.stat == CompareStat::Life && d.equipped == Some(92.0)));
    }

    #[test]
    fn rings_meet_both_rings_and_other_slots_are_left_alone() {
        let set = build_set("pob_real_perforate_berserker_clusters_3_13.xml");
        let ring = fixture(Game::Poe1, "synthetic_synthesised_ring");
        let slots: Vec<String> = compare_with_bases(&ring, &set, data(Game::Poe1), &bases).into_iter().map(|c| c.slot).collect();
        assert_eq!(slots, ["Ring 1", "Ring 2"]);
        // A two-handed axe goes against the main hand of both weapon sets, not the off hand.
        let axe = fixture(Game::Poe1, "weapon_brood_butcher");
        let slots: Vec<String> = compare_with_bases(&axe, &set, data(Game::Poe1), &bases).into_iter().map(|c| c.slot).collect();
        assert_eq!(slots, ["Weapon 1", "Weapon 1 Swap"]);
    }

    #[test]
    fn flasks_meet_flasks_of_their_kind_without_numbers() {
        let set = build_set("pob_poe1.xml");
        let flask = fixture(Game::Poe1, "flask_hallowed_life_flask");
        let found = compare_with_bases(&flask, &set, data(Game::Poe1), &bases);
        assert_eq!(found.iter().map(|c| c.slot.as_str()).collect::<Vec<_>>(), ["Flask 1"]);
        assert!(found[0].rows.is_empty());
        let mana = ItemSet { slots: vec![("Flask 1".into(), BuildItem { name: "Divine Mana Flask".into(), base: "Divine Mana Flask".into(), rarity: "Normal".into(), ..BuildItem::default() })], ..ItemSet::default() };
        assert!(compare_with_bases(&flask, &mana, data(Game::Poe1), &|n| (n == "Divine Mana Flask").then(|| ("ManaFlask".to_owned(), BaseProps::default()))).is_empty());
    }

    #[test]
    fn build_files_name_slots_by_inventory() {
        let ring = BuildItem { name: "Doom Coil".into(), base: "Ruby Ring".into(), rarity: "Rare".into(), mods: vec!["+30% to Fire Resistance".into()], ..BuildItem::default() };
        let set = ItemSet { slots: vec![("Ring2".into(), ring), ("Helm1".into(), BuildItem::default())], ..ItemSet::default() };
        let hovered = fixture(Game::Poe1, "synthetic_synthesised_ring");
        let found = compare_with_bases(&hovered, &set, data(Game::Poe1), &bases);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].slot, "Ring 2");
        assert!(found[0].rows.iter().any(|d| d.stat == CompareStat::FireResistance && d.equipped == Some(30.0)));
    }

    #[test]
    fn clipboard_text_reads_back() {
        let item = BuildItem {
            name: "Dread Crown".into(),
            base: "Royal Burgonet".into(),
            rarity: "Rare".into(),
            quality: Some(20),
            item_level: Some(86),
            implicit_count: 1,
            mods: vec!["+10% to Fire Resistance (enchant)".into(), "+92 to maximum Life".into(), "+(25-30)% to Cold Resistance (crafted)".into()],
            corrupted: true,
            sockets: Some("R-G-B B".into()),
            ..BuildItem::default()
        };
        let text = clipboard_text(&item, Some("Helmets"));
        assert_eq!(
            text,
            "Item Class: Helmets\nRarity: Rare\nDread Crown\nRoyal Burgonet\n--------\nQuality: +20% (augmented)\n--------\nSockets: R-G-B B\n--------\nItem Level: 86\n--------\n+10% to Fire Resistance (enchant)\n--------\n+92 to maximum Life\n+28% to Cold Resistance (crafted)\n--------\nCorrupted"
        );
        let parsed = parse_item(&text, Game::Poe1, data(Game::Poe1)).unwrap();
        assert_eq!((parsed.quality, parsed.category.as_deref(), parsed.flags.corrupted), (Some(20), Some("armour.helmet"), true));
        assert_eq!(parsed.modifiers.iter().map(|m| m.kind).collect::<Vec<_>>(), [ModKind::Enchant, ModKind::Explicit, ModKind::Crafted]);
    }
}
