//! The map check against every real map and waystone clipboard text in `testdata/items`.

mod common;

use sextant_core::{Game, MapProfile, RuleSet, Severity, check_map, classify_map_line, default_danger_rules};

fn map_fixtures(game: Game) -> Vec<(String, String)> {
    common::all_fixtures(game).into_iter().filter(|(name, _)| name.starts_with("map_") || name.starts_with("waystone_")).collect()
}

/// Every modifier the parser reads off every map and waystone fixture is owned by a
/// catalogue rule: none is left "unknown".
#[test]
fn every_fixture_modifier_is_classified() {
    let mut modifiers = 0;
    let mut items = 0;
    for game in [Game::Poe1, Game::Poe2] {
        let rules = RuleSet::defaults(game);
        for (name, text) in map_fixtures(game) {
            let item = sextant_core::parse_item(&text, game, common::data(game)).unwrap_or_else(|e| panic!("{name}: {e}"));
            let check = rules.check(&item);
            let unknown: Vec<&str> = check.unknown.iter().map(|&i| item.modifiers[i].text.as_str()).collect();
            assert!(unknown.is_empty(), "{game:?} {name}: unclassified modifiers {unknown:#?}");
            // Every modifier lands in exactly one of the three lists.
            assert_eq!(check.dangers.len() + check.good.len() + check.recognised.len(), item.modifiers.len(), "{name}");
            assert_eq!(check.worst, check.dangers.first().map(|w| w.severity), "{name}");
            for m in &item.modifiers {
                for line in m.text.lines() {
                    assert!(classify_map_line(game, line).is_some(), "{game:?} {name}: {line:?}");
                }
            }
            modifiers += item.modifiers.len();
            items += 1;
        }
    }
    assert!(items >= 30 && modifiers >= 130, "{items} items, {modifiers} modifiers");
}

/// The same over the raw text, independent of the item parser: in the advanced copy
/// format every line under a `{ ... Modifier ... }` heading is a modifier line.
#[test]
fn every_annotated_fixture_line_is_classified() {
    let range = regex::Regex::new(r"\(-?\d+(?:\.\d+)?-+-?\d+(?:\.\d+)?\)").unwrap();
    let mut lines = 0;
    for game in [Game::Poe1, Game::Poe2] {
        for (name, text) in map_fixtures(game) {
            for section in text.split("--------") {
                if !section.lines().any(|l| l.trim_start().starts_with('{') && l.contains("Modifier")) {
                    continue;
                }
                for line in section.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('{') && !l.starts_with('(')) {
                    let line = range.replace_all(line, "");
                    let line = line.split(" — ").next().unwrap_or("").trim_end_matches(" (implicit)");
                    assert!(classify_map_line(game, line).is_some(), "{game:?} {name}: {line:?}");
                    lines += 1;
                }
            }
        }
    }
    assert!(lines >= 40, "{lines}");
}

#[test]
fn real_map_is_rated() {
    let item = common::item(Game::Poe1, "map_terror_grind");
    let check = check_map(&item, &default_danger_rules(Game::Poe1));
    let rated: Vec<(&str, Severity)> = check.dangers.iter().map(|w| (w.rule_id.as_str(), w.severity)).collect();
    assert_eq!(rated, [("reflect-physical", Severity::Deadly), ("power-charges", Severity::Info), ("crit-resist", Severity::Info), ("impale", Severity::Info), ("temporary-revive", Severity::Info)]);
    assert_eq!(check.worst, Some(Severity::Deadly));
    // "93% more Monster Life" is known but not reported by default.
    assert_eq!(check.recognised.len(), 1);
    assert!(check.good.is_empty() && check.unknown.is_empty());

    // A minion build does not care about reflect and wants the extra rares.
    let mut profile = MapProfile::default();
    profile.ignore.insert("reflect-physical".into());
    profile.wanted.insert("temporary-revive".into());
    let check = profile.rule_set(Game::Poe1).unwrap().check(&item);
    assert_eq!(check.worst, Some(Severity::Info));
    assert_eq!(check.good.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Rare monsters in area Temporarily Revive on death"]);
    assert!(check.dangers.iter().all(|w| w.rule_id != "reflect-physical"));
    assert_eq!(check.recognised.len(), 2);
}

#[test]
fn real_waystone_is_rated() {
    let item = common::item(Game::Poe2, "waystone_barren_frontier");
    let check = check_map(&item, &default_danger_rules(Game::Poe2));
    assert_eq!(check.dangers[0].rule_id, "penetration");
    assert_eq!(check.dangers[0].severity, Severity::Warning);
    // Seven of the eight modifiers are reported; "more Monster Life" is only recognised.
    assert_eq!((check.dangers.len(), check.recognised.len()), (7, 1), "{:#?}", check.dangers);
    assert!(check.unknown.is_empty());

    let item = common::item(Game::Poe2, "waystone_putrid_navigation");
    let check = check_map(&item, &default_danger_rules(Game::Poe2));
    let good: Vec<&str> = check.good.iter().map(|w| w.rule_id.as_str()).collect();
    assert_eq!(good, ["more-magic-monsters", "more-rare-monsters"]);
    assert_eq!(check.worst, Some(Severity::Warning));
    assert!(check.dangers.iter().any(|w| w.rule_id == "less-recovery"));
    // An unknown line is reported as unknown, not as safe.
    let mut odd = item.clone();
    odd.modifiers[0].text = "Players are followed by a Friendly Llama".into();
    assert_eq!(check_map(&odd, &default_danger_rules(Game::Poe2)).unknown, [0]);
}
