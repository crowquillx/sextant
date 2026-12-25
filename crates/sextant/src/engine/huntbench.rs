//! Research bench (storage and memory). Not product code.
//! Run: HUNT=stash|stashio|sales|trades|logstate|mem|fsync <testbin> --ignored --nocapture --test-threads 1 huntbench
use super::*;
use sextant_net::StashItem;
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Count;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
fn add(n: usize) { let l = LIVE.fetch_add(n, Relaxed) + n; PEAK.fetch_max(l, Relaxed); CALLS.fetch_add(1, Relaxed); BYTES.fetch_add(n, Relaxed); }
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { add(l.size()); unsafe { System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { LIVE.fetch_sub(l.size(), Relaxed); unsafe { System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { LIVE.fetch_sub(l.size(), Relaxed); add(n); unsafe { System.realloc(p, l, n) } }
}
#[global_allocator]
static A: Count = Count;

fn cpu() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}
fn bench<R>(name: &str, n: usize, mut f: impl FnMut() -> R) -> f64 {
    let (mut w, mut c) = (Vec::new(), Vec::new());
    let (c0, b0) = (CALLS.load(Relaxed), BYTES.load(Relaxed));
    for _ in 0..n {
        let (t, k) = (Instant::now(), cpu());
        let r = f();
        w.push(t.elapsed().as_secs_f64() * 1e3);
        c.push(cpu() - k);
        drop(black_box(r));
    }
    w.sort_by(f64::total_cmp);
    c.sort_by(f64::total_cmp);
    println!("  {name:<44} n={n:<4} wall med {:>10.3} ms [{:.3}..{:.3}] cpu med {:>10.3} ms  allocs/run {} ({:.2} MB)", w[n / 2], w[0], w[n - 1], c[n / 2], (CALLS.load(Relaxed) - c0) / n, (BYTES.load(Relaxed) - b0) as f64 / n as f64 / 1e6);
    w[n / 2]
}
fn live() -> f64 { LIVE.load(Relaxed) as f64 / 1e6 }
fn rss() -> (f64, f64) {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let g = |k: &str| s.lines().find(|l| l.starts_with(k)).unwrap().split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() / 1e3;
    (g("VmRSS"), g("RssAnon"))
}
fn heap<R>(name: &str, f: impl FnOnce() -> R) -> R {
    let a = LIVE.load(Relaxed);
    PEAK.store(a, Relaxed);
    let t = Instant::now();
    let r = f();
    println!("  {name:<44} keeps {:>9.3} MB, peak +{:.3} MB, {:.1} ms", (LIVE.load(Relaxed) as f64 - a as f64) / 1e6, (PEAK.load(Relaxed) - a) as f64 / 1e6, t.elapsed().as_secs_f64() * 1e3);
    r
}
struct Rng(u64);
impl Rng { fn next(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 % n as u64) as usize } }

fn real_cache() -> PathBuf { PathBuf::from(std::env::var("HUNT_CACHE").unwrap()) }
fn poe1_prices() -> PriceIndex { PriceIndex::from_json(&std::fs::read_to_string(real_cache().join("ninja_poe1_Covens.json")).unwrap()).unwrap() }

fn fetch(prices: &PriceIndex, tabs: usize, items: usize, seed: u64) -> StashFetch {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
    let ok = |e: &&sextant_net::ninja::PriceEntry| e.value.chaos.is_some_and(|c| c > 0.0);
    let ex: Vec<_> = prices.entries.iter().filter(ok).filter(|e| e.trade_id.is_some()).collect();
    let un: Vec<_> = prices.entries.iter().filter(ok).filter(|e| e.category.starts_with("Unique") && e.base_type.is_some()).collect();
    let mut f = StashFetch::default();
    for t in 0..tabs {
        f.tabs.push(StashTab { name: format!("Tab {t} ~price"), index: t as u32, id: format!("id{t}"), kind: if t % 2 == 0 { "QuadStash".into() } else { "PremiumStash".into() }, ..StashTab::default() });
        f.fetched.push(t as u32);
    }
    for i in 0..items {
        let t = (i % tabs) as u32;
        let base = StashItem { identified: true, w: 2, h: 2, x: (i / tabs % 24) as u32, y: (i / tabs / 24) as u32, tab_index: t, ilvl: Some(84), ..StashItem::default() };
        f.items.push(match r.next(100) {
            0..=44 => StashItem { name: format!("Doom Shell {}", r.next(5000)), type_line: "Hubris Circlet".into(), base_type: "Hubris Circlet".into(), frame_type: 2, ..base },
            45..=74 => { let e = ex[r.next(ex.len())]; StashItem { type_line: e.name.clone(), base_type: e.name.clone(), frame_type: 5, stack_size: Some(1 + r.next(40) as u32), icon: e.icon.clone(), ..base } }
            _ => { let e = un[r.next(un.len())]; let b = e.base_type.clone().unwrap(); StashItem { name: e.name.clone(), type_line: b.clone(), base_type: b, frame_type: 3, links: e.links, icon: e.icon.clone(), ..base } }
        });
    }
    f
}

fn dir() -> PathBuf { let d = PathBuf::from(std::env::var("HUNT_DIR").unwrap()); std::fs::create_dir_all(&d).unwrap(); d }

/// `readings` readings already pushed, the newest thirty in full.
fn history(prices: &PriceIndex, tabs: usize, items: usize, readings: usize) -> (Vec<Snapshot>, Reading) {
    let mut h = Vec::new();
    let mk = |s| Reading { account: "Exile#1234".into(), fetch: fetch(prices, tabs, items, s), characters: vec![], gaps: vec![], auto: true };
    let detailed: Vec<Snapshot> = (0..3).map(|s| snapshot("Covens", &mk(s), prices)).collect();
    for k in 0..readings {
        let mut s = detailed[k % 3].clone();
        s.snap.taken_at = 1_790_000_000 + k as u64 * 3600;
        if readings - k > DETAILED_PER_SERIES { s.snap.items = Vec::new(); s.unvalued = Vec::new(); s.trimmed = true; }
        s.snap.items.shrink_to_fit();
        h.push(s);
    }
    (h, mk(9))
}

fn stash_case(name: &str, tabs: usize, items: usize, readings: usize) {
    println!("== {name}: {tabs} tabs, {items} items, {readings} readings");
    let prices = poe1_prices();
    let n = if items > 20_000 { 3 } else { 7 };
    let a = live();
    let (h, reading) = history(&prices, tabs, items, readings);
    let d = dir();
    let path = d.join("h.json");
    let s = snapshot("Covens", &reading, &prices);
    println!("  priced entries {}, unpriced {}, history+1 fetch heap {:.1} MB", s.snap.items.len(), s.unvalued.len(), live() - a);
    bench("value_items (one pass)", n, || value_items(&reading.fetch.items, &prices));
    let t1 = bench("snapshot() (values twice)", n, || snapshot("Covens", &reading, &prices));
    let t2 = bench("TabBook::from_fetch (values again)", n, || TabBook::from_fetch("Covens", "Exile#1234", &reading.fetch, &prices, 1));
    let book = TabBook::from_fetch("Covens", "Exile#1234", &reading.fetch, &prices, 1);
    let mut h2 = h.clone();
    let mut news = (0..n).map(|k| { let mut x = s.clone(); x.snap.taken_at = 1_900_000_000 + k as u64; x }).collect::<Vec<_>>();
    let t3 = bench("push_snapshot", n, || push_snapshot(&mut h2, news.pop().unwrap()));
    drop(h2);
    let q = ViewQuery::default();
    let refs: Vec<&Snapshot> = h.iter().collect();
    let t4 = bench("stash_view (every filter/open/dismiss)", n, || stash_view(&refs, &q, 1_900_000_000));
    bench("  of it: two basis(true)+changes_since", n, || { let (x, y) = (refs[refs.len() - 1], refs[refs.len() - 2]); x.basis(true).changes_since(&y.basis(true)) });
    let bytes = serde_json::to_vec(&h).unwrap().len();
    let one = serde_json::to_vec(&s).unwrap().len();
    let bk = serde_json::to_vec(&book).unwrap().len();
    println!("  file: {:.2} MB; one reading {:.3} MB; one trimmed {:.3} MB; tab book {:.3} MB", bytes as f64 / 1e6, one as f64 / 1e6, serde_json::to_vec(&h[0]).unwrap().len() as f64 / 1e6, bk as f64 / 1e6);
    bench("serialise history", n, || serde_json::to_vec(&h).unwrap());
    let t5 = bench("store::save history (as today)", n, || crate::store::save(&path, &h, true).unwrap());
    let t6 = bench("store::save tab book", n, || crate::store::save(&d.join("b.json"), &book, true).unwrap());
    println!("  >> on_stash on the engine thread now ~ {:.1} ms", t1 + t2 + t3 + t4 + t5 + t6);
    let t7 = bench("proto: save the new reading alone", n, || crate::store::save(&d.join("one.json"), &s, true).unwrap());
    let mut old = s.clone(); old.snap.items = vec![]; old.unvalued = vec![]; old.trimmed = true;
    let t8 = bench("proto: + rewrite the one just trimmed", n, || crate::store::save(&d.join("old.json"), &old, true).unwrap());
    println!("  >> proto save {:.1} ms vs {:.1} ms = {:.1}x; bytes {:.2} vs {:.2} MB = {:.1}x", t7 + t8, t5, t5 / (t7 + t8), (one + serde_json::to_vec(&old).unwrap().len()) as f64 / 1e6, bytes as f64 / 1e6, bytes as f64 / (one + serde_json::to_vec(&old).unwrap().len()) as f64);
    drop(refs);
    drop(h);
    drop(s);
    bench("load at start (parse whole file)", n, || crate::store::load::<Vec<Snapshot>>(&path, "x"));
    let l = heap("history in memory", || crate::store::load::<Vec<Snapshot>>(&path, "x"));
    let mut light = l.clone();
    let k = light.len();
    for x in &mut light[..k.saturating_sub(1)] { x.snap.items = vec![]; x.unvalued = vec![]; }
    let lp = d.join("light.json");
    crate::store::save(&lp, &light, true).unwrap();
    drop(light);
    drop(l);
    heap("proto: only the newest in full", || crate::store::load::<Vec<Snapshot>>(&lp, "x"));
    bench("proto: load that", n, || crate::store::load::<Vec<Snapshot>>(&lp, "x"));
    let _ = std::fs::remove_dir_all(&d);
}

fn sales(n: usize) -> sextant_net::merchant::SaleLog {
    let page = |f: &str| std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/merchant").join(f)).unwrap();
    let mut all = sextant_net::merchant::parse_history(&page("history_poe2_page1.json")).unwrap();
    all.extend(sextant_net::merchant::parse_history(&page("history_poe2_page2.json")).unwrap());
    let mut out = Vec::new();
    for i in 0..n {
        let mut s = all[i % all.len()].clone();
        s.id = format!("{:064x}@{i}", i * 7919);
        s.sold_at = 1_790_000_000 - (i as u64 * 6300);
        s.game = Some(Game::Poe2);
        s.league = Some("Standard".into());
        out.push(s);
    }
    let mut log = sextant_net::merchant::SaleLog::new();
    log.set_account("Exile#1234");
    log.merge(out);
    log
}

fn sales_case(n: usize) {
    println!("== sales: {n}");
    let log = heap("log", || sales(n));
    let d = dir();
    let p = d.join("s.json");
    let json = log.to_json().unwrap();
    println!("  file {:.3} MB", json.len() as f64 / 1e6);
    let poll: Vec<_> = log.sales().iter().take(100).cloned().collect();
    let mut l2 = log.clone();
    bench("merge_added of a poll with nothing new", 11, || l2.merge_added(poll.clone()));
    bench("save after each poll (nothing new)", 11, || crate::store::save_bytes(&p, log.to_json().unwrap().as_bytes(), true).unwrap());
    bench("proto: skip when nothing changed", 11, || l2.sales() == log.sales());
    let mut rates = sextant_net::Rates { primary: "divine".into(), ..Default::default() };
    for (c, v) in [("divine", 1.0), ("exalted", 200.0), ("chaos", 50.0), ("regal", 900.0), ("annul", 30.0)] { rates.per_primary.insert(c.into(), v); }
    for (w, name) in [(0, "sales_view today"), (1, "sales_view 7 days"), (3, "sales_view all")] {
        let q = super::super::sales::SalesQuery { game: Game::Poe2, league: "Standard", window: w, filter: "", now: 1_790_000_100, rates: Some(&rates), currency: "divine", utc_offset: super::super::sales::UtcOffset::Local };
        bench(name, 11, || super::super::sales::sales_view(&log, &q));
    }
    bench("load at first open", 5, || sextant_net::merchant::SaleLog::from_json(&json).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

fn trades_case(n: usize) {
    use sextant_log::CompletedTrade;
    println!("== completed trades: {n}");
    let t: Vec<CompletedTrade> = (0..n).map(|i| serde_json::from_value(serde_json::json!({
        "time": serde_json::to_value(sextant_log::parse_line("2026/12/07 12:00:00 1 a [INFO Client 1] : Trade accepted.", Game::Poe2).unwrap().time).unwrap(),
        "game": "poe2", "direction": "Incoming", "player": format!("SomeExile{i}"), "item": "Doom Shell Hubris Circlet", "item_amount": null, "price_amount": 5.0, "price_currency": "exalted", "league": "Standard", "duration_secs": 120 })).unwrap()).collect();
    let d = dir();
    println!("  file {:.3} MB", serde_json::to_vec(&t).unwrap().len() as f64 / 1e6);
    bench("save_history per completed trade", 11, || crate::store::save(&d.join("t.json"), &t, false).unwrap());
    let tr = sextant_log::TradeTracker::with_history(t);
    bench("log state: tracker_with_history(&[])", 7, || super::super::logwatch::tracker_with_history(&tr, &[]).unwrap());
    let none = sextant_log::TradeTracker::with_history(vec![]);
    bench("  same with an empty history", 7, || super::super::logwatch::tracker_with_history(&none, &[]).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

fn logstate_case() {
    use super::super::logwatch::{Book, FeedLine, Saved};
    println!("== log state, saved up to every 20 s while playing");
    let time = sextant_log::parse_line("2026/12/07 12:00:00 1 a [INFO Client 1] : Trade accepted.", Game::Poe2).unwrap().time;
    let mut book = Book::default();
    for _ in 0..400 {
        book.feed.push_back(FeedLine { time, text: "Entered The Grand Megalith, area level 79, after a while".into(), tone: 0, area: false });
        book.chatter.push_back(FeedLine { time, text: "#SomeExileName: WTS some long line of global chat 5 div pm me".into(), tone: 0, area: false });
    }
    let (s, l, p, t) = (sextant_log::SessionTracker::new(Game::Poe2), sextant_log::progress::LevelTracker::new(Game::Poe2), sextant_log::Splits::new(Game::Poe2), sextant_log::TradeTracker::with_history(vec![]));
    let d = dir();
    let f = d.join("l.json");
    let of = || Saved::of(None, &s, &l, &p, &t, &book);
    println!("  file {} B", serde_json::to_vec(&of()).unwrap().len());
    bench("build + serialise", 51, || serde_json::to_vec(&of()).unwrap());
    bench("build + save (fsync)", 31, || crate::store::save(&f, &of(), false).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

fn fsync_case() {
    println!("== store::save by size (tmp write, fsync, unlink .bak, link, rename)");
    let d = dir();
    for n in [300usize, 20_000, 150_000, 1_000_000, 10_000_000] {
        let b = vec![b'x'; n];
        bench(&format!("{n} B"), 31, || crate::store::save_bytes(&d.join("x"), &b, false).unwrap());
        bench(&format!("{n} B, no fsync"), 31, || { std::fs::write(d.join("y.tmp"), &b).unwrap(); std::fs::rename(d.join("y.tmp"), d.join("y")).unwrap(); });
    }
    let _ = std::fs::remove_dir_all(&d);
}

fn mem_case() {
    println!("== heap by structure (real cache files)");
    let c = real_cache();
    let rd = |f: &str| std::fs::read_to_string(c.join(f)).unwrap();
    println!("  start rss/anon {:?}", rss());
    let p2 = heap("PriceIndex poe2 league", || PriceIndex::from_json(&rd("ninja_poe2_Conquerors_of_Wraeclast.json")).unwrap());
    println!("    entries {}", p2.entries.len());
    let p1 = heap("PriceIndex poe1 league", || poe1_prices());
    println!("    entries {}", p1.entries.len());
    {
        let e = &p1.entries;
        let icons: usize = e.iter().filter_map(|x| x.icon.as_ref()).map(String::len).sum();
        let spark: usize = e.iter().map(|x| x.sparkline.capacity() * 16).sum();
        let mods: usize = e.iter().flat_map(|x| x.mod_lines.iter().chain(&x.mutated_lines)).map(|s| s.len() + 24).sum();
        let names: usize = e.iter().map(|x| x.name.len() + x.category.len() + x.details_id.as_ref().map_or(0, String::len) + x.base_type.as_ref().map_or(0, String::len) + x.trend_currency.len()).sum();
        println!("    struct {} B x {}; icons {icons} spark {spark} mods {mods} names {names}", std::mem::size_of::<sextant_net::ninja::PriceEntry>(), e.len());
    }
    let g2 = heap("GameData poe2", || sextant_core::GameData::from_json(Game::Poe2, &rd("poe2_stats.json"), &rd("poe2_items.json"), &rd("poe2_static.json")).unwrap());
    let g1 = heap("GameData poe1", || sextant_core::GameData::from_json(Game::Poe1, &rd("poe1_stats.json"), &rd("poe1_items.json"), &rd("poe1_static.json")).unwrap());
    let m2 = heap("ModTable poe2", || sextant_core::modref::ModTable::from_compact_json(&rd("poe2_modref.json")).unwrap());
    let r2 = heap("map_danger rules poe2", || sextant_core::map_danger::RuleSet::defaults(Game::Poe2));
    println!("  loaded: live {:.1} MB, rss/anon {:?}", live(), rss());
    drop((p1, p2, g1, g2, m2, r2));
    println!("  dropped: live {:.1} MB, rss/anon {:?}", live(), rss());
    unsafe { libc::malloc_trim(0) };
    println!("  trimmed: live {:.1} MB, rss/anon {:?}", live(), rss());
    println!("== growth: price index reloaded on a new worker thread, old one dropped, 60 times");
    let body = rd("ninja_poe2_Conquerors_of_Wraeclast.json");
    let mut cur = None;
    for i in 0..60 {
        let b = body.clone();
        cur = Some(std::thread::spawn(move || { let p = PriceIndex::from_json(&b).unwrap(); black_box(p.to_json().unwrap()); p }).join().unwrap());
        if [0, 1, 4, 9, 29, 59].contains(&i) { println!("  cycle {i}: live {:.1} MB, rss/anon {:?}", live(), rss()); }
    }
    unsafe { libc::malloc_trim(0) };
    println!("  after malloc_trim: live {:.1} MB, rss/anon {:?}", live(), rss());
    drop(cur);
}

#[test]
#[ignore]
fn huntbench() {
    match std::env::var("HUNT").unwrap_or_default().as_str() {
        "stash" => { stash_case("casual", 12, 800, 40); stash_case("active", 40, 5_000, 120); }
        "huge" => stash_case("huge", 200, 50_000, 400),
        "sales" => { sales_case(300); sales_case(5_000); }
        "trades" => { trades_case(200); trades_case(1_400); trades_case(36_000); }
        "logstate" => logstate_case(),
        "fsync" => fsync_case(),
        "mem" => mem_case(),
        _ => {}
    }
}
