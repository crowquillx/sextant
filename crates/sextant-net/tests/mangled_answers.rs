//! What the trade site, poe.ninja and pathofexile.com answer is read as untrusted: a field
//! that comes back null, of another type, empty or with a number past anything real must
//! give an error or a partial result, never stop the overlay. Each recorded answer in the
//! test data is parsed with many of its values swapped, one at a time.

use serde_json::Value;
use sextant_net::{PriceIndex, parse_build_index, parse_character_items, parse_characters, parse_estimate, parse_exchange, parse_fetch, parse_history, parse_stash_page, value_items};
use sextant_net::Game;

fn read(dir: &str, name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(dir).join(name)).unwrap()
}

fn fixtures(dir: &str, prefix: &str) -> Vec<(String, String)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(dir);
    let mut out: Vec<(String, String)> = std::fs::read_dir(path)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(prefix) && n.ends_with(".json"))
        .map(|n| (n.clone(), read(dir, &n)))
        .collect();
    out.sort();
    assert!(!out.is_empty(), "no {dir}/{prefix}*.json");
    out
}

/// JSON pointers to every value in the document, the root left out.
fn pointers(v: &Value, at: String, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                let p = format!("{at}/{}", k.replace('~', "~0").replace('/', "~1"));
                out.push(p.clone());
                pointers(child, p, out);
            }
        }
        Value::Array(list) => {
            for (i, child) in list.iter().enumerate() {
                let p = format!("{at}/{i}");
                out.push(p.clone());
                pointers(child, p, out);
            }
        }
        _ => {}
    }
}

/// The document with the value at each of up to `max` places (spread over the whole
/// document) replaced by each of a set of wrong values.
fn mangled(json: &str, max: usize) -> Vec<(String, String)> {
    let doc: Value = serde_json::from_str(json).unwrap();
    let mut places = Vec::new();
    pointers(&doc, String::new(), &mut places);
    let step = places.len().div_ceil(max).max(1);
    let wrong = [
        Value::Null,
        serde_json::json!(-1),
        serde_json::json!(1e300),
        serde_json::json!(u64::MAX),
        serde_json::json!(-9.2e18),
        serde_json::json!(""),
        serde_json::json!("x".repeat(5000)),
        serde_json::json!([]),
        serde_json::json!({}),
        serde_json::json!(true),
    ];
    let mut out = Vec::new();
    for place in places.iter().step_by(step) {
        for w in &wrong {
            let mut d = doc.clone();
            if let Some(slot) = d.pointer_mut(place) {
                *slot = w.clone();
            }
            out.push((format!("{place} = {}", w.to_string().chars().take(20).collect::<String>()), d.to_string()));
        }
    }
    out
}

fn never_panics(name: &str, max: usize, json: &str, parse: impl Fn(&str)) {
    let mut tried = 0;
    for (what, text) in mangled(json, max) {
        tried += 1;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parse(&text)));
        assert!(r.is_ok(), "{name}: {what}");
    }
    assert!(tried >= 10, "{name}: {tried}");
}

fn prices() -> PriceIndex {
    let mut idx = PriceIndex::new(Game::Poe1, "Standard");
    idx.add_exchange_overview("Currency", &read("net", "ninja_poe1_exchange_currency.json")).unwrap();
    idx.add_item_overview("UniqueArmour", &read("net", "ninja_poe1_item_uniquearmour.json")).unwrap();
    idx.add_item_overview("SkillGem", &read("net", "ninja_poe1_item_skillgem.json")).unwrap();
    idx
}

#[test]
fn trade_answers() {
    for (name, json) in fixtures("net", "poe1_fetch").into_iter().chain(fixtures("net", "poe2_fetch")) {
        never_panics(&name, 150, &json, |t| drop(parse_fetch(t)));
    }
    for (name, json) in fixtures("net", "poe1_exchange").into_iter().chain(fixtures("net", "poe2_exchange")) {
        never_panics(&name, 150, &json, |t| drop(parse_exchange(t)));
    }
}

#[test]
fn ninja_answers() {
    for (name, json) in fixtures("net", "ninja_poe1_exchange").into_iter().chain(fixtures("net", "ninja_poe2_exchange")) {
        let game = if name.contains("poe2") { Game::Poe2 } else { Game::Poe1 };
        never_panics(&name, 120, &json, |t| {
            let mut idx = PriceIndex::new(game, "Standard");
            if idx.add_exchange_overview("Currency", t).is_ok() {
                let _ = (idx.lookup_all("Divine Orb"), idx.lookup_all("Chaos Orb"));
            }
        });
    }
    for (name, json) in fixtures("net", "ninja_poe1_item").into_iter().chain(fixtures("net", "ninja_poe2_item")) {
        let game = if name.contains("poe2") { Game::Poe2 } else { Game::Poe1 };
        never_panics(&name, 120, &json, |t| {
            let mut idx = PriceIndex::new(game, "Standard");
            let _ = idx.add_item_overview("UniqueArmour", t);
        });
    }
}

#[test]
fn account_answers() {
    let index = prices();
    for (name, json) in fixtures("net", "stash_poe1") {
        never_panics(&name, 150, &json, |t| {
            if let Ok(page) = parse_stash_page(t, 0) {
                let v = value_items(&page.items, &index);
                let _ = (v.total_chaos, v.unvalued_by_reason());
            }
        });
    }
    never_panics("stash_characters.json", 150, &read("net", "stash_characters.json"), |t| drop(parse_characters(t)));
    never_panics("stash_character_items.json", 150, &read("net", "stash_character_items.json"), |t| {
        if let Ok(inv) = parse_character_items(t, "Hero") {
            let _ = value_items(&inv.items, &index);
        }
    });
    for (name, json) in fixtures("merchant", "history_") {
        never_panics(&name, 150, &json, |t| drop(parse_history(t)));
    }
    for (name, json) in fixtures("net", "poeprices_") {
        never_panics(&name, 60, &json, |t| drop(parse_estimate(t)));
    }
    for (name, json) in fixtures("builds", "ninja_") {
        let game = if name.contains("poe2") { Game::Poe2 } else { Game::Poe1 };
        never_panics(&name, 120, &json, |t| drop(parse_build_index(game, t)));
    }
}
