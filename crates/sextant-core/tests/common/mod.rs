#![allow(dead_code)]
use std::path::PathBuf;
use std::sync::OnceLock;

use sextant_core::locale::{Language, LocaleTable, LocaleTableBuilder, detect, translate};
use sextant_core::{Game, GameData, ParsedItem, PriceQuery, Profile, QueryDefaults, parse_item};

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

pub fn suggest(game: Game, name: &str, profile: Profile) -> PriceQuery {
    PriceQuery::suggest(&item(game, name), profile, &QueryDefaults::default())
}

pub fn all_fixtures(game: Game) -> Vec<(String, String)> {
    let dir = root().join(format!("testdata/items/{}", game.short()));
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .expect("fixture dir")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .map(|e| (e.file_name().to_string_lossy().trim_end_matches(".txt").to_string(), std::fs::read_to_string(e.path()).expect("readable")))
        .map(|(name, text)| {
            // Items copied in another language are read as the app reads them: put into English first.
            let text = match detect(&text) {
                Some(_) => translate(&text, locale_table(game)).unwrap_or_else(|e| panic!("{name}: {e}")).text,
                None => text,
            };
            (name, text)
        })
        .collect();
    out.sort();
    out
}

/// The game's names and modifier texts in the language of the localised fixtures, cut down to what
/// they need: Korean for PoE1, German for PoE2.
pub fn locale_table(game: Game) -> &'static LocaleTable {
    static POE1: OnceLock<LocaleTable> = OnceLock::new();
    static POE2: OnceLock<LocaleTable> = OnceLock::new();
    let read = |name: &str| std::fs::read_to_string(root().join(format!("testdata/locale/{name}"))).expect("locale fixture");
    let build = || {
        let p = game.short();
        let mut b = LocaleTableBuilder::new(game, if game == Game::Poe1 { Language::Korean } else { Language::German });
        b.add_classes(&read(&format!("{p}_item_classes.json")), &read(&format!("{p}_base_items_en.json"))).unwrap();
        if game == Game::Poe1 {
            b.add_repoe_bases(&read("poe1_base_items_en.json"), &read("poe1_base_items_ko.json")).unwrap();
            b.add_repoe_uniques(&read("poe1_uniques_en.json"), &read("poe1_uniques_ko.json")).unwrap();
            b.add_repoe_stats(&read("poe1_stat_translations_en.json"), &read("poe1_stat_translations_ko.json")).unwrap();
        } else {
            b.add_ee2_items(&read("poe2_items_de.ndjson")).unwrap();
            b.add_ee2_stats(&read("poe2_stats_en.ndjson"), &read("poe2_stats_de.ndjson")).unwrap();
        }
        b.finish().unwrap()
    };
    match game {
        Game::Poe1 => POE1.get_or_init(build),
        Game::Poe2 => POE2.get_or_init(build),
    }
}
