//! Hunt: PoB in this process. `hunt_engine <pob dir> <build.xml> <item.txt> [n]`, HUNT_PROF=1 to profile, HUNT_NOGC=1 to start without the collector.
use sextant_pob::engine::{Engine, Paths};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let root = std::path::PathBuf::from(&a[0]);
    let (xml, item) = (std::fs::read_to_string(&a[1]).unwrap(), std::fs::read_to_string(&a[2]).unwrap());
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let e = Engine::start(&Paths { script_dir: &root, lua_dir: Some(&root.join("lua")), user_dir: "/nonexistent-hunt".as_ref() }).unwrap();
    println!("start {:.0} ms", ms(t));
    let n: usize = a.get(3).map_or(3, |n| n.parse().unwrap());
    let show = |what: &str, f: &mut dyn FnMut() -> String| {
        let mut v = Vec::new();
        let mut last = String::new();
        for _ in 0..n { let t = Instant::now(); last = f(); v.push(ms(t)); }
        println!("{what} {:?} -> {last:.90}", v.iter().map(|x| x.round()).collect::<Vec<_>>());
    };
    let prof = std::env::var_os("HUNT_PROF").is_some();
    if prof {
        e.hunt_exec("__hunt_start()");
        println!("first load {:.0}", { let t = Instant::now(); e.load(&xml).unwrap(); ms(t) });
        e.hunt_exec("__hunt_report('first load') __hunt_start()");
        for _ in 0..3 { e.load(&xml).unwrap(); }
        e.hunt_exec("__hunt_report('3 reloads')");
    }
    show("load", &mut || format!("{:?}", e.load(&xml).unwrap().stats.combined_dps));
    show("compare", &mut || e.compare(&item, None).map(|c| format!("{:?}", c.slots.iter().map(|s| s.after.combined_dps).collect::<Vec<_>>())).unwrap_or_else(|e| e));
    if std::env::var_os("HUNT_CACHE").is_some() { e.hunt_exec("__hunt_savecache()"); }
}
