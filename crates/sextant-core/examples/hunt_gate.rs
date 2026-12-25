//! Which fixtures the app would ask Path of Building about, per build: the gate of
//! `Engine::compare_for` (`has_slot`, and at least one slot with number rows).
use sextant_core::{Game, GameData, compare::{compare_with_set, has_slot}, parse_item, parse_pob_xml};
fn main() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata");
    let read = |p: String| std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
    for (game, dir, prefix) in [(Game::Poe1, "poe1", "trade"), (Game::Poe2, "poe2", "trade2")] {
        let doc = |w: &str| read(format!("{root}/api/{prefix}_data_{w}.json"));
        let data = GameData::from_json(game, &doc("stats"), &doc("items"), &doc("static")).unwrap();
        let mut builds: Vec<_> = std::fs::read_dir(format!("{root}/builds")).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xml")).collect();
        builds.sort();
        for path in builds {
            let Ok(b) = parse_pob_xml(&std::fs::read_to_string(&path).unwrap()) else { continue };
            if b.game != game { continue }
            let set = &b.item_sets[0];
            for e in std::fs::read_dir(format!("{root}/items/{dir}")).unwrap().flatten() {
                let Ok(item) = parse_item(&std::fs::read_to_string(e.path()).unwrap(), game, &data) else { continue };
                let asked = has_slot(&item) && compare_with_set(&item, set, &data, None).iter().any(|c| !c.rows.is_empty());
                println!("{dir}\t{}\t{}\t{}\t{asked}", path.file_name().unwrap().to_str().unwrap(), e.path().file_stem().unwrap().to_str().unwrap(), has_slot(&item));
            }
        }
    }
}
