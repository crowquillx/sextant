mod common;
use common::*;
use sextant_core::{Game, Profile, parse_item};

/// Every fixture parses, and the overall stat match rate stays high.
#[test]
fn all_fixtures_parse() {
    for game in Game::ALL {
        let mut total = 0;
        let mut matched = 0;
        let mut misses = Vec::new();
        for (name, text) in all_fixtures(game) {
            let item = parse_item(&text, game, data(game)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(!item.base_type.is_empty(), "{name}: empty base type");
            for m in &item.modifiers {
                total += 1;
                if m.matched() {
                    matched += 1;
                } else {
                    misses.push(format!("{name}: [{}] {}", m.kind.label(), m.text.replace('\n', " / ")));
                }
            }
            if std::env::var("SEXTANT_DUMP").is_ok() {
                println!("{name}: {:?} | name={:?} base={:?} known={} cat={:?} disc={:?} ex={:?} mods={}", item.rarity, item.name, item.base_type, item.known, item.category, item.discriminator, item.exchange_id, item.modifiers.len());
            }
        }
        println!("{}: {matched}/{total} modifiers matched", game.short());
        for m in &misses {
            println!("  MISS {m}");
        }
        assert!(matched as f64 >= total as f64 * 0.9, "{}: match rate too low ({matched}/{total})", game.short());
    }
}

/// Debug helper: `SEXTANT_ITEM=poe1/map_divine_vessel cargo test -p sextant-core --test survey dump_one -- --nocapture`.
#[test]
fn dump_one() {
    let Ok(spec) = std::env::var("SEXTANT_ITEM") else { return };
    for spec in spec.split(',') {
        let (g, name) = spec.split_once('/').expect("game/name");
        let game = if g == "poe1" { Game::Poe1 } else { Game::Poe2 };
        let item = item(game, name);
        println!("== {spec}");
        for m in &item.modifiers {
            println!("  [{}] {:?} values={:?} ranges={:?} -> {:?}", m.kind.label(), m.text, m.values, m.ranges.iter().flatten().count(), m.stat.as_ref().map(|s| (&s.ids, &s.text, s.value, s.inverted, s.local)));
        }
        println!("  pseudos: {:?}", item.pseudos.iter().map(|p| (&p.id, p.value, &p.sources)).collect::<Vec<_>>());
        println!("  other: {:?}", item.other_text);
        if std::env::var("SEXTANT_FULL").is_ok() {
            let mut it = item.clone();
            it.raw.clear();
            it.modifiers.clear();
            println!("{it:#?}");
        }
    }
}

/// Debug helper: prints the Quick Price request bodies for `SEXTANT_QUERY=poe1/name[:Profile],...`.
#[test]
fn dump_query() {
    let Ok(spec) = std::env::var("SEXTANT_QUERY") else { return };
    for spec in spec.split(',') {
        let (g, name) = spec.split_once('/').expect("game/name");
        let game = if g == "poe1" { Game::Poe1 } else { Game::Poe2 };
        let (name, profile) = name.split_once(':').unwrap_or((name, "QuickPrice"));
        let profile = Profile::ALL.into_iter().find(|p| format!("{p:?}") == profile).unwrap_or_else(|| panic!("no profile {profile}"));
        let item = item(game, name);
        let q = sextant_core::PriceQuery::suggest(&item, profile, &sextant_core::QueryDefaults::default());
        println!("TRADE {spec} {}", q.to_trade_json());
        if let Some(ex) = q.to_exchange_json() {
            println!("EXCHANGE {spec} {ex}");
        }
    }
}
