//! Hunt bench: real PoB through the real worker. `hunt_pob <pob dir> <1|2> <build.xml> <item.txt> [n]`
use sextant_core::Game;
use sextant_pob::{Pob, WorkerCommand, locate};
use std::time::Instant;
fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1e3 }
fn child_stat() -> (f64, f64) {
    // CPU of this process's children while they live: utime+stime in ms, and RSS in MB.
    let me = std::process::id();
    for e in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(s) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let Some(rest) = s.rsplit_once(") ") else { continue };
        let f: Vec<&str> = rest.1.split(' ').collect();
        if f[1].parse::<u32>().ok() == Some(me) {
            return ((f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) * 10.0, f[21].parse::<f64>().unwrap() * 4096.0 / 1e6);
        }
    }
    (0.0, 0.0)
}
fn main() {
    let a: Vec<_> = std::env::args_os().skip(1).collect();
    if a.first().is_some_and(|x| x == "pob-worker") {
        std::process::exit(sextant_pob::worker::run(a.into_iter().skip(1)));
    }
    let s = |i: usize| a[i].to_str().unwrap().to_owned();
    let game = if s(1) == "1" { Game::Poe1 } else { Game::Poe2 };
    let root = std::path::PathBuf::from(&a[0]);
    let install = locate::Install { game, script_dir: root.clone(), lua_dir: Some(root.join("lua")), root, version: "x".into(), kind: locate::InstallKind::Configured };
    let xml = std::fs::read_to_string(&a[2]).unwrap();
    let item = std::fs::read_to_string(&a[3]).unwrap();
    let n: usize = a.get(4).map_or(5, |v| v.to_str().unwrap().parse().unwrap());
    let mut pob = Pob::new(install, WorkerCommand::current_exe().unwrap()).with_user_dir("/nonexistent-hunt".into());
    let t = Instant::now();
    let base = pob.load_build(&xml).unwrap();
    let cold = ms(t);
    println!("cold start+load {cold:.0} ms (cpu,rss {:?}) skill {:?} dps {:?}", child_stat(), base.main_skill, base.stats.combined_dps);
    let med = |mut v: Vec<f64>| { v.sort_by(f64::total_cmp); format!("median {:.1} min {:.1} max {:.1} n={}", v[v.len() / 2], v[0], v[v.len() - 1], v.len()) };
    let loads: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); pob.load_build(&xml).unwrap(); ms(t) }).collect();
    println!("reload        {}", med(loads));
    let cmp: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); let r = pob.compare(&item, None); if let Err(e) = &r { println!("compare: {e}") } ms(t) }).collect();
    println!("compare       {}", med(cmp));
    if let Ok(dir) = std::env::var("HUNT_ITEMS") {
        let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
        files.sort();
        let (mut peak, mut v, mut fits) = (0f64, Vec::new(), 0);
        let mut answers = String::new();
        for round in 0..2 {
            for f in &files {
                let text = std::fs::read_to_string(f).unwrap();
                let t = Instant::now();
                let r = pob.compare(&text, None);
                v.push(ms(t));
                peak = peak.max(child_stat().1);
                fits += usize::from(r.as_ref().is_ok_and(|c| !c.slots.is_empty()));
                answers.push_str(&format!("{round} {:?} {r:?}\n", f.file_name().unwrap()));
            }
        }
        std::fs::write(std::env::var("HUNT_ANSWERS").unwrap(), answers).unwrap();
        println!("all items     {} ({fits} compared), peak rss {peak:.0} MB", med(v));
    }
    println!("cpu,rss at end {:?}", child_stat());
    pob.stop();
}
