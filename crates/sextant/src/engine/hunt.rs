//! Hunt bench for the engine-side view work (test builds only).
use super::build::{Library, Shown, build_view_with};
use super::tree::{TreeShown, tree_view_with};
use sextant_core::Game;
use sextant_core::build::parse_pob_xml;
use sextant_core::tree::PassiveTree;
use std::time::Instant;

fn time<R>(name: &str, mut f: impl FnMut() -> R) {
    let mut v = Vec::new();
    let all = Instant::now();
    while v.len() < 5 || (all.elapsed().as_millis() < 400 && v.len() < 300) {
        let t = Instant::now();
        std::hint::black_box(f());
        v.push(t.elapsed().as_secs_f64() * 1e3);
    }
    v.sort_by(f64::total_cmp);
    println!("{name:<48} median {:>9.3} ms  p10 {:>9.3}  p90 {:>9.3}  n={}", v[v.len() / 2], v[v.len() / 10], v[v.len() * 9 / 10], v.len());
}

#[test]
#[ignore]
fn hunt_views() {
    let dir = std::path::PathBuf::from(std::env::var_os("HUNT_OUT").unwrap());
    for (game, label) in [(Game::Poe1, "poe1_3.28.0"), (Game::Poe2, "poe2_1.0.0")] {
        println!("== {game:?}");
        let tree = PassiveTree::from_compact_json(&std::fs::read_to_string(dir.join(format!("tree_{label}.json"))).unwrap()).unwrap();
        let build = parse_pob_xml(&std::fs::read_to_string(dir.join(format!("build_{}.xml", game.short()))).unwrap()).unwrap();
        for spec in [4usize, 10, 11] {
            let shown = TreeShown { spec, compare: None, level: Some(92), art: true };
            time(&format!("tree_view_with stage {}", spec + 1), || tree_view_with(&build, &shown, &tree, label));
        }
        time("tree_view_with stage 12 compared with 11", || tree_view_with(&build, &TreeShown { spec: 11, compare: Some(10), level: Some(92), art: true }, &tree, label));
        time("next_passives stage 12", || super::tree::next_passives(&build, 11, Some(92), &tree));
        time("build_view_with", || build_view_with(&build, &Shown::default(), None));
        let mut library = Library::default();
        for i in 0..30 {
            let mut b = build.clone();
            b.name = format!("Build {i}");
            library.add(b, String::new());
        }
        let json = serde_json::to_vec(&library).unwrap();
        println!("library of 30: {} KB", json.len() / 1024);
        time("library to json", || serde_json::to_vec(&library).unwrap());
        time("library from json", || serde_json::from_slice::<Library>(&json).unwrap());
        time("30 fingerprints", || library.builds.iter().map(|b| b.build.fingerprint()).collect::<Vec<_>>());
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/hunt-library.json");
        time("library save (fsync)", || crate::store::save(&path, &library, false).unwrap());
    }
}
