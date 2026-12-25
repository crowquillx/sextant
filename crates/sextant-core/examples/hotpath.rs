//! Benchmark: every stage of a price check that lives in sextant-core, per test item.
//! hotpath <cache dir copy> [warm|cold|search|craft|load|regex]
use std::hint::black_box as bb;
use std::path::Path;
use std::time::Instant;
use sextant_core::craft::{self, poe1};
use sextant_core::item::Affix;
use sextant_core::locale::{self, Language, LocaleTable, LocaleTableBuilder};
use sextant_core::modref::{defence_tag, influence_tags, rune_tags};
use sextant_core::*;

fn us(t: Instant) -> f64 { t.elapsed().as_nanos() as f64 / 1000.0 }
fn med(n: usize, mut f: impl FnMut()) -> (f64, f64, f64) {
    let mut v: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); f(); us(t) }).collect();
    v.sort_by(f64::total_cmp);
    (v[n / 2], v[n / 10], v[n * 9 / 10])
}
fn read(p: impl AsRef<Path>) -> String { std::fs::read_to_string(p.as_ref()).unwrap_or_else(|e| panic!("{:?}: {e}", p.as_ref())) }
fn cached(p: String) -> String {
    // The cache files wrap the body; take whichever is there.
    let raw = read(p);
    match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v) if v.get("body").is_some() => v["body"].as_str().map(str::to_owned).unwrap_or_else(|| v["body"].to_string()),
        _ => raw.split_once('\n').filter(|(h, _)| h.len() < 400 && !h.contains("result")).map(|(_, b)| b.to_owned()).unwrap_or(raw),
    }
}
fn data(root: &str, cache: &str, g: Game) -> GameData {
    let (c, t) = if g == Game::Poe1 { ("poe1", "trade") } else { ("poe2", "trade2") };
    let get = |k: &str| { let b = cached(format!("{cache}/{c}_{k}.json")); if b.contains("\"result\"") { b } else { read(format!("{root}/api/{t}_data_{k}.json")) } };
    GameData::from_json(g, &get("stats"), &get("items"), &get("static")).unwrap()
}
fn table(root: &str, cache: &str, g: Game) -> ModTable {
    let f = |w: &str| read(format!("{root}/reference/{w}.json"));
    if g == Game::Poe1 {
        ModTable::from_repoe_with(g, &f("poe1_base_items"), Some([&f("poe1_crafting_bench_options"), &f("poe1_essences"), &f("poe1_fossils")]), &f("poe1_mods"), &[&f("poe1_stat_translations")]).unwrap()
    } else {
        ModTable::from_compact_json(&cached(format!("{cache}/poe2_modref.json"))).unwrap_or_else(|e| { println!("fixture poe2 table: {e}"); ModTable::from_repoe(g, &f("poe2_base_items"), &f("poe2_mods"), &[&f("poe2_stat_translations")]).unwrap() })
    }
}
fn items(root: &str, g: Game) -> Vec<(String, String)> {
    let dir = format!("{root}/items/{}", if g == Game::Poe1 { "poe1" } else { "poe2" });
    let mut v: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), read(p))).collect();
    v.sort();
    v
}
/// The fixture's table blown up to a real one's size with made-up texts of every trade stat and base.
fn big_locale(root: &str, g: Game, d: &GameData) -> LocaleTable {
    let f = |w: &str| read(format!("{root}/locale/{w}"));
    let t = if g == Game::Poe1 {
        let mut b = LocaleTableBuilder::new(g, Language::Korean);
        b.add_classes(&f("poe1_item_classes.json"), &f("poe1_base_items_en.json")).unwrap();
        b.add_repoe_bases(&f("poe1_base_items_en.json"), &f("poe1_base_items_ko.json")).unwrap();
        b.add_repoe_uniques(&f("poe1_uniques_en.json"), &f("poe1_uniques_ko.json")).unwrap();
        b.add_repoe_stats(&f("poe1_stat_translations_en.json"), &f("poe1_stat_translations_ko.json")).unwrap();
        b.finish().unwrap()
    } else {
        let mut b = LocaleTableBuilder::new(g, Language::German);
        b.add_classes(&f("poe2_item_classes.json"), &f("poe2_base_items_en.json")).unwrap();
        b.add_ee2_items(&f("poe2_items_de.ndjson")).unwrap();
        b.add_ee2_stats(&f("poe2_stats_en.ndjson"), &f("poe2_stats_de.ndjson")).unwrap();
        b.finish().unwrap()
    };
    let mut v: serde_json::Value = serde_json::from_str(&t.to_json()).unwrap();
    for s in &d.stats {
        let (mut l, mut n) = (String::from("Zq "), 0);
        for c in s.text.chars() { if c == '#' { l.push_str(&format!("{{{n}}}")); n += 1 } else { l.push(c) } }
        let e = l[3..].to_owned();
        v["stats"].as_array_mut().unwrap().push(serde_json::json!({"local": l, "english": e}));
    }
    for i in d.items.iter().filter(|i| i.name.is_none()) { v["bases"].as_array_mut().unwrap().push(serde_json::json!([format!("Zq{}", i.base_type), i.base_type])); }
    let s = v.to_string();
    let (m, a, b) = med(5, || { bb(LocaleTable::from_json(&s).unwrap()); });
    println!("{g:?} locale table from_json: {m:.0} us [{a:.0}..{b:.0}] ({} KB, {} stats)", s.len() / 1024, v["stats"].as_array().unwrap().len());
    LocaleTable::from_json(&s).unwrap()
}
fn base_mods(t: &ModTable, it: &ParsedItem) -> Option<BaseMods> {
    let class = t.base(&it.base_type).map(|b| b.item_class.clone()).unwrap_or_default();
    let mut tags = influence_tags(&class, &it.influences);
    tags.extend(rune_tags(it));
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    t.for_base_tagged(&it.base_type, defence_tag(&it.defences).as_deref(), it.item_level, &tags)
}
fn main() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata");
    let a: Vec<String> = std::env::args().collect();
    let (cache, mode) = (a[1].as_str(), a.get(2).map_or("warm", String::as_str));
    for g in [Game::Poe1, Game::Poe2] {
        let t = Instant::now();
        let d = data(root, cache, g);
        println!("== {g:?}: GameData {:.0} us, {} stats, {} items", us(t), d.stats.len(), d.items.len());
        let t = Instant::now();
        let mt = table(root, cache, g);
        println!("   ModTable {:.0} us, {} mods {} bases", us(t), mt.mods().len(), mt.bases().len());
        let list = items(root, g);
        match mode {
            "cold" => {
                let map = list.iter().find(|(n, _)| n.starts_with("map_") ).unwrap();
                let rare = list.iter().find(|(n, _)| n.starts_with("glove_") || n.starts_with("armour_") || n.starts_with("bodyarmour_")).unwrap();
                for (n, x) in [rare, rare, map, map] {
                    let t = Instant::now(); let it = parse_item(x, g, &d).unwrap(); let p = us(t);
                    let t = Instant::now(); let r = default_danger_rules(g); let c = check_map(&it, &r); let m = us(t); bb(c);
                    let t = Instant::now(); let q = PriceQuery::suggest(&it, Profile::QuickPrice, &QueryDefaults::default()); let s = us(t); bb(q);
                    let t = Instant::now(); let b = base_mods(&mt, &it); let f = us(t); bb(b);
                    println!("{n:40} parse {p:9.1} rules+check {m:9.1} suggest {s:8.1} for_base {f:8.1} us");
                }
            }
            "parse" => {
                use std::sync::atomic::Ordering::Relaxed;
                let file = if g == Game::Poe1 { "pob_real_toxic_rain_clusters_3_13.xml" } else { "pob_poe2.xml" };
                let build = parse_build(&read(format!("{root}/builds/{file}"))).unwrap();
                let mut cmp: Vec<(f64, f64, &String)> = Vec::new();
                for (n, x) in &list {
                    let Ok(it) = parse_item(x, g, &d) else { continue };
                    let mut t = [0.0; 2];
                    let mut out = [String::new(), String::new()];
                    for (i, on) in [false, true].into_iter().enumerate() {
                        stats::PREFILTER.store(on, Relaxed);
                        out[i] = format!("{:?}", compare_with_set(&it, &build.item_sets[0], &d, Some(&mt)));
                        t[i] = med(15, || { bb(compare_with_set(&it, &build.item_sets[0], &d, Some(&mt))); }).0;
                    }
                    if out[0] != out[1] { println!("  COMPARE DIFFERS {n}"); }
                    cmp.push((t[0], t[1], n));
                }
                cmp.sort_by(|a, b| b.0.total_cmp(&a.0));
                for (a, b, n) in cmp.iter().take(4) { println!("  compare {n:40} {a:8.0} -> {b:8.0} us"); }
                let (mut rows, mut diff) = (Vec::new(), 0);
                for (n, x) in &list {
                    let mut t = [0.0; 2];
                    let mut out = [String::new(), String::new()];
                    for (i, on) in [false, true].into_iter().enumerate() {
                        stats::PREFILTER.store(on, Relaxed);
                        out[i] = format!("{:?}", parse_item(x, g, &d));
                        t[i] = med(30, || { let _ = bb(parse_item(x, g, &d)); }).0;
                    }
                    if out[0] != out[1] { diff += 1; println!("  DIFFERS {n}"); }
                    rows.push((t[0], t[1], n));
                }
                // Every text of the site and variations of it, with numbers in, under every kind.
                let (mut lines, mut ldiff) = (0, 0);
                for (i, s) in d.stats.iter().enumerate().step_by(3) {
                    let v = s.text.replace('#', ["7", "+12", "1.5", "100"][i % 4]);
                    let texts = [v.clone(), v.replace("increased", "reduced").replace("more", "less"), v.replace("an additional", "2 additional").replace("Monsters have 100% chance to ", "Monsters "), v.replace('\n', " ")];
                    for x in &texts {
                        for k in [ModKind::Explicit, ModKind::Implicit, ModKind::Rune, ModKind::Crafted] {
                            let c = MatchContext::new(k);
                            stats::PREFILTER.store(false, Relaxed);
                            let a = match_stat(&d, x, &c);
                            stats::PREFILTER.store(true, Relaxed);
                            lines += 1;
                            if a != match_stat(&d, x, &c) { ldiff += 1; if ldiff < 5 { println!("  LINE DIFFERS {x:?}"); } }
                        }
                    }
                }
                let q = |f: &dyn Fn(&(f64, f64, &String)) -> f64| { let mut v: Vec<f64> = rows.iter().map(f).collect(); v.sort_by(f64::total_cmp); (v[v.len() / 2], v[v.len() * 9 / 10], v[v.len() - 1]) };
                println!("parse now {:.1?} us, prefilter {:.1?} us (median, p90, max); {} items, {diff} differ; {lines} lines, {ldiff} differ", q(&|r| r.0), q(&|r| r.1), rows.len());
                rows.sort_by(|a, b| b.0.total_cmp(&a.0));
                for (a, b, n) in rows.iter().take(6) { println!("  {n:40} {a:8.0} -> {b:8.0} us  {:.1}x", a / b); }
            }
            "proto" => {
                // Stat search over texts lowered once.
                let t = Instant::now();
                let low: Vec<(String, String)> = d.stats.iter().map(|s| (s.text.to_lowercase(), s.id.to_lowercase())).collect();
                println!("lowering once {:.0} us, {} KB", us(t), low.iter().map(|(a, b)| a.len() + b.len()).sum::<usize>() / 1024);
                let find = |query: &str| -> Vec<usize> {
                    let words: Vec<&str> = query.split_whitespace().collect();
                    let mut hits: Vec<(u8, usize)> = low.iter().enumerate().filter(|(_, (t, id))| words.iter().all(|w| t.contains(w) || id.contains(w)))
                        .map(|(i, (t, _))| (if t == query { 0 } else if t.starts_with(query) { 1 } else if t.contains(query) { 2 } else { 3 }, i)).collect();
                    hits.sort();
                    hits.into_iter().take(40).map(|(_, i)| i).collect()
                };
                for q in ["m", "max", "maximum life", "explicit fire dam", "zzzz", "e"] {
                    let now: Vec<*const StatEntry> = d.search_stats(q, 40).into_iter().map(|s| s as *const _).collect();
                    let new: Vec<*const StatEntry> = find(q).into_iter().map(|i| &d.stats[i] as *const _).collect();
                    println!("search {q:20} now {:7.0} us, lowered once {:7.0} us, same {}", med(40, || { bb(d.search_stats(q, 40)); }).0, med(40, || { bb(find(q)); }).0, now == new);
                }
                // Map rules: one RegexSet to tell which rules hit a line, instead of one search per rule.
                let rules = default_danger_rules(g);
                let t = Instant::now();
                let set = regex::RegexSetBuilder::new(map_mod_rules(g).iter().map(|r| r.regex_pattern())).case_insensitive(true).size_limit(1 << 28).build().unwrap();
                println!("RegexSet build {:.0} us for {} rules", us(t), set.len());
                let (mut a, mut b, mut bad) = (Vec::new(), Vec::new(), 0);
                for (_, x) in list.iter().filter(|(n, _)| n.starts_with("map_") || n.starts_with("waystone_") || n.starts_with("tablet_")) {
                    let it = parse_item(x, g, &d).unwrap();
                    a.push(med(30, || { bb(check_map(&it, &rules)); }).0);
                    let lines: Vec<&str> = it.modifiers.iter().flat_map(|m| m.text.lines()).collect();
                    for l in &lines { let w = classify_map_line(g, l).map(|r| r.id.as_str()); let n = set.matches(l.trim()).iter().next().map(|i| map_mod_rules(g)[i].id.as_str()); if w != n { bad += 1; } }
                    b.push(med(30, || { for l in &lines { bb(set.matches(l).iter().next()); } }).0);
                }
                a.sort_by(f64::total_cmp); b.sort_by(f64::total_cmp);
                println!("map check now median {:.0} max {:.0} us; RegexSet pass median {:.0} max {:.0} us; {} maps, {bad} lines differ", a[a.len() / 2], a[a.len() - 1], b[b.len() / 2], b[b.len() - 1], a.len());
            }
            "load" => {
                let s = mt.to_compact_json();
                let (m, lo, hi) = med(7, || { bb(ModTable::from_compact_json(&s).unwrap()); });
                println!("from_compact_json {m:.0} [{lo:.0}..{hi:.0}] us, {} KB", s.len() / 1024);
                let (m, lo, hi) = med(5, || { bb(data(root, cache, g)); });
                println!("GameData incl. read {m:.0} [{lo:.0}..{hi:.0}] us");
                let (m, lo, hi) = med(5, || { bb((map_mods(&mt), map_background(&mt))); });
                println!("map_mods+background {m:.0} [{lo:.0}..{hi:.0}] us");
            }
            "search" => {
                for q in ["m", "ma", "max", "maximum", "maximum life", "to maximum life and resist", "zzzz", "explicit fire dam", "%", "e"] {
                    let hits = d.search_stats(q, 40).len();
                    let (m, lo, hi) = med(60, || { bb(d.search_stats(q, 40)); });
                    println!("search {q:30} {m:8.1} [{lo:.1}..{hi:.1}] us, {hits} hits");
                }
                for q in ["f", "fire", "cold res"] {
                    let (m, lo, hi) = med(60, || { bb(search_all_sheets(g, q, usize::MAX)); });
                    println!("sheets {q:30} {m:8.1} [{lo:.1}..{hi:.1}] us");
                }
            }
            "regex" => {
                let maps = map_mods(&mt); let maps: Vec<MapMod> = maps.into_iter().filter(|m| m.rollable).collect();
                let bg = map_background(&mt); let rules = default_danger_rules(g);
                let (m, lo, hi) = med(20, || { bb(mod_ratings(&maps, &rules)); });
                println!("mod_ratings {m:.0} [{lo:.0}..{hi:.0}] us ({} maps, {} rules)", maps.len(), rules.len());
                let bad = dangerous_mods_at_least(&maps, &rules, Severity::Warning);
                for (w, av) in [("1", vec![0]), ("dangerous", bad), ("half", (0..maps.len()).step_by(2).collect()), ("all", (0..maps.len()).collect::<Vec<_>>())] {
                    let r = build_regex_full(&maps, &av, &[], search_limit(g), &bg, &[]);
                    let (m, lo, hi) = med(9, || { bb(build_regex_full(&maps, &av, &[], search_limit(g), &bg, &[])); });
                    println!("build_regex avoid {w:10} n={:3} {m:9.0} [{lo:.0}..{hi:.0}] us len {}", av.len(), r.len);
                }
            }
            "craft" => {
                let mut rows: Vec<(f64, String)> = Vec::new();
                for (n, x) in &list {
                    let x = if locale::detect(x).is_some() { continue } else { x };
                    let it = parse_item(x, g, &d).unwrap();
                    let Some(mods) = base_mods(&mt, &it) else { continue };
                    if g == Game::Poe1 {
                        let Some(b) = poe1::Bench::new(&mt, mods, &it) else { continue };
                        for c in poe1::Craft::ALL {
                            for gr in 0..c.grades().len().max(1) {
                                let mut variants = vec![poe1::Choice { grade: gr, ..poe1::Choice::new(c) }];
                                let ex = b.extras(c);
                                if !ex.is_empty() { let mut v = variants[0].clone(); for e in ex.iter().take(4) { v.toggle(&e.name); } variants.push(v); }
                                for v in variants {
                                    let t = Instant::now(); bb(b.outcome(&v)); let first = us(t);
                                    let m = if first > 300.0 { med(5, || { bb(b.outcome(&v)); }).0 } else { first };
                                    rows.push((m, format!("{n} {c:?}/{gr} extras {} blocked {}", v.extras.len(), b.outcome(&v).blocked.is_some())));
                                }
                            }
                        }
                    } else {
                        let Some(b) = craft::Bench::new(&mt, mods, &it) else { continue };
                        for o in craft::Orb::ALL {
                            for gr in 0..b.grades(o).len().max(1) {
                                let v = craft::Choice { grade: gr, ..craft::Choice::new(o) };
                                let t = Instant::now(); bb(b.outcome(&v)); let first = us(t);
                                let m = if first > 300.0 { med(5, || { bb(b.outcome(&v)); }).0 } else { first };
                                rows.push((m, format!("{n} {o:?}/{gr} blocked {}", b.outcome(&v).blocked.is_some())));
                            }
                        }
                    }
                }
                rows.sort_by(|a, b| b.0.total_cmp(&a.0));
                println!("{} outcomes, median {:.1} us, p90 {:.1} us", rows.len(), rows[rows.len() / 2].0, rows[rows.len() / 10].0);
                for (m, n) in rows.iter().take(14) { println!("  {m:9.0} us {n}"); }
            }
            _ => {
                let lt = big_locale(root, g, &d);
                let rules = default_danger_rules(g);
                let names = ["detect", "translate", "parse", "map", "suggest", "json", "for_base", "mark", "bench+blocked"];
                let mut all: Vec<Vec<(f64, String)>> = vec![Vec::new(); names.len()];
                let mut totals: Vec<(f64, String)> = Vec::new();
                for (n, raw) in &list {
                    let k = 40;
                    let mut row = vec![0.0; names.len()];
                    row[0] = med(k, || { bb(locale::detect(raw)); }).0;
                    let mut x = raw.clone();
                    if locale::detect(raw).is_some() {
                        match locale::translate(raw, &lt) { Ok(tr) => x = tr.text, Err(e) => println!("  untranslated {n}: {e}") }
                        row[1] = med(k, || { let _ = bb(locale::translate(raw, &lt)); }).0;
                    }
                    let it = match parse_item(&x, g, &d) { Ok(i) => i, Err(e) => { println!("  unparsed {n}: {e}"); continue } };
                    row[2] = med(k, || { let _ = bb(parse_item(&x, g, &d)); }).0;
                    row[3] = med(k, || { bb(check_map(&it, &rules)); }).0;
                    let dq = QueryDefaults::default();
                    row[4] = med(k, || { bb(PriceQuery::suggest(&it, Profile::QuickPrice, &dq)); }).0;
                    let q = PriceQuery::suggest(&it, Profile::QuickPrice, &dq);
                    row[5] = med(k, || { bb(q.to_trade_json().to_string()); }).0;
                    if matches!(it.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) && it.gem.is_none() && it.stack_size.is_none() {
                        row[6] = med(k, || { bb(base_mods(&mt, &it)); }).0;
                        if let Some(b) = base_mods(&mt, &it) {
                            let mut c = b.clone();
                            row[7] = med(10, || { bb(c.mark_item(&it)); }).0;
                            bb(c.total_weight(Affix::Prefix));
                            row[8] = if g == Game::Poe1 { med(10, || { if let Some(x) = poe1::Bench::new(&mt, b.clone(), &it) { for c in poe1::Craft::ALL { bb(x.blocked(c)); } } }).0 }
                                else { med(10, || { if let Some(x) = craft::Bench::new(&mt, b.clone(), &it) { for c in craft::Orb::ALL { bb(x.blocked(c)); } } }).0 };
                        }
                    }
                    totals.push((row.iter().sum(), n.clone()));
                    for (i, v) in row.iter().enumerate() { all[i].push((*v, n.clone())); }
                }
                println!("{:14} {:>9} {:>9} {:>9}  worst items (us)", "stage", "median", "p90", "max");
                all.push(totals);
                for (i, v) in all.iter_mut().enumerate() {
                    v.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let top: Vec<String> = v.iter().rev().take(3).map(|(t, n)| format!("{n} {t:.0}")).collect();
                    println!("{:14} {:9.1} {:9.1} {:9.1}  {}", names.get(i).unwrap_or(&"TOTAL"), v[v.len() / 2].0, v[v.len() * 9 / 10].0, v[v.len() - 1].0, top.join(", "));
                }
            }
        }
    }
}
