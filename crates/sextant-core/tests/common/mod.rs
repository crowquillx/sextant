#![allow(dead_code)]
use std::path::PathBuf;
use std::sync::OnceLock;

use sextant_core::{Game, GameData, ParsedItem, parse_item};

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn load(game: Game) -> GameData {
    let prefix = match game {
        Game::Poe1 => "trade",
        Game::Poe2 => "trade2",
    };
    let read = |what: &str| std::fs::read_to_string(root().join(format!("testdata/api/{prefix}_data_{what}.json"))).expect("api fixture");
    GameData::from_json(game, &read("stats"), &read("items"), &read("static")).expect("valid fixtures")
}

pub fn data(game: Game) -> &'static GameData {
    static POE1: OnceLock<GameData> = OnceLock::new();
    static POE2: OnceLock<GameData> = OnceLock::new();
    match game {
        Game::Poe1 => POE1.get_or_init(|| load(Game::Poe1)),
        Game::Poe2 => POE2.get_or_init(|| load(Game::Poe2)),
    }
}

pub fn fixture(game: Game, name: &str) -> String {
    let path = root().join(format!("testdata/items/{}/{name}.txt", game.short()));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn item(game: Game, name: &str) -> ParsedItem {
    parse_item(&fixture(game, name), game, data(game)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

pub fn all_fixtures(game: Game) -> Vec<(String, String)> {
    let dir = root().join(format!("testdata/items/{}", game.short()));
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .expect("fixture dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .map(|e| (e.file_name().to_string_lossy().trim_end_matches(".txt").to_string(), std::fs::read_to_string(e.path()).expect("readable")))
        .collect();
    out.sort();
    out
}
