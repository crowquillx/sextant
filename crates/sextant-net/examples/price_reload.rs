//! `price_reload <ninja_poe1_*.json> <scratch dir>`: what one repeated load of prices already held costs.
use std::time::Instant;
fn cpu() -> f64 { let s = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap(); s.split(' ').next().unwrap().parse::<f64>().unwrap() / 1e6 }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut rows = Vec::new();
    for _ in 0..25 {
        let (t, c) = (Instant::now(), cpu());
        let body = std::fs::read_to_string(&a[1]).unwrap();
        let idx = sextant_net::PriceIndex::from_json(&body).unwrap();
        let load = (t.elapsed().as_secs_f64() * 1e3, cpu() - c);
        let c = cpu();
        let j = idx.to_json().unwrap();
        std::fs::write(format!("{}/x.json", a[2]), &j).unwrap();
        let save = cpu() - c;
        let held = idx.clone();
        let (t, mut n) = (Instant::now(), 0u32);
        for _ in 0..1000 { n += u32::from(std::hint::black_box(&held).age() < std::time::Duration::from_secs(900)); }
        std::hint::black_box(n);
        let guard = t.elapsed().as_secs_f64() * 1e3; // us per check
        let c = cpu(); drop(held); let d = cpu() - c;
        rows.push([load.0, load.1, save, d, guard]);
    }
    for (i, n) in ["load wall ms", "load cpu ms", "save cpu ms", "drop cpu ms", "guard us"].iter().enumerate() {
        let mut v: Vec<f64> = rows.iter().map(|r| r[i]).collect(); v.sort_by(f64::total_cmp);
        println!("{n:13} median {:8.3}  min {:8.3}  max {:8.3}", v[12], v[0], v[24]);
    }
}
