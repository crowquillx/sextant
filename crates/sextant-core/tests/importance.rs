//! Which rows of a price check are marked as important, on real items.

mod common;

use common::{all_fixtures, data};
use sextant_core::{Game, Importance, ParsedItem, PriceQuery, Profile, QueryDefaults, parse_item, stat_importance};

/// Every fixture that parses, with its Quick search.
fn items() -> Vec<(String, ParsedItem, PriceQuery)> {
    let mut out = Vec::new();
    for game in [Game::Poe1, Game::Poe2] {
        for (name, text) in all_fixtures(game) {
            if let Ok(item) = parse_item(&text, game, data(game)) {
                let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
                out.push((format!("{game:?}/{name}"), item, q));
            }
        }
    }
    assert!(out.len() > 20, "only {} fixtures parsed", out.len());
    out
}

fn marks(item: &ParsedItem, q: &PriceQuery) -> Vec<Importance> {
    (0..q.stats.len()).map(|i| stat_importance(item, q, i)).collect()
}

#[test]
#[ignore = "prints the marks of every fixture"]
fn dump() {
    for (name, item, q) in items() {
        println!("\n{name}: {} [{}]", item.display_name(), item.category.as_deref().unwrap_or("?"));
        for (s, m) in q.stats.iter().zip(marks(&item, &q)) {
            println!("  {} {} {:<60} {:.2} {}", if s.enabled { "x" } else { " " }, m.level(), s.text.replace('\n', " / "), m.score, m.why);
        }
    }
}

/// The row of a fixture whose trade text is `text`, read from the item itself (not a total).
fn row<'a>(all: &'a [(String, ParsedItem, PriceQuery)], fixture: &str, text: &str) -> (&'a ParsedItem, &'a PriceQuery, usize) {
    let (_, item, q) = all.iter().find(|(n, ..)| n.contains(fixture)).unwrap_or_else(|| panic!("no fixture {fixture}"));
    let i = q.stats.iter().position(|s| s.text == text && matches!(s.source, sextant_core::query::StatSource::Modifier(_))).unwrap_or_else(|| panic!("{fixture} has no {text}"));
    (item, q, i)
}

#[test]
fn what_buyers_look_for_comes_out_on_top() {
    let all = items();
    let level = |fixture: &str, text: &str| {
        let (item, q, i) = row(&all, fixture, text);
        stat_importance(item, q, i).level()
    };
    assert_eq!(level("boot_loath_tread", "#% increased Movement Speed"), 3);
    assert_eq!(level("boot_victory_hoof", "#% increased Movement Speed"), 3, "also when the copy names no tier");
    assert_eq!(level("weapon_gloom_core", "# to Level of all Attack Skills"), 3);
    assert_eq!(level("accessory_victory_eye", "Adds # to # Physical Damage to Attacks"), 3);
    // Local damage is in the DPS filter, local defences in the defence filters.
    assert!(level("weapon_gloom_core", "Adds # to # Fire Damage") <= 1);
    assert!(level("boot_loath_tread", "#% increased Energy Shield") <= 1);
    // A crafted or base modifier is one anyone can have.
    assert!(level("bodyarmour_tempest_sanctuary", "#% increased maximum Life") <= 1);
}

#[test]
fn nothing_is_counted_twice() {
    let all = items();
    let (item, q, i) = row(&all, "armour_pain_guardian", "# to maximum Life");
    let m = stat_importance(item, q, i);
    assert!(m.level() <= 1 && m.why.starts_with("Already counted in"), "{m:?}");
    // With the total unticked the modifier stands on its own again.
    let mut alone = q.clone();
    alone.stats.iter_mut().for_each(|s| s.enabled = false);
    assert!(stat_importance(item, &alone, i).score > m.score);
}

#[test]
fn uniques_are_judged_by_what_tells_copies_apart() {
    let all = items();
    let (item, q, i) = row(&all, "jewel_megalomaniac", "Allocates Incendiary");
    assert_eq!(stat_importance(item, q, i).level(), 3);
    // Three versions of one unique: this line was said to be on every copy.
    let (item, q, i) = row(&all, "accessory_replica_dragonfangs_flight", "+# to Level of all Defiance Banner Gems");
    assert_eq!(stat_importance(item, q, i).why, "Not every copy of this unique has it");
    let (item, q, i) = row(&all, "jewel_elegant_hubris", "Commissioned # coins to commemorate Cadiro");
    assert_eq!(stat_importance(item, q, i).why, "The number decides what this jewel does");
    for (name, item, q) in &all {
        if item.rarity == sextant_core::Rarity::Unique {
            for (s, m) in q.stats.iter().zip(marks(item, q)) {
                assert!(m.level() < 3 || s.enabled, "{name}: {} {m:?}", s.text);
            }
        }
    }
}

#[test]
fn every_row_has_a_sane_mark() {
    for (name, item, q) in items() {
        for (s, m) in q.stats.iter().zip(marks(&item, &q)) {
            assert!((0.0..=1.0).contains(&m.score), "{name}: {} {m:?}", s.text);
            assert!(m.level() <= 1 || !m.why.is_empty() || s.searchable, "{name}: {}", s.text);
            assert!(s.searchable || m.level() == 0, "{name}: a row nobody can tick is not marked");
        }
    }
}

#[test]
fn maximum_resistance_is_measured_against_its_own_rolls() {
    let text = "Item Class: Shields\nRarity: Rare\nDoom Ward\nEzomyte Tower Shield\n--------\nChance to Block: 25%\nArmour: 400\n--------\nItem Level: 84\n--------\n+2% to maximum Fire Resistance\n+40% to Fire Resistance\n";
    let item = parse_item(text, Game::Poe1, data(Game::Poe1)).unwrap();
    let q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    let i = q.stats.iter().position(|s| s.text == "+#% to maximum Fire Resistance").unwrap();
    let m = stat_importance(&item, &q, i);
    // Two percent is a good roll of it, not 4% of a +45% resistance.
    assert!(m.why.contains("67% of the best roll") && m.level() >= 2, "{} {}", m.score, m.why);
}

#[test]
fn totals_and_weapon_crit_are_judged_for_what_they_are() {
    let ring = "Item Class: Rings\nRarity: Rare\nDoom Loop\nRuby Ring\n--------\nItem Level: 84\n--------\n+25% to Fire Resistance (implicit)\n--------\n+70 to maximum Life\n+50 to Strength\n+16% to all Elemental Resistances\n";
    let item = parse_item(ring, Game::Poe1, data(Game::Poe1)).unwrap();
    let mut q = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
    q.stats.iter_mut().for_each(|s| s.enabled = false);
    let total = |text: &str| {
        let i = q.stats.iter().position(|s| s.text == text && matches!(s.source, sextant_core::query::StatSource::Pseudo(_))).unwrap_or_else(|| panic!("no total {text}"));
        stat_importance(&item, &q, i)
    };
    // Strength adds to the life total, so the total says more than the life row.
    let life = total("+# total maximum Life");
    assert!(!life.why.contains("The same as") && life.level() >= 2, "{life:?}");
    // 16% to all elemental resistances is a top roll of its kind, not a low resistance.
    let all = total("+#% total to all Elemental Resistances");
    assert!(!all.why.contains("low total") && all.level() >= 1, "{all:?}");

    // A weapon's critical chance is not part of its damage per second.
    let all = items();
    let (item, q, i) = row(&all, "weapon_phoenix_bane", "#% increased Critical Strike Chance");
    let crit = stat_importance(item, q, i);
    assert!(crit.level() >= 2 && !crit.why.contains("damage per second"), "{crit:?}");
}
