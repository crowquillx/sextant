//! Research: what start-up on worker threads leaves in glibc's arenas, with and without malloc_trim.
use sextant_core::game::Game;
use sextant_core::{GameData, map_danger::RuleSet, modref::ModTable};
use sextant_net::PriceIndex;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::channel;
struct C;
static LIVE: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for C {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { LIVE.fetch_add(l.size(), Relaxed); unsafe { System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { LIVE.fetch_sub(l.size(), Relaxed); unsafe { System.dealloc(p, l) } }
}
#[global_allocator]
static A: C = C;
unsafe extern "C" { fn malloc_trim(pad: usize) -> i32; }
fn show(w: &str) {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    let anon = s.lines().find(|l| l.starts_with("RssAnon")).unwrap().split_whitespace().nth(1).unwrap().parse::<f64>().unwrap() / 1024.0;
    println!("{w:<34} live {:>6.1} MiB  anon {anon:>6.1} MiB  slack {:>6.1}", LIVE.load(Relaxed) as f64 / 1048576.0, anon - LIVE.load(Relaxed) as f64 / 1048576.0);
}
fn trim(w: &str) { let t = std::time::Instant::now(); unsafe { malloc_trim(0) }; println!("   malloc_trim took {:.2} ms", t.elapsed().as_secs_f64() * 1e3); show(w); }
fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let poe2 = std::env::args().nth(2).unwrap() == "poe2";
    let g = if poe2 { Game::Poe2 } else { Game::Poe1 };
    let (s, file) = if poe2 { ("poe2", "ninja_poe2_Conquerors_of_Wraeclast.json") } else { ("poe1", "ninja_poe1_Covens.json") };
    show("start");
    let rd = |f: String| { let p = format!("{dir}/{f}"); move || std::fs::read_to_string(p).unwrap() };
    let (tx, rx) = channel::<Box<dyn std::any::Any + Send>>();
    let mut hs = Vec::new();
    { let (a, b, c, tx) = (rd(format!("{s}_stats.json")), rd(format!("{s}_items.json")), rd(format!("{s}_static.json")), tx.clone());
      hs.push(std::thread::spawn(move || { let d = GameData::from_json(g, &a(), &b(), &c()).unwrap(); tx.send(Box::new(d)).unwrap(); })); }
    { let (a, tx) = (rd(file.into()), tx.clone()); hs.push(std::thread::spawn(move || { let p = PriceIndex::from_json(&a()).unwrap(); tx.send(Box::new(p)).unwrap(); })); }
    if poe2 { let (a, tx) = (rd("poe2_modref.json".into()), tx.clone()); hs.push(std::thread::spawn(move || { let p = ModTable::from_compact_json(&a()).unwrap(); tx.send(Box::new(p)).unwrap(); })); }
    hs.push(std::thread::spawn(move || drop(RuleSet::defaults(g))));
    for h in hs { h.join().unwrap(); }
    drop(tx);
    let kept: Vec<_> = rx.iter().collect();
    show("loaded on workers");
    trim("after trim");
    // The quarter-hourly price reload.
    for i in 0..12 { let a = rd(file.into()); let j = std::thread::spawn(move || { let p = PriceIndex::from_json(&a()).unwrap(); std::hint::black_box(p.to_json().unwrap()); p }); let p = j.join().unwrap(); if i == 11 { show("12 price reloads later"); } drop(p); }
    trim("after trim");
    drop(kept);
}
