//! Hunt bench: full-size trees. `hunt_tree <poe1 tree.json> <poe2 tree.json> <testdata/builds>`
use sextant_core::Game;
use sextant_core::build::{decode_pob_code, parse_pob_xml};
use sextant_core::tree::{HUNT_OLD, Allocation, NodeKind, PassiveTree, TreeLayout};
use std::collections::HashSet;
use std::time::Instant;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 % n as u64) as usize }
}
fn time<R>(name: &str, budget_ms: f64, mut f: impl FnMut() -> R) -> f64 {
    let mut v = Vec::new();
    let all = Instant::now();
    while v.len() < 3 || (all.elapsed().as_secs_f64() * 1e3 < budget_ms && v.len() < 500) {
        let t = Instant::now();
        std::hint::black_box(f());
        v.push(t.elapsed().as_secs_f64() * 1e3);
    }
    v.sort_by(f64::total_cmp);
    println!("{name:<46} median {:>10.3} ms  p10 {:>10.3}  p90 {:>10.3}  n={}", v[v.len() / 2], v[v.len() / 10], v[v.len() * 9 / 10], v.len());
    v[v.len() / 2]
}
/// Grows a connected set out from the class start (paths, as players take them).
fn grow(tree: &PassiveTree, start: u32, from: &[u32], size: usize, rng: &mut Rng) -> Vec<u32> {
    let mut set: HashSet<u32> = from.iter().copied().collect();
    let mut order = from.to_vec();
    let ok = |id: u32| tree.node(id).is_some_and(|n| !n.is_ascendancy() && !n.proxy && !n.free && !matches!(n.kind, NodeKind::ClassStart | NodeKind::AscendancyStart | NodeKind::Mastery));
    let near = |id: u32| -> Vec<u32> { let n = tree.node(id).unwrap(); n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied()).collect() };
    let mut tip = start;
    let mut stuck = 0;
    while order.len() < size && stuck < 100_000 {
        let next: Vec<u32> = near(tip).into_iter().filter(|id| ok(*id) && !set.contains(id)).collect();
        if next.is_empty() || rng.below(9) == 0 {
            tip = if order.is_empty() { start } else { order[rng.below(order.len())] };
            stuck += 1;
            if next.is_empty() { continue }
            if tip != start { continue }
        }
        let id = next[rng.below(next.len())];
        if set.insert(id) { order.push(id); }
        tip = id;
    }
    order
}
fn alloc(class: &str, ids: &[u32]) -> Allocation {
    let mut a = Allocation::new(ids.iter().map(u32::to_string));
    a.class = Some(class.into());
    a
}
fn b_ms(quick: bool) -> f64 { if quick { 50.0 } else { 300.0 } }
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let quick = a.get(3).is_some();
    let b = if quick { 50.0 } else { 400.0 };
    for (game, path) in [(Game::Poe1, &a[0]), (Game::Poe2, &a[1])] {
        let json = std::fs::read_to_string(path).unwrap();
        let tree = PassiveTree::from_json(game, &json).unwrap();
        let compact = tree.to_compact_json();
        println!("== {game:?}: {} nodes, source {} KB, compact {} KB", tree.nodes().len(), json.len() / 1024, compact.len() / 1024);
        time("from_json", b, || PassiveTree::from_json(game, &json).unwrap());
        time("from_compact_json", b, || PassiveTree::from_compact_json(&compact).unwrap());
        let start = tree.nodes().iter().find(|n| n.kind == NodeKind::ClassStart).unwrap();
        let class = start.class_starts.first().cloned().unwrap_or_default();
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let full = grow(&tree, start.id, &[], 120, &mut rng);
        let f = alloc(&class, &full);
        println!("full stage: {} passives, class {class}", full.len());
        time("TreeLayout::new", b, || TreeLayout::new(&tree, &f));
        time("main_points (one stage)", b, || tree.main_points(&f));
        time("levelling_order from nothing", b, || tree.levelling_order(None, &f));
        let less = alloc(&class, &full[..80]);
        time("levelling_order 80 -> 120, no refunds", b, || tree.levelling_order(Some(&less), &f));
        let (mut pairs, mut differ, mut refunds) = (0, 0, 0);
        for i in 0..if quick { 20 } else { 200 } {
            let one = grow(&tree, start.id, &[], 20 + rng.below(100), &mut rng);
            let keep = rng.below(one.len());
            let two = grow(&tree, start.id, &one[..keep], 20 + rng.below(100), &mut rng);
            // Every fourth pair loses passives at random, so sets with several pieces are tried too.
            let thin = |v: &[u32], rng: &mut Rng| -> Vec<u32> { v.iter().copied().filter(|_| i % 4 != 0 || rng.below(5) != 0).collect() };
            let (x, y) = (alloc(&class, &thin(&one, &mut rng)), alloc(&class, &thin(&two, &mut rng)));
            let new = tree.levelling_order(Some(&x), &y);
            HUNT_OLD.store(true, std::sync::atomic::Ordering::Relaxed);
            let old = tree.levelling_order(Some(&x), &y);
            HUNT_OLD.store(false, std::sync::atomic::Ordering::Relaxed);
            pairs += 1;
            refunds += old.iter().filter(|s| s.refund).count();
            differ += usize::from(format!("{old:?}") != format!("{new:?}"));
        }
        println!("old and new order: {differ} of {pairs} random respecs differ ({refunds} refunds)");
        for keep in [110usize, 90, 60, 20, 0] {
            let other = alloc(&class, &grow(&tree, start.id, &full[..keep], 120, &mut rng));
            let refunds = tree.levelling_order(Some(&f), &other).iter().filter(|s| s.refund).count();
            for old in [true, false] {
                HUNT_OLD.store(old, std::sync::atomic::Ordering::Relaxed);
                time(&format!("{} respec, {refunds} refunds", if old { "levelling_order OLD" } else { "levelling_order NEW" }), b, || tree.levelling_order(Some(&f), &other));
            }
            if keep == 60 { time("diff", b, || tree.diff(&f, &other)); }
        }
    }
    // Real stages of a real build, and fixtures for the app-level benches.
    if let Some(out) = std::env::var_os("HUNT_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&out).unwrap();
        for (game, path, label, ver, pob) in [(Game::Poe1, &a[0], "poe1_3.28.0", "3_28", "PathOfBuilding"), (Game::Poe2, &a[1], "poe2_1.0.0", "1_0", "PathOfBuilding2")] {
            let tree = PassiveTree::from_json(game, &std::fs::read_to_string(path).unwrap()).unwrap();
            std::fs::write(out.join(format!("tree_{label}.json")), tree.to_compact_json()).unwrap();
            let start = tree.nodes().iter().find(|n| n.kind == NodeKind::ClassStart).unwrap();
            let mut rng = Rng(77);
            // Twelve stages: ten that grow one path from 10 to 100 passives, then two respecs.
            let long = grow(&tree, start.id, &[], 100, &mut rng);
            let mut stages: Vec<(String, Vec<u32>)> = (1..=10).map(|i| (format!("Level {}", i * 9), long[..long.len() * i / 10].to_vec())).collect();
            stages.push(("Early maps".into(), grow(&tree, start.id, &long[..50], 115, &mut rng)));
            stages.push(("Endgame".into(), grow(&tree, start.id, &long[..15], 123, &mut rng)));
            let specs: String = stages.iter().enumerate().map(|(i, (t, n))| format!(r#"<Spec title="{t}" treeVersion="{ver}" classId="0" ascendClassId="1" nodes="{}"><URL>x{i}</URL></Spec>"#, n.iter().map(u32::to_string).collect::<Vec<_>>().join(","))).collect();
            let xml = std::fs::read_to_string(format!("{}/{}", a[2], if game == Game::Poe1 { "pob_real_perforate_berserker_clusters_3_13.xml" } else { "pob_poe2.xml" })).unwrap();
            let (from, to) = (xml.find("<Tree").unwrap(), xml.find("</Tree>").unwrap() + 7);
            let xml = format!(r#"{}<Tree activeSpec="12">{specs}</Tree>{}"#, &xml[..from], &xml[to..]);
            assert!(xml.contains(pob));
            let b = parse_pob_xml(&xml).unwrap();
            println!("fixture {label}: {} stages, {} KB", b.trees.len(), xml.len() / 1024);
            std::fs::write(out.join(format!("build_{}.xml", game.short())), xml).unwrap();
            for i in [9usize, 10, 11] {
                let (p, t) = (b.allocation_in(i - 1, &tree), b.allocation_in(i, &tree));
                let steps = tree.levelling_order(Some(&p), &t);
                time(&format!("  stage {i} -> {}: {} steps {} refunds", i + 1, steps.len(), steps.iter().filter(|s| s.refund).count()), b_ms(quick), || tree.levelling_order(Some(&p), &t));
                HUNT_OLD.store(true, std::sync::atomic::Ordering::Relaxed);
                time("     the same, OLD", b_ms(quick), || tree.levelling_order(Some(&p), &t));
                HUNT_OLD.store(false, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    println!("== builds");
    let mut files: Vec<_> = std::fs::read_dir(&a[2]).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xml")).collect();
    files.sort();
    for p in files {
        let xml = std::fs::read_to_string(&p).unwrap();
        let n = p.file_name().unwrap().to_str().unwrap().to_owned();
        let build = parse_pob_xml(&xml).unwrap();
        time(&format!("parse {:.34}", n), b / 4.0, || parse_pob_xml(&xml).unwrap());
        time(&format!("  fingerprint ({} trees)", build.trees.len()), b / 4.0, || build.fingerprint());
    }
    let code = std::fs::read_to_string(format!("{}/pob_poe2.code.txt", a[2])).unwrap();
    time("decode_pob_code (2 KB)", b / 4.0, || decode_pob_code(code.trim()).unwrap());
}
