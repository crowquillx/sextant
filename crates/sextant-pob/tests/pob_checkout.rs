//! Runs a real Path of Building, in this process, on the builds and items in `testdata/`.
//!
//! Skipped unless `SEXTANT_POB1_DIR` and/or `SEXTANT_POB2_DIR` point at a Path of Building
//! folder: an install or a copy of its repository. PoB needs about 400 MiB and a few seconds.
//!
//! The exact numbers were taken from PoB's own HeadlessWrapper.lua, run by LuaJIT with the C
//! lua-utf8 module, on PoB 2.69.1 and PoB2 0.26.0; with other versions only their shape is checked.
//!
//! ```sh
//! SEXTANT_POB1_DIR=~/src/PathOfBuilding SEXTANT_POB2_DIR=~/src/PathOfBuilding-PoE2 \
//!     cargo test -p sextant-pob --test pob_checkout -- --nocapture
//! ```
#![cfg(feature = "engine")]

use std::path::{Path, PathBuf};

use sextant_core::Game;
use sextant_pob::engine::{Engine, Paths};
use sextant_pob::locate;

fn testdata(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(rel)).unwrap()
}

fn engine(var: &str, game: Game) -> Option<(Engine, String)> {
    let dir = PathBuf::from(std::env::var_os(var)?);
    let install = locate::inspect(&dir, game).unwrap_or_else(|e| panic!("{var}={}: {e}", dir.display()));
    let user = tempfile::tempdir().unwrap();
    let engine = Engine::start(&Paths { script_dir: &install.script_dir, lua_dir: install.lua_dir.as_deref(), user_dir: &user.path().join("missing") }).unwrap();
    assert_eq!(engine.version(), install.version);
    Some((engine, install.version))
}

fn close(a: Option<f64>, b: f64) -> bool {
    a.is_some_and(|a| (a - b).abs() <= 1e-6 * b.abs().max(1.0))
}

#[test]
fn path_of_building_1_compares_a_ring() {
    let Some((pob, version)) = engine("SEXTANT_POB1_DIR", Game::Poe1) else {
        eprintln!("SEXTANT_POB1_DIR is not set; skipped");
        return;
    };
    let base = pob.load(&testdata("builds/pob_real_perforate_berserker_clusters_3_13.xml")).unwrap();
    assert_eq!(base.main_skill.as_deref(), Some("Perforate"));
    assert_eq!((base.class.as_deref(), base.ascendancy.as_deref(), base.level), (Some("Marauder"), Some("Berserker"), Some(93)));

    let cmp = pob.compare(&testdata("items/poe1/accessory_twice_corrupted_ring.txt"), None).unwrap();
    assert_eq!(cmp.item, "Brood Circle, Ruby Ring");
    assert_eq!(cmp.before, base.stats);
    let slots: Vec<_> = cmp.slots.iter().map(|s| (s.slot.as_str(), s.replaces.as_deref())).collect();
    assert_eq!(slots, [("Ring 2", Some("Blight Whorl, Steel Ring")), ("Ring 1", Some("Blight Eye, Steel Ring"))]);
    for (slot, changes) in cmp.changes() {
        eprintln!("{}:", slot.label);
        for c in changes {
            eprintln!("  {:<22} {:>14.1} → {:>14.1}", c.label, c.before, c.after);
        }
    }

    if version == "2.69.1" {
        let (b, r2, r1) = (&cmp.before, &cmp.slots[0].after, &cmp.slots[1].after);
        assert!(close(b.combined_dps, 37515247.077226) && close(b.life, 4961.0) && close(b.ehp, 23846.452526399));
        assert!(close(r2.combined_dps, 36490349.637228) && close(r2.life, 4776.0) && close(r2.ehp, 19892.147023611));
        assert!(close(r2.cold_res, 63.0) && close(r2.lightning_res, 50.0));
        assert!(close(r1.combined_dps, 35886723.50694) && close(r1.life, 4720.0) && close(r1.ehp, 21814.947585251));
    }

    // One slot only, and slots the item can't go in.
    let one = pob.compare(&testdata("items/poe1/accessory_twice_corrupted_ring.txt"), Some("Ring 1")).unwrap();
    assert_eq!(one.slots.len(), 1);
    assert_eq!(one.slots[0].after, cmp.slots[1].after);
    assert!(pob.compare(&testdata("items/poe1/accessory_twice_corrupted_ring.txt"), Some("Helmet")).is_err());
    assert!(pob.compare("Rarity: Rare\nNothing\nNo Such Base", None).is_err());

    // A PoB code loads the same way through the client; here the XML is reloaded directly.
    let again = pob.load(&testdata("builds/pob_real_perforate_berserker_clusters_3_13.xml")).unwrap();
    assert_eq!(again.stats, base.stats);
}

#[test]
fn path_of_building_2_compares_boots() {
    let Some((pob, version)) = engine("SEXTANT_POB2_DIR", Game::Poe2) else {
        eprintln!("SEXTANT_POB2_DIR is not set; skipped");
        return;
    };
    let base = pob.load(&testdata("builds/pob_poe2.xml")).unwrap();
    assert!(base.stats.life.is_some_and(|l| l > 0.0), "{base:?}");
    assert!(base.stats.spirit.is_some());
    let cmp = pob.compare(&testdata("items/poe2/boot_thunderstep.txt"), None).unwrap();
    assert_eq!(cmp.slots.iter().map(|s| s.slot.as_str()).collect::<Vec<_>>(), ["Boots"]);
    let changes = cmp.before.changes(&cmp.slots[0].after);
    eprintln!("{} in {}: {changes:#?}", cmp.item, cmp.slots[0].label);
    // Thunderstep has +33% lightning resistance and more evasion.
    assert!(changes.iter().any(|c| c.label == "Lightning resistance" && c.better()));
    assert_eq!(cmp.slots[0].replaces, None);
    if version == "0.26.0" {
        let (b, a) = (&cmp.before, &cmp.slots[0].after);
        assert_eq!(base.main_skill.as_deref(), Some("Lightning Arrow"));
        assert!(close(b.full_dps, 233.64930307875) && close(b.life, 1355.0) && close(b.ehp, 1221.1832901488) && close(b.spirit, 100.0));
        assert!(close(a.full_dps, 233.64930307875) && close(a.evasion, 173.0) && close(a.ehp, 1375.1236342707));
        assert!(close(a.fire_res, -38.0) && close(a.lightning_res, 45.0) && close(a.movement_speed, 1.1));
    }
}

/// A character as the website answers for it. No recording of a real one exists: the items worn
/// are real ones, recorded from the trade API (which has the same shape), around a made-up character.
fn site_character(game: Game, class: &str, worn: &[(&str, serde_json::Value)], skills: serde_json::Value, passives: serde_json::Value) -> String {
    let items: Vec<serde_json::Value> = worn
        .iter()
        .map(|(slot, item)| {
            let mut item = item.clone();
            item["inventoryId"] = (*slot).into();
            item["x"] = 0.into();
            item["y"] = 0.into();
            item
        })
        .collect();
    let answer = serde_json::json!({ "character": { "name": "Zap", "league": "Standard", "class": class, "level": 90 }, "items": items, "skills": skills });
    let build = sextant_core::build::parse_character(game, Some(&answer.to_string()), Some(&passives.to_string()), None).unwrap();
    build.extras.site.unwrap()
}

fn recorded(file: &str, index: usize) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(&testdata(file)).unwrap()["result"][index]["item"].clone()
}

#[test]
fn path_of_building_1_imports_a_character() {
    let Some((pob, _)) = engine("SEXTANT_POB1_DIR", Game::Poe1) else {
        eprintln!("SEXTANT_POB1_DIR is not set; skipped");
        return;
    };
    let mut robe = recorded("net/poe1_fetch.json", 0);
    robe["sockets"] = serde_json::json!([{"group": 0, "attr": "S", "sColour": "R"}, {"group": 0, "attr": "S", "sColour": "R"}]);
    robe["socketedItems"] = serde_json::json!([
        {"socket": 0, "typeLine": "Cyclone", "baseType": "Cyclone", "support": false, "properties": [{"name": "Level", "values": [["20 (Max)", 0]]}, {"name": "Quality", "values": [["+20%", 1]]}]},
        {"socket": 1, "typeLine": "Melee Physical Damage Support", "baseType": "Melee Physical Damage Support", "support": true, "properties": [{"name": "Level", "values": [["20", 0]]}]}
    ]);
    let ring = serde_json::json!({"frameType": 2, "name": "Pain Circle", "typeLine": "Ruby Ring", "baseType": "Ruby Ring", "ilvl": 84, "identified": true,
        "implicitMods": ["+25% to Fire Resistance"], "explicitMods": [{"description": "+70 to maximum Life"}]});
    let character = |worn: &[(&str, serde_json::Value)]| site_character(Game::Poe1, "Juggernaut", worn, serde_json::json!([]), serde_json::json!({"hashes": [47175, 31628], "items": []}));
    let (bare, _) = pob.import(&character(&[("BodyArmour", robe.clone())])).unwrap();
    let (base, xml) = pob.import(&character(&[("BodyArmour", robe), ("Ring", ring)])).unwrap();
    eprintln!("{base:#?}");
    assert_eq!((base.class.as_deref(), base.ascendancy.as_deref(), base.level), (Some("Marauder"), Some("Juggernaut"), Some(90)));
    assert_eq!(base.main_skill.as_deref(), Some("Cyclone"));
    assert!(base.stats.life.unwrap() >= bare.stats.life.unwrap() + 70.0);
    assert_eq!(base.stats.fire_res.unwrap() - bare.stats.fire_res.unwrap(), 25.0);
    // The document it returns is the same character, and items compare against it.
    assert_eq!(pob.load(&xml).unwrap().stats, base.stats);
    let cmp = pob.compare(&testdata("items/poe1/accessory_twice_corrupted_ring.txt"), Some("Ring 1")).unwrap();
    assert!(cmp.slots[0].replaces.as_deref().unwrap().contains("Pain Circle"));
    assert!(pob.import("{").is_err());
}

#[test]
fn path_of_building_2_imports_a_character() {
    let Some((pob, _)) = engine("SEXTANT_POB2_DIR", Game::Poe2) else {
        eprintln!("SEXTANT_POB2_DIR is not set; skipped");
        return;
    };
    let skills = serde_json::json!([{"typeLine": "Spark", "baseType": "Spark", "support": false, "properties": [{"name": "[Level]", "values": [["20", 1]]}, {"name": "[Quality]", "values": [["+20%", 1]]}], "socketedItems": []}]);
    let character = |worn: &[(&str, serde_json::Value)]| site_character(Game::Poe2, "Stormweaver", worn, skills.clone(), serde_json::json!({"hashes": [], "specialisations": {}, "items": []}));
    let (bare, _) = pob.import(&character(&[])).unwrap();
    let (base, xml) = pob.import(&character(&[("Ring", recorded("net/poe2_fetch.json", 0))])).unwrap();
    eprintln!("{base:#?}");
    assert_eq!((base.class.as_deref(), base.ascendancy.as_deref(), base.level), (Some("Sorceress"), Some("Stormweaver"), Some(90)));
    assert_eq!(base.main_skill.as_deref(), Some("Spark"));
    assert!(base.stats.combined_dps.is_some_and(|d| d > 0.0));
    assert_ne!(base.stats, bare.stats);
    assert_eq!(pob.load(&xml).unwrap().stats, base.stats);
}
