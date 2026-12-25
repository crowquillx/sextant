//! What following a quiet log costs per look, and what finding the logs costs.
use sextant_log::tailer::{StartAt, TailReader};
use std::time::Instant;

fn line(what: &str, unit: usize, runs: usize, mut f: impl FnMut()) {
    let mut v: Vec<f64> = (0..runs).map(|_| {
        let t = Instant::now();
        for _ in 0..unit { f() }
        t.elapsed().as_secs_f64() * 1e6 / unit as f64
    }).collect();
    v.sort_by(f64::total_cmp);
    println!("{what:<44} {:9.2} us ({:.2}..{:.2}) n={unit}x{runs}", v[runs / 2], v[0], v[runs - 1]);
}

fn cpu() -> f64 {
    let s = std::fs::read_to_string("/proc/self/schedstat").unwrap();
    s.split(' ').next().unwrap().parse::<f64>().unwrap() / 1e3
}

fn main() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let path = dir.path().join("Client.txt");
    std::fs::write(&path, "2024/12/07 12:00:00 1 cff945b9 [INFO Client 1] x\r\n".repeat(20_000)).unwrap();
    let mut r = TailReader::new(&path, StartAt::End);
    line("read_new, nothing new", 2000, 21, || assert!(r.read_new().unwrap().is_empty()));
    line("stat alone (floor for the same check)", 2000, 21, || { std::fs::metadata(&path).unwrap(); });
    line("locate_logs_with (this home folder)", 10, 21, || { sextant_log::locate_logs_with(&[]); });
    let mut v: Vec<(f64, f64)> = (0..41).map(|_| {
        let (c, t) = (cpu(), Instant::now());
        sextant_log::locate_logs_with(&[]);
        (t.elapsed().as_secs_f64() * 1e6, cpu() - c)
    }).collect();
    let mut col = |f: fn(&(f64, f64)) -> f64| { v.sort_by(|a, b| f(a).total_cmp(&f(b))); (f(&v[0]), f(&v[20]), f(&v[40])) };
    println!("locate_logs_with one call: wall {:.0?} us, CPU {:.0?} us (min, median, max of 41)", col(|x| x.0), col(|x| x.1));
    println!("{} installs found", sextant_log::locate_logs_with(&[]).len());
}
