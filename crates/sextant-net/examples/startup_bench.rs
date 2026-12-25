//! Startup measurements. args: warm <cachedir> <n> | net <cachedir>
use sextant_core::{Game, GameData};
use sextant_core::modref::ModTable;
use sextant_net::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn med(name: &str, n: usize, mut f: impl FnMut()) {
    let mut v: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); f(); t.elapsed().as_secs_f64() * 1e3 }).collect();
    v.sort_by(f64::total_cmp);
    println!("{name:<44} n={n} med={:.2}ms min={:.2} max={:.2}", v[n / 2], v[0], v[n - 1]);
}
const KINDS: [DataKind; 3] = [DataKind::Stats, DataKind::Items, DataKind::Static];
const OLD: Duration = Duration::from_secs(365 * 86400);

fn load(cache: &DataCache, c: &TradeClient, g: Game) -> Result<(GameData, bool), String> {
    let d: Vec<_> = KINDS.iter().map(|k| cache.trade_data(c, *k).map_err(|e| e.to_string())).collect::<Result<_, _>>()?;
    let stale = d.iter().any(|x| x.stale);
    Ok((GameData::from_json(g, &d[0].body, &d[1].body, &d[2].body).map_err(|e| e.to_string())?, stale))
}
fn load_parallel(cache: &DataCache, c: &TradeClient, g: Game) -> Result<(GameData, bool), String> {
    let d: Vec<_> = std::thread::scope(|s| {
        let h: Vec<_> = KINDS.iter().map(|k| s.spawn(move || cache.trade_data(c, *k).map_err(|e| e.to_string()))).collect();
        h.into_iter().map(|h| h.join().unwrap()).collect::<Result<_, _>>()
    })?;
    let stale = d.iter().any(|x| x.stale);
    Ok((GameData::from_json(g, &d[0].body, &d[1].body, &d[2].body).map_err(|e| e.to_string())?, stale))
}

/// Local server: waits `delay`, then sends the document at `rate` bytes/s (0 = no limit); `hang` never answers.
fn server(docs: std::path::PathBuf, delay: Duration, rate: usize, hang: bool) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || for s in l.incoming() {
        let (mut s, docs) = (s.unwrap(), docs.clone());
        std::thread::spawn(move || loop {
            let (mut req, mut b) = (Vec::new(), [0u8; 4096]);
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) { Ok(0) | Err(_) => return, Ok(n) => req.extend_from_slice(&b[..n]) }
            }
            if hang { std::thread::sleep(Duration::from_secs(120)); return; }
            let path = String::from_utf8_lossy(&req).split(' ').nth(1).unwrap().to_owned();
            let game = if path.contains("trade2") { "poe2" } else { "poe1" };
            let body = std::fs::read(docs.join(format!("{game}_{}.json", path.rsplit('/').next().unwrap()))).unwrap();
            std::thread::sleep(delay);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            for c in body.chunks(16384) {
                if s.write_all(c).is_err() { return; }
                if rate > 0 { std::thread::sleep(Duration::from_secs_f64(c.len() as f64 / rate as f64)); }
            }
        });
    });
    url
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&a[2]);
    if a[1] == "warm" {
        let n: usize = a[3].parse().unwrap();
        // Unreachable address: a cache miss would show as an error, never as traffic.
        let cfg = ClientConfig { base_url: "http://127.0.0.1:1".into(), ..Default::default() };
        for g in Game::ALL {
            let s = g.short();
            let cache = DataCache::new(&dir).with_max_age(OLD);
            let c = TradeClient::new(g, cfg.clone()).unwrap();
            med(&format!("{s} trade data, all (read+check+parse)"), n, || { load(&cache, &c, g).unwrap(); });
            med(&format!("{s}   documents only (read+check+read)"), n, || { for k in KINDS { cache.trade_data(&c, k).unwrap(); } });
            let b: Vec<String> = KINDS.iter().map(|k| cache.read(&format!("{s}_{}", k.as_str())).unwrap().body).collect();
            med(&format!("{s}   plain file reads"), n, || { for k in KINDS { cache.read(&format!("{s}_{}", k.as_str())).unwrap(); } });
            med(&format!("{s}   GameData::from_json"), n, || { GameData::from_json(g, &b[0], &b[1], &b[2]).unwrap(); });
            med(&format!("{s}   JSON to Value only (x3)"), n, || { for d in &b { std::hint::black_box(serde_json::from_str::<serde_json::Value>(d).unwrap()); } });
            med(&format!("{s}   JSON scan only (IgnoredAny x3)"), n, || { for d in &b { serde_json::from_str::<serde::de::IgnoredAny>(d).unwrap(); } });
            let f = cache.trade_data(&c, DataKind::Filters).unwrap().body;
            med(&format!("{s} filters parse ({} B)", f.len()), n, || { std::hint::black_box(serde_json::from_str::<serde_json::Value>(&f).unwrap()); });
            if let Some(m) = cache.read(&format!("{s}_modref")) {
                med(&format!("{s} modref from_compact ({} B)", m.body.len()), n, || { ModTable::from_compact_json(&m.body).unwrap(); });
            }
        }
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let name = f.file_name().into_string().unwrap();
            if !name.starts_with("ninja_") || name.contains("build_index") { continue; }
            let body = std::fs::read_to_string(f.path()).unwrap();
            med(&format!("{} from_json ({} B)", name.chars().take(14).collect::<String>(), body.len()), n, || { PriceIndex::from_json(&body).unwrap(); });
            med("   scan only", n, || { serde_json::from_str::<serde::de::IgnoredAny>(&body).unwrap(); });
            let i = PriceIndex::from_json(&body).unwrap();
            let hist = i.entries.len();
            med(&format!("   to_json ({hist} entries)"), n, || { i.to_json().unwrap(); });
        }
        return;
    }
    // net <dir> <delay ms> <rate B/s> <hang|refused|ok> <mode>: one scenario per process, as the
    // rate limiter is shared by the whole process.
    let (delay, rate, kind, mode) = (Duration::from_millis(a[3].parse().unwrap()), a[4].parse().unwrap(), a[5].as_str(), a[6].as_str());
    let tmp = tempfile::tempdir_in("target").unwrap();
    if !mode.contains("nocache") {
        for k in KINDS {
            let f = format!("poe2_{}.json", k.as_str());
            std::fs::copy(dir.join(&f), tmp.path().join(&f)).unwrap();
            std::fs::File::options().write(true).open(tmp.path().join(&f)).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 86400)).unwrap();
        }
    }
    let url = if kind == "refused" { "http://127.0.0.1:1".into() } else { server(dir.clone(), delay, rate, kind == "hang") };
    let cfg = ClientConfig { base_url: url, ..Default::default() };
    let c = TradeClient::new(Game::Poe2, cfg.clone()).unwrap();
    let cache = DataCache::new(tmp.path());
    if mode.contains("start") {
        // What Engine::run sends beside the data: both games' league lists and the league recheck.
        for g in [Game::Poe1, Game::Poe2, Game::Poe2] {
            let c = TradeClient::new(g, cfg.clone()).unwrap();
            std::thread::spawn(move || { let _ = c.leagues(); });
        }
    }
    let t = Instant::now();
    let r = match mode { m if m.contains("parallel") => load_parallel(&cache, &c, Game::Poe2), m if m.contains("saved") => load(&cache.with_max_age(OLD), &c, Game::Poe2), _ => load(&cache, &c, Game::Poe2) };
    println!("{} {}", t.elapsed().as_secs_f64() * 1e3, match r { Ok((d, st)) => format!("ok:{}:stale={st}", d.stats.len()), Err(e) => format!("error:{}", e.replace(' ', "_")) });
}
