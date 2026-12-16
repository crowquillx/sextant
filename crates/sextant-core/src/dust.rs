//! What a Path of Exile 1 unique disenchants for at Kingsmarch.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::Game;
use crate::item::{ModKind, ParsedItem, Rarity};

fn bases() -> &'static HashMap<&'static str, f64> {
    static BASES: OnceLock<HashMap<&'static str, f64>> = OnceLock::new();
    BASES.get_or_init(|| include_str!("dust.tsv").lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once('\t')).filter_map(|(name, v)| Some((name, v.parse().ok()?))).collect())
}

/// From this item level up the known formulas agree. Below it PoEDB's
/// (<https://poedb.tw/us/Kingsmarch>) gives between a third and four fifths of the one used here.
const AGREED_FROM: u32 = 68;

/// What a unique disenchants for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dust {
    pub amount: u64,
    /// False when the amount may be off: a low item level, or a corrupted item whose copy does
    /// not say which of its implicit modifiers came from the corruption.
    pub exact: bool,
}

/// Thaumaturgic Dust from disenchanting a unique; `None` for anything else, and for uniques
/// whose value is not known. The formula and the values are Awakened PoE Trade's.
pub fn dust_value(item: &ParsedItem) -> Option<Dust> {
    if item.game != Game::Poe1 || item.rarity != Rarity::Unique || item.flags.unidentified {
        return None;
    }
    let base = bases().get(item.name.as_deref()?)?;
    let level = item.item_level?;
    let campaign = level.clamp(46, 68) - 46;
    let maps = level.clamp(68, 84) - 68;
    let per_base = 5 * (50 + 2 * campaign + 3 * campaign / 11 + 25 * maps);
    // Counted by modifier: one can have several lines.
    let corruptions: HashSet<usize> = item.modifiers.iter().filter(|m| item.flags.corrupted && m.info.as_ref().is_some_and(|i| i.header.contains("Corruption Implicit"))).map(|m| m.group).collect();
    let quality = f64::from(item.quality.unwrap_or(0).max(0));
    let increased = 100.0 + 50.0 * item.influences.len() as f64 + 2.0 * quality + 50.0 * corruptions.len() as f64;
    let unnamed_implicit = item.flags.corrupted && item.modifiers.iter().any(|m| m.info.is_none() && m.kind == ModKind::Implicit);
    Some(Dust { amount: (base * f64::from(per_base) * increased / 100.0) as u64, exact: level >= AGREED_FROM && !unnamed_implicit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameData, parse_item};

    #[test]
    fn dust_grows_with_level_quality_and_corruption() {
        let doc = |name: &str| std::fs::read_to_string(format!("{}/../../testdata/api/trade_data_{name}.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let data = GameData::from_json(Game::Poe1, &doc("stats"), &doc("items"), &doc("static")).unwrap();
        let jack = |level: u32, quality: &str, tail: &str| parse_item(&format!("Item Class: Body Armours\nRarity: Unique\nCarcass Jack\nVarnished Coat\n--------\n{quality}Evasion Rating: 500\n--------\nItem Level: {level}\n--------\n50% increased Area of Effect{tail}"), Game::Poe1, &data).unwrap();
        let base = bases()["Carcass Jack"];
        let expect = |per_base: f64| Some(Dust { amount: (base * per_base) as u64, exact: true });
        // The sources disagree on low item levels, so those are not called exact.
        let rough = |per_base: f64| expect(per_base).map(|d| Dust { exact: false, ..d });
        assert_eq!(dust_value(&jack(40, "", "")), rough(250.0));
        assert_eq!(dust_value(&jack(67, "", "")), rough(5.0 * (50.0 + 42.0 + 5.0)));
        assert_eq!(dust_value(&jack(68, "", "")), expect(5.0 * (50.0 + 44.0 + 6.0)));
        assert_eq!(dust_value(&jack(84, "", "")), expect(2500.0));
        assert_eq!(dust_value(&jack(100, "", "")), expect(2500.0), "no more past 84");
        assert_eq!(dust_value(&jack(84, "Quality: +20% (augmented)\n", "")), expect(2500.0 * 1.4));
        assert_eq!(dust_value(&jack(84, "", "\n--------\nCorrupted")), expect(2500.0));
        // Corruption implicits add to it: each one, not each of its lines.
        let implicit = |header: &str, lines: &str| parse_item(&format!("Item Class: Body Armours\nRarity: Unique\nCarcass Jack\nVarnished Coat\n--------\nItem Level: 84\n--------\n{header}{lines}\n--------\n50% increased Area of Effect\n--------\nCorrupted"), Game::Poe1, &data).unwrap();
        let two_lines = "+1 to Level of Socketed Gems\n10% increased Attributes";
        assert_eq!(dust_value(&implicit("{ Corruption Implicit Modifier }\n", two_lines)), expect(2500.0 * 1.5));
        // A plain copy does not say where the implicit comes from.
        assert_eq!(dust_value(&implicit("", "10% increased Attributes (implicit)")), rough(2500.0));
        assert_eq!(dust_value(&jack(84, "", "\n--------\nUnidentified")), None);
        assert_eq!(dust_value(&parse_item("Item Class: Belts\nRarity: Rare\nX Y\nLeather Belt\n--------\nItem Level: 84", Game::Poe1, &data).unwrap()), None);
        assert!(bases().len() > 1000);
    }
}
