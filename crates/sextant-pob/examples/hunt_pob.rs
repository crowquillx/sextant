//! The loop of `engine/compare.rs` `run_pob` over items a player inspects one after another: the
//! loaded build dropped after any error (as on main), then only when Path of Building is gone.
//! `hunt_pob "/usr/lib/PoB Redux/pob1" poe1 BUILD.xml ITEM...`
use std::time::Instant;
use sextant_core::Game;
use sextant_pob::{Pob, PobError, WorkerCommand, locate};
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a[0] == "pob-worker" { std::process::exit(sextant_pob::worker::run(std::env::args_os().skip(2))) }
    let game = if a[1] == "poe2" { Game::Poe2 } else { Game::Poe1 };
    let xml = std::fs::read_to_string(&a[2]).unwrap();
    let mut answers: Vec<Vec<String>> = Vec::new();
    for keep in [false, true] {
        let mut pob = Pob::new(locate::inspect(std::path::Path::new(&a[0]), game).unwrap(), WorkerCommand::current_exe().unwrap());
        let (mut loaded, mut loads, mut after_error, mut after_ok, mut failed, mut said, mut cold) = (false, 0, Vec::new(), Vec::new(), false, Vec::new(), 0.0);
        for (i, f) in a[3..].iter().enumerate() {
            let item = std::fs::read_to_string(f).unwrap();
            let t = Instant::now();
            if !loaded { pob.load_build(&xml).unwrap(); loads += 1; loaded = true }
            let r = pob.compare(&item, None);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if i == 0 { cold = ms } else if failed { after_error.push(ms) } else { after_ok.push(ms) }
            failed = r.is_err();
            if r.as_ref().is_err_and(|e| !keep || !matches!(e, PobError::Pob(_))) { loaded = false }
            said.push(format!("{r:?}"));
        }
        let med = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); if v.is_empty() { (0, 0.0, 0.0, 0.0) } else { (v.len(), v[0], v[v.len() / 2], v[v.len() - 1]) } };
        println!("keep={keep} questions {} loads {loads} cold {cold:.0} ms | after an answer (n,min,median,max ms) {:.0?} | after a refusal {:.0?}", a.len() - 3, med(&mut after_ok), med(&mut after_error));
        answers.push(said);
    }
    println!("answers identical: {}", answers[0] == answers[1]);
}
