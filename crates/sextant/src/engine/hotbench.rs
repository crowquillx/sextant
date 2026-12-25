//! Benchmark (HOTBENCH=<cache copy>): what `open_check` does on the engine thread before the
//! panel is shown, per test item, with the real functions. Run with --nocapture --ignored.
use std::hint::black_box as bb;
use std::time::Instant;

use sextant_core::craft::{Choice, Orb};
use sextant_core::modref::ModTable;
use sextant_core::*;
use sextant_net::PriceIndex;

use super::build::Shown;
use super::price::{Check, ninja_estimate, query_defaults, start_profile, suggest_query, unique_candidates};
use super::translate::{self, ViewCtx};
use super::{compare, craft, craft_poe1, reference, tools, value};
use crate::config::{MapCheck as MapCfg, PriceCheck};

fn us(t: Instant) -> f64 {
    t.elapsed().as_nanos() as f64 / 1000.0
}
fn med<T>(n: usize, mut f: impl FnMut() -> T) -> f64 {
    let mut v: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); bb(f()); us(t) }).collect();
    v.sort_by(f64::total_cmp);
    v[n / 2]
}

#[test]
#[ignore = "a benchmark"]
fn open_check_stages() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cache = std::path::PathBuf::from(std::env::var("HOTBENCH").unwrap());
    let read = |p: std::path::PathBuf| std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"));
    for (game, g, league, build) in [(Game::Poe1, "poe1", "Covens", "pob_real_toxic_rain_clusters_3_13.xml"), (Game::Poe2, "poe2", "Conquerors_of_Wraeclast", "pob_poe2.xml")] {
        let doc = |k: &str| read(cache.join(format!("{g}_{k}.json")));
        let data = GameData::from_json(game, &doc("stats"), &doc("items"), &doc("static")).unwrap();
        let schema = FilterSchema::from_json(game, &doc("filters")).unwrap();
        let fix = |w: &str| read(root.join(format!("testdata/reference/{g}_{w}.json")));
        let table = if game == Game::Poe1 {
            ModTable::from_repoe_with(game, &fix("base_items"), Some([&fix("crafting_bench_options"), &fix("essences"), &fix("fossils")]), &fix("mods"), &[&fix("stat_translations")]).unwrap()
        } else {
            ModTable::from_compact_json(&doc("modref")).unwrap()
        };
        let body = read(cache.join(format!("ninja_{g}_{league}.json")));
        let t = Instant::now();
        let prices = PriceIndex::from_json(&body).unwrap();
        println!("== {g}: price index {} entries, from_json {:.0} us", prices.entries.len(), us(t));
        let xml = read(root.join("testdata/builds").join(build));
        let build = sextant_core::parse_build(&xml).unwrap();
        println!("{g} pob_document {:.0} us ({} KB build)", med(20, || super::mcp_review::pob_document(&build, &Shown::default())), xml.len() / 1024);
        let (pc, mc) = (PriceCheck::default(), MapCfg::default());
        println!("{g} build_rules {:.0} us, query_defaults {:.0} us, filter_catalog {:.0} us", med(30, || tools::build_rules(&mc, None, game)), med(30, || query_defaults(&pc, game, Some(&schema), Some(&data))), med(30, || translate::filter_catalog(&schema)));
        let names = ["parse", "map rules x3", "item_view", "suggest+defaults", "query_view", "ninja", "craft_view", "craft_view picked", "modref_view", "value_view", "compare+pob", "clones"];
        let mut all: Vec<Vec<(f64, String)>> = vec![Vec::new(); names.len() + 1];
        let mut files: Vec<_> = std::fs::read_dir(root.join("testdata/items").join(g)).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        for f in files {
            let (name, text) = (f.file_stem().unwrap().to_string_lossy().into_owned(), read(f.clone()));
            let Ok(item) = parse_item(&text, game, &data) else { continue };
            let mut row = vec![0.0; names.len()];
            row[0] = med(15, || parse_item(&text, game, &data));
            let rules = tools::build_rules(&mc, None, game).rules;
            let times = if tools::is_checked(&item) { 2 } else { 1 };
            row[1] = med(15, || tools::build_rules(&mc, None, game)) * f64::from(times);
            row[2] = med(15, || translate::item_view(&item, &rules));
            let suggest = || suggest_query(&pc, &item, start_profile(&pc, &item), &query_defaults(&pc, game, Some(&schema), Some(&data)));
            row[3] = med(15, suggest);
            let query = suggest();
            let ctx = ViewCtx { schema: Some(&schema), data: Some(&data), pinned: &[] };
            row[4] = med(15, || translate::query_view(Some(&item), &query, &ctx));
            let view = translate::query_view(Some(&item), &query, &ctx);
            row[5] = med(15, || (unique_candidates(&item, &prices), ninja_estimate(&item, &prices)));
            if reference::has_affixes(&item) {
                if game == Game::Poe1 {
                    row[6] = med(15, || craft_poe1::craft_view(&table, &item, &mut craft_poe1::Picked::default(), Some(&data), Some(&prices)));
                } else {
                    row[6] = med(15, || craft::craft_view(&table, &item, &mut None, Some(&data), Some(&prices)));
                    // The currency picked for the last item stays picked for the next.
                    row[7] = med(15, || craft::craft_view(&table, &item, &mut Some(Choice::new(Orb::Exalted)), Some(&data), Some(&prices)));
                }
                row[8] = med(15, || reference::modref_view(&table, &item));
            }
            let check = Check { generation: 1, game, league: league.into(), item: item.clone(), query, view: view.clone(), results: None, pinned: Vec::new(), searched: None, test: Default::default(), test_pending: false, similar: None, serial: 0 };
            row[9] = med(15, || value::value_view(&check));
            row[10] = med(15, || {
                let found = compare::compare_with_set_for_bench(&item, &build.item_sets[0], &data, &table);
                (compare::compare_view("b".into(), &found, true), super::mcp_review::pob_document(&build, &Shown::default()))
            });
            row[11] = med(15, || (item.clone(), item.clone(), view.clone()));
            all[names.len()].push((row.iter().sum::<f64>() - row[7], name.clone()));
            for (i, v) in row.iter().enumerate() {
                all[i].push((*v, name.clone()));
            }
        }
        println!("{:18} {:>8} {:>8} {:>8}  worst (us)", "stage", "median", "p90", "max");
        for (i, v) in all.iter_mut().enumerate() {
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let top: Vec<String> = v.iter().rev().take(3).map(|(t, n)| format!("{n} {t:.0}")).collect();
            println!("{:18} {:8.0} {:8.0} {:8.0}  {}", names.get(i).unwrap_or(&"TOTAL"), v[v.len() / 2].0, v[v.len() * 9 / 10].0, v[v.len() - 1].0, top.join(", "));
        }
        // What typing in the "add a stat" box makes the engine do, and the sheet search.
        let hits = |q: &str| med(30, || data.search_stats(q, 40).into_iter().map(|e| e.text.replace('\n', " · ")).collect::<Vec<_>>());
        println!("{g} keystroke: stat search life {:.0} us, max {:.0} us; sheet search fire {:.0} us", hits("life"), hits("max"), med(20, || tools::sheet_hits(game, "fire", |_| true)));
    }
}
