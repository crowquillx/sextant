//! How long after a start price checks work, on a slow or dead connection to a local server.
//!
//! `startup_data <dir> <delay ms> <bytes/s> <ok|refused|hang|drop> <saved|wait>[-nocache] [league requests] [poe1|poe2]`
//!
//! `<dir>` holds `poe2_stats.json`, `poe2_items.json` and `poe2_static.json`, or those of `poe1`
//! (Sextant's cache folder does; they are copied and made two days old). `drop` closes the
//! connection halfway through every list. `saved` loads as the app does at start,
//! `wait` as it does with tables in use. One run per process: the rate limiter is shared by the
//! whole process. Prints the ms until the tables were usable and until all was done, the
//! requests for the lists that reached the server by then, and how it ended.
use sextant_net::{ClientConfig, DataCache, DataKind, Game, TradeClient};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

fn serve(mut s: std::net::TcpStream, docs: &Path, delay: Duration, rate: usize, kind: &str, asked: &AtomicUsize) {
    loop {
        let (mut req, mut b) = (Vec::new(), [0u8; 4096]);
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            match s.read(&mut b) {
                Ok(0) | Err(_) => return,
                Ok(n) => req.extend_from_slice(&b[..n]),
            }
        }
        let path = String::from_utf8_lossy(&req).split(' ').nth(1).unwrap().to_owned();
        let list = path.rsplit('/').next().unwrap();
        let body = if list == "leagues" { br#"{"result":[{"id":"Standard","realm":"poe2","text":"Standard"}]}"#.to_vec() } else { std::fs::read(docs.join(format!("{}_{list}.json", if path.contains("trade2") { "poe2" } else { "poe1" }))).unwrap() };
        if list != "leagues" {
            asked.fetch_add(1, Ordering::Relaxed);
        }
        if kind == "hang" {
            return std::thread::sleep(Duration::from_secs(120));
        }
        std::thread::sleep(delay);
        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let sent = if kind == "drop" && list != "leagues" { body.len() / 2 } else { body.len() };
        for c in body[..sent].chunks(16384) {
            if s.write_all(c).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_secs_f64(c.len() as f64 / rate as f64));
        }
        if sent < body.len() {
            return;
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (dir, delay, rate, kind, mode) = (PathBuf::from(&a[1]), Duration::from_millis(a[2].parse().unwrap()), a[3].parse().unwrap(), a[4].as_str(), a[5].as_str());
    let game = if a.get(7).is_some_and(|g| g == "poe1") { Game::Poe1 } else { Game::Poe2 };
    let tmp = tempfile::tempdir_in("target").unwrap();
    if !mode.contains("nocache") {
        for k in [DataKind::Stats, DataKind::Items, DataKind::Static] {
            let f = format!("{}_{}.json", game.short(), k.as_str());
            std::fs::copy(dir.join(&f), tmp.path().join(&f)).unwrap();
            std::fs::File::options().write(true).open(tmp.path().join(&f)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(2 * 86400)).unwrap();
        }
    }
    let asked = Arc::new(AtomicUsize::new(0));
    let mut cfg = ClientConfig { base_url: "http://127.0.0.1:1".into(), ..Default::default() };
    if kind != "refused" {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        cfg.base_url = format!("http://{}", l.local_addr().unwrap());
        let (asked, kind) = (asked.clone(), kind.to_owned());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (dir, asked, kind) = (dir.clone(), asked.clone(), kind.clone());
                std::thread::spawn(move || serve(s, &dir, delay, rate, &kind, &asked));
            }
        });
    }
    // What the app asks for beside the lists: both games' league lists and the league recheck.
    let leagues = a.get(6).map_or(3, |n| n.parse().unwrap());
    for g in [Game::Poe1, Game::Poe2, game].into_iter().take(leagues) {
        let c = TradeClient::new(g, cfg.clone()).unwrap();
        std::thread::spawn(move || c.leagues());
    }
    let client = TradeClient::new(game, cfg).unwrap();
    let start = Instant::now();
    let ms = |t: Instant| t.duration_since(start).as_secs_f64() * 1e3;
    let mut first = None;
    let end = DataCache::new(tmp.path()).game_data(&client, mode.starts_with("saved"), |_| first = Some(Instant::now()));
    let done = Instant::now();
    let how = end.map_or_else(|e| format!("error: {e}"), |d| format!("stale={} new tables={}", d.stale, d.data.is_some()));
    println!("{:.1} {:.1} {} {how}", ms(first.unwrap_or(done)), ms(done), asked.load(Ordering::Relaxed));
}
