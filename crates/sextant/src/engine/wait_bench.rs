//! Research bench (not for merging): waiting time and requests of whole online actions against a
//! simulated site with the real sites' rate limits. Virtual time unless noted.
//! cargo test --release -p sextant wait_bench -- --ignored --nocapture --test-threads 16
use super::price::{Body, Found, run_search};
use super::stash::{RETRY_DROPS, Reading, StashError, read_stash};
use sextant_core::Game;
use sextant_net::http::{HttpRequest, HttpResponse, Transport};
use sextant_net::stash::{StashClient, seed_stash_defaults};
use sextant_net::*;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const fn s(n: u64) -> Duration { Duration::from_secs(n) }
fn ms(n: u64) -> Duration { Duration::from_millis(n) }

/// Virtual clock that also adds up what the limiter slept.
#[derive(Default)]
struct Sim { now: Mutex<Duration>, slept: Mutex<Duration> }
impl Sim { fn go(&self, d: Duration) { *self.now.lock().unwrap() += d } }
impl Clock for Sim {
    fn now(&self) -> Duration { *self.now.lock().unwrap() }
    fn sleep(&self, d: Duration) { self.go(d); *self.slept.lock().unwrap() += d }
    fn wall(&self) -> Duration { s(1_800_000_000) + self.now() }
}

type Rules = &'static [(u32, u64, u64)];
const SEARCH: Rules = &[(5, 10, 60), (15, 60, 300), (30, 300, 1800), (600, 21600, 3600)];
const FETCH: Rules = &[(12, 4, 10), (16, 12, 300), (50, 300, 300), (1000, 21600, 1800)];
const EXCHANGE: Rules = &[(5, 15, 60), (10, 90, 300), (30, 300, 1800)];
const STASH: Rules = &[(30, 60, 120), (90, 1800, 600), (180, 7200, 3600)];

fn policy(url: &str) -> Option<(&'static str, Rules)> {
    if url.contains("/search/") { Some(("trade-search-request-limit", SEARCH)) }
    else if url.contains("/fetch/") { Some(("trade-fetch-request-limit", FETCH)) }
    else if url.contains("/exchange/") { Some(("trade-exchange-request-limit", EXCHANGE)) }
    else if url.contains("get-stash-items") { Some(("backend-item-request-limit", STASH)) }
    else if url.contains("character-window") { Some(("backend-character-request-limit", STASH)) }
    else { None }
}

/// The site: sliding windows per policy, headers as the real one sends them.
#[derive(Default)]
struct Books { hits: HashMap<&'static str, VecDeque<Duration>>, refused: usize, log: Vec<(Duration, String)> }
impl Books {
    fn count(&mut self, url: &str, now: Duration) -> (u16, Vec<(String, String)>) {
        self.log.push((now, url.to_owned()));
        let Some((name, rules)) = policy(url) else { return (200, vec![]) };
        let h = self.hits.entry(name).or_default();
        h.push_back(now);
        let longest = s(rules.iter().map(|r| r.1).max().unwrap());
        while h.front().is_some_and(|t| *t + longest <= now) { h.pop_front(); }
        let used: Vec<u32> = rules.iter().map(|r| h.iter().filter(|t| **t + s(r.1) > now).count() as u32).collect();
        let over = rules.iter().zip(&used).any(|(r, u)| *u > r.0);
        if over { self.refused += 1; }
        let join = |f: &dyn Fn(usize) -> String| (0..rules.len()).map(f).collect::<Vec<_>>().join(",");
        (if over { 429 } else { 200 }, vec![
            ("x-rate-limit-policy".into(), name.into()), ("x-rate-limit-rules".into(), "Ip".into()),
            ("x-rate-limit-ip".into(), join(&|i| format!("{}:{}:{}", rules[i].0, rules[i].1, rules[i].2))),
            ("x-rate-limit-ip-state".into(), join(&|i| format!("{}:{}:{}", used[i], rules[i].1, if used[i] > rules[i].0 { rules[i].2 } else { 0 }))),
        ])
    }
}

const ACCOUNT: &str = "Exile#1234";
fn body_for(url: &str, tabs: usize) -> String {
    if url.ends_with("/my-account") { return "<a href=\"/account/view-profile/Exile-1234\">me</a>".into(); }
    if url.contains("get-characters") { return "[]".into(); }
    if url.contains("get-stash-items") {
        let list = if url.contains("tabs=1") { (0..tabs).map(|i| format!(r#"{{"n":"T{i}","i":{i},"id":"id{i}","type":"PremiumStash","colour":{{"r":1,"g":1,"b":1}}}}"#)).collect::<Vec<_>>().join(",") } else { String::new() };
        return format!(r#"{{"numTabs":{tabs},"tabs":[{list}],"items":[]}}"#);
    }
    if url.contains("/search/") { return include_str!("../../../../testdata/net/poe1_search.json").into(); }
    if url.contains("/fetch/") { return include_str!("../../../../testdata/net/poe1_fetch.json").into(); }
    include_str!("../../../../testdata/net/poe1_exchange.json").into()
}

/// The way to the site in virtual time. Request number `drop_at` (from 1) loses its connection
/// after it was sent.
struct Wire { clock: Arc<Sim>, rtt: Duration, books: Mutex<Books>, tabs: usize, sent: AtomicUsize, drops: Mutex<Vec<usize>> }
impl Transport for Wire {
    fn execute(&self, req: &HttpRequest) -> Result<HttpResponse, NetError> {
        let n = self.sent.fetch_add(1, Ordering::Relaxed) + 1;
        self.clock.go(self.rtt / 2);
        let (status, headers) = self.books.lock().unwrap().count(&req.url, self.clock.now());
        self.clock.go(self.rtt / 2);
        if self.drops.lock().unwrap().contains(&n) { return Err(NetError::Offline("connection reset by peer".into())); }
        Ok(HttpResponse { status, headers, body: body_for(&req.url, self.tabs) })
    }
}
fn wire(tabs: usize, rtt: Duration) -> (Arc<Sim>, Arc<Wire>) {
    let clock = Arc::new(Sim::default());
    (clock.clone(), Arc::new(Wire { clock, rtt, books: Default::default(), tabs, sent: AtomicUsize::new(0), drops: Default::default() }))
}
fn stash_client(clock: &Arc<Sim>, w: &Arc<Wire>) -> StashClient {
    let l = RateLimiter::with_clock(LimiterConfig { mode: LimitMode::Wait { max_wait: s(90) }, hit_margin: 2, time_margin: s(1) }, clock.clone());
    seed_stash_defaults(&l);
    StashClient::with_parts(&ClientConfig::default(), Secret::new("0123456789abcdef0123456789abcdef"), w.clone(), Arc::new(l)).unwrap()
}
fn refresh(c: &StashClient, clock: &Arc<Sim>) -> Result<Reading, StashError> {
    let k = clock.clone();
    read_stash(c, ACCOUNT, "Standard", &[], true, &|_| {}, &move |d| k.sleep(d))
}
/// When the last of `n` serial requests is answered if each goes out the moment the limits
/// allow it, with no margin at all. `past`: hits already counted.
fn least(n: usize, rtt: Duration, rules: Rules, past: &[Duration], start: Duration) -> Duration {
    let mut h = past.to_vec();
    let mut t = start;
    for _ in 0..n {
        let mut at = t + rtt / 2;
        for r in rules { if h.len() >= r.0 as usize { at = at.max(h[h.len() - r.0 as usize] + s(r.1)); } }
        h.push(at);
        t = at + rtt / 2;
    }
    t - start
}

#[test]
#[ignore]
fn a_stash() {
    println!("\n== stash refresh, RTT 250 ms, 30:60 90:1800 180:7200 ==\ntabs run | requests refused | total s | waiting on limits s | least possible s | tabs read");
    for tabs in [5, 50, 200] {
        let (clock, w) = wire(tabs, ms(250));
        let c = stash_client(&clock, &w);
        for run in ["first", "again"] {
            let (n0, t0, z0) = (w.sent.load(Ordering::Relaxed), clock.now(), *clock.slept.lock().unwrap());
            let past: Vec<Duration> = w.books.lock().unwrap().hits.get("backend-item-request-limit").map(|h| h.iter().copied().collect()).unwrap_or_default();
            let r = refresh(&c, &clock).unwrap_or_else(|e| panic!("{}", e.text));
            println!("{tabs:4} {run} | {} {} | {:.1} | {:.1} | {:.1} | {}/{tabs}", w.sent.load(Ordering::Relaxed) - n0, w.books.lock().unwrap().refused, (clock.now() - t0).as_secs_f64(), (*clock.slept.lock().unwrap() - z0).as_secs_f64(), (least(tabs, ms(250), STASH, &past, t0) + ms(500)).as_secs_f64(), r.fetch.fetched.len());
        }
    }
}

#[test]
#[ignore]
fn b_stash_one_drop() {
    println!("\n== one lost connection during a stash refresh; the player refreshes until the reading is whole ==\ntabs drop-at mode | after 1st refresh: tabs, s | refreshes needed, requests, s until whole");
    for (tabs, at) in [(5, 3), (50, 25), (50, 45), (200, 100), (200, 190)] {
        for retry in [false, true] {
            RETRY_DROPS.store(retry, Ordering::SeqCst);
            let (clock, w) = wire(tabs, ms(250));
            // Request 1 is the account page, so tab n is request n + 1.
            w.drops.lock().unwrap().push(at + 1);
            let c = stash_client(&clock, &w);
            let r = refresh(&c, &clock).unwrap_or_else(|e| panic!("{}", e.text));
            let (first, t1) = (r.fetch.fetched.len(), clock.now());
            let mut runs = 1;
            let mut whole = first == tabs;
            while !whole && runs < 6 { runs += 1; whole = refresh(&c, &clock).is_ok_and(|r| r.fetch.fetched.len() == tabs); }
            println!("{tabs:4} {at:4} {} | {first}, {:.1} | {runs}{}, {}, {:.1} | refused {}", if retry { "retry " } else { "today " }, t1.as_secs_f64(), if whole { "" } else { " (never whole)" }, w.sent.load(Ordering::Relaxed), clock.now().as_secs_f64(), w.books.lock().unwrap().refused);
        }
    }
    RETRY_DROPS.store(false, Ordering::SeqCst);
}

fn trade(clock: &Arc<Sim>, w: &Arc<Wire>) -> TradeClient {
    let l = RateLimiter::with_clock(LimiterConfig::default(), clock.clone());
    l.seed_trade_defaults();
    TradeClient::with_parts(Game::Poe1, ClientConfig::default(), w.clone(), Arc::new(l))
}
fn query() -> Body { Body::Search(sextant_net::trade::simple_search_body(None, Some("Simple Robe"), true)) }

#[test]
#[ignore]
fn c_price_checks() {
    println!("\n== N price checks, one every 6 s (the player's own pace), RTT 250 ms ==\nN listings | requests | checks delayed by a limit | longest hold s | total hold s | first held check | held by");
    for (n, count) in [(20, 20), (40, 20), (40, 10)] {
        let (clock, w) = wire(1, ms(250));
        let c = trade(&clock, &w);
        let (mut held, mut longest, mut total, mut first, mut by) = (0, Duration::ZERO, Duration::ZERO, 0, String::new());
        let (mut cut, mut hold) = (0, Duration::ZERO);
        for i in 1..=n {
            let begin = clock.now();
            // As the panel does: a fetch cut short puts the next search off too (`retry[slot]`),
            // and a refused search is sent again when its wait is over.
            clock.go(hold.saturating_sub(begin));
            loop {
                match run_search(&c, "Standard", &query(), count) {
                    Ok(f) => {
                        if let Some(d) = f.fetch_error.as_ref().and_then(NetError::retry_after) { by.push_str("fetch "); cut += 1; hold = clock.now() + d; }
                        break;
                    }
                    Err(e) => { by.push_str("search "); clock.go(e.retry_after().unwrap()) }
                }
            }
            let took = (clock.now() - begin).saturating_sub(ms(250 + 250 * count as u64 / 10));
            if took > ms(100) { held += 1; longest = longest.max(took); total += took; if first == 0 { first = i } }
            clock.go(s(6));
        }
        println!("{n} {count} | {} | {held} | {:.1} | {:.1} | {first} | {by}| cut short {cut} | refused {}", w.sent.load(Ordering::Relaxed), longest.as_secs_f64(), total.as_secs_f64(), w.books.lock().unwrap().refused);
    }
    // What the hold costs a bulk exchange search, whose own policy is untouched.
    let (clock, w) = wire(1, ms(250));
    let c = trade(&clock, &w);
    while run_search(&c, "Standard", &query(), 20).is_ok_and(|f| f.fetch_error.is_none()) { clock.go(s(6)); }
    println!("at the first refusal: fetch wait {:.1} s, search wait {:.1} s, exchange wait {:.1} s", c.limiter().wait_time("fetch").as_secs_f64(), c.limiter().wait_time("search").as_secs_f64(), c.limiter().wait_time("exchange").as_secs_f64());
}

#[test]
#[ignore]
fn d_browser_hits() {
    println!("\n== hits of a browser on the same address: N searches spread over 280 s, then price searches ==\nN | searches sent before the limiter holds | limiter wait then s | what the site's windows ask s");
    for n in [10usize, 20, 26] {
        let (clock, w) = wire(1, ms(250));
        let c = trade(&clock, &w);
        for _ in 0..n { w.books.lock().unwrap().count("/search/", clock.now()); clock.go(ms(280_000 / n as u64)); }
        let mut sent = 0;
        let Body::Search(b) = query() else { unreachable!() };
        while c.search("Standard", &b).is_ok() && sent < 60 { sent += 1; clock.go(s(5)); }
        let now = clock.now();
        let hits: Vec<Duration> = w.books.lock().unwrap().hits["trade-search-request-limit"].iter().copied().collect();
        // With the limiter's own margins: one hit and one second.
        let need = SEARCH.iter().map(|r| { let k = r.0 as usize - 1; let live: Vec<_> = hits.iter().filter(|t| **t + s(r.1 + 1) > now).collect(); if live.len() >= k { *live[live.len() - k] + s(r.1 + 1) - now } else { Duration::ZERO } }).max().unwrap();
        println!("{n} | {sent} | {:.1} | {:.1}", c.limiter().wait_time("search").as_secs_f64(), need.as_secs_f64());
    }
}

// ---- real time, real sockets ----

struct Site { base: String, asked: Arc<AtomicU64>, books: Arc<Mutex<Books>> }
fn site(delay: Duration, bytes_per_s: usize) -> Site {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (asked, books, start) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(Books::default())), Instant::now());
    let (a, b) = (asked.clone(), books.clone());
    std::thread::spawn(move || for mut c in l.incoming().flatten() {
        let (a, b) = (a.clone(), b.clone());
        std::thread::spawn(move || loop {
            let (mut req, mut buf) = (Vec::new(), [0u8; 65536]);
            let head = loop {
                match c.read(&mut buf) { Ok(0) | Err(_) => return, Ok(n) => req.extend_from_slice(&buf[..n]) }
                if let Some(p) = req.windows(4).position(|w| w == b"\r\n\r\n") { break p + 4 }
            };
            let text = String::from_utf8_lossy(&req[..head]).to_lowercase();
            let len: usize = text.lines().find_map(|l| l.strip_prefix("content-length: ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
            while req.len() < head + len { match c.read(&mut buf) { Ok(0) | Err(_) => return, Ok(n) => req.extend_from_slice(&buf[..n]) } }
            let url = String::from_utf8_lossy(&req[..head]).split(' ').nth(1).unwrap().to_owned();
            a.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(delay);
            let (status, headers) = b.lock().unwrap().count(&url, start.elapsed());
            let body = match url.rsplit_once("/data/") {
                Some((_, kind)) => std::fs::read_to_string(format!("{}/../../{}", env!("CARGO_MANIFEST_DIR"), if kind == "filters" { "crates/sextant-core/testdata/trade_data_filters.json".to_owned() } else { format!("testdata/api/trade_data_{kind}.json") })).unwrap(),
                None => body_for(&url, 1),
            };
            let mut out = format!("HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n", body.len());
            for (k, v) in headers { out += &format!("{k}: {v}\r\n"); }
            out += "\r\n";
            if c.write_all(out.as_bytes()).is_err() { return }
            for part in body.as_bytes().chunks(65536) { if c.write_all(part).is_err() { return } std::thread::sleep(Duration::from_secs_f64(part.len() as f64 / bytes_per_s as f64)); }
        });
    });
    Site { base, asked, books }
}
fn real(site: &Site) -> TradeClient {
    let l = RateLimiter::new(LimiterConfig::default());
    l.seed_trade_defaults();
    let cfg = ClientConfig { base_url: site.base.clone(), ..Default::default() };
    TradeClient::with_parts(Game::Poe1, cfg, Arc::new(UreqTransport::without_redirects(None, s(20)).unwrap()), Arc::new(l))
}

#[test]
#[ignore]
fn e_same_item_again() {
    let web = site(ms(250), 2_000_000);
    let c = real(&web);
    let mut out = String::from("\n== the same item checked again (real sockets, 250 ms per answer) ==\n");
    for run in 1..=4 {
        let (n, t) = (web.asked.load(Ordering::Relaxed), Instant::now());
        let f = run_search(&c, "Standard", &query(), 20).unwrap();
        out += &format!("check {run}: {} requests, {:.0} ms, {} listings\n", web.asked.load(Ordering::Relaxed) - n, t.elapsed().as_secs_f64() * 1e3, f.listings.len());
    }
    println!("{out}");
}

#[test]
#[ignore]
fn f_market_test() {
    let web = site(ms(250), 2_000_000);
    let c = real(&web);
    run_search(&c, "Standard", &query(), 20).unwrap();
    let alive = Arc::new(());
    let weak = Arc::downgrade(&alive);
    let t = Instant::now();
    let mut done = vec![];
    for _ in 0..5 {
        if !super::value::wait_for_room(&c, &weak) { break }
        run_search(&c, "Standard", &query(), 10).unwrap();
        done.push(format!("{:.1}", t.elapsed().as_secs_f64()));
    }
    println!("\n== market test of 5 rows after a check: rows done at s {done:?}; refused {}", web.books.lock().unwrap().refused);
}

#[test]
#[ignore]
fn g_day_old_lists() {
    // What Sources for Live (sextant mcp) does before its first answer, against what the overlay does.
    let run = |saved_first: bool| {
        let web = site(ms(250), 2_000_000);
        let c = real(&web);
        let dir = std::path::PathBuf::from(format!("{}/../../target/wait-bench-{}-{saved_first}", env!("CARGO_MANIFEST_DIR"), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for k in ["stats", "items", "static", "filters"] {
            let to = dir.join(format!("poe1_{k}.json"));
            std::fs::copy(format!("{}/../../{}", env!("CARGO_MANIFEST_DIR"), if k == "filters" { "crates/sextant-core/testdata/trade_data_filters.json".to_owned() } else { format!("testdata/api/trade_data_{k}.json") }), &to).unwrap();
            std::fs::File::options().write(true).open(&to).unwrap().set_modified(std::time::SystemTime::now() - s(2 * 86400)).unwrap();
        }
        let cache = DataCache::new(&dir);
        let t = Instant::now();
        let mut ready = None;
        if saved_first {
            cache.game_data(&c, true, |_| ready = Some(t.elapsed())).unwrap();
        } else {
            let d: Vec<_> = [DataKind::Stats, DataKind::Items, DataKind::Static].iter().map(|k| cache.trade_data(&c, *k).unwrap().body).collect();
            sextant_core::GameData::from_json(Game::Poe1, &d[0], &d[1], &d[2]).unwrap();
            ready = Some(t.elapsed());
            cache.trade_data(&c, DataKind::Filters).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
        format!("tables ready {:.2} s, everything {:.2} s, {} requests", ready.unwrap().as_secs_f64(), t.elapsed().as_secs_f64(), web.asked.load(Ordering::Relaxed))
    };
    let (mcp, overlay) = std::thread::scope(|sc| { let a = sc.spawn(|| run(false)); let b = sc.spawn(|| run(true)); (a.join().unwrap(), b.join().unwrap()) });
    println!("\n== first MCP call with lists two days old, 250 ms, 2 MB/s ==\nmcp today: {mcp}\noverlay's way: {overlay}");
}

#[test]
#[ignore]
fn h_live_burst() {
    // `live::run`'s handler: a message is a batch, and batches are 3 s apart.
    let web = site(ms(250), 2_000_000);
    let c = real(&web);
    let ids: Vec<String> = (0..12).map(|i| format!("id{i}")).collect();
    let t = Instant::now();
    let mut last: Option<Instant> = None;
    for id in &ids {
        if let Some(at) = last { std::thread::sleep(s(3).saturating_sub(at.elapsed())); }
        c.fetch(std::slice::from_ref(id), "q").unwrap();
        last = Some(Instant::now());
    }
    let (one, n) = (t.elapsed(), web.asked.load(Ordering::Relaxed));
    let t = Instant::now();
    c.fetch(&ids[..10], "q").unwrap();
    std::thread::sleep(s(3) - ms(1));
    c.fetch(&ids[10..], "q").unwrap();
    println!("\n== live search, 12 messages of one listing at once ==\ntoday {n} requests, last shown after {:.1} s; queued ids joined: 2 requests, {:.1} s", one.as_secs_f64(), t.elapsed().as_secs_f64());
}

#[test]
#[ignore]
fn i_mcp_tables() {
    use super::mcp_tools::{Live, Sources};
    // `before` is what `Live` did: every list downloaded first, then the filters.
    let run = |before: bool, delay: Duration| {
        let web = site(delay, 2_000_000);
        let c = real(&web);
        let dir = std::path::PathBuf::from(format!("{}/wait-bench-mcp-{}-{before}-{}", std::env::var("TMPDIR").unwrap(), std::process::id(), delay.as_secs()));
        std::fs::create_dir_all(&dir).unwrap();
        for k in ["stats", "items", "static", "filters"] {
            let to = dir.join(format!("poe1_{k}.json"));
            std::fs::copy(format!("{}/../../{}", env!("CARGO_MANIFEST_DIR"), if k == "filters" { "crates/sextant-core/testdata/trade_data_filters.json".to_owned() } else { format!("testdata/api/trade_data_{k}.json") }), &to).unwrap();
            std::fs::File::options().write(true).open(&to).unwrap().set_modified(std::time::SystemTime::now() - s(2 * 86400)).unwrap();
        }
        let t = Instant::now();
        let (tables, all);
        if before {
            let cache = DataCache::new(&dir);
            let d: Vec<_> = [DataKind::Stats, DataKind::Items, DataKind::Static].iter().map(|k| cache.trade_data(&c, *k).unwrap().body).collect();
            sextant_core::GameData::from_json(Game::Poe1, &d[0], &d[1], &d[2]).unwrap();
            tables = t.elapsed();
            sextant_core::FilterSchema::from_json(Game::Poe1, &cache.trade_data(&c, DataKind::Filters).unwrap().body).unwrap();
            all = t.elapsed();
        } else {
            let live = Live::at(c, &dir);
            live.trade_data(Game::Poe1).unwrap();
            tables = t.elapsed();
            live.filters(Game::Poe1).unwrap();
            all = t.elapsed();
            if delay < s(10) { std::thread::sleep(s(9)); }
        }
        std::fs::remove_dir_all(&dir).unwrap();
        format!("tables {:.3} s, price check can search {:.3} s, {} requests in all", tables.as_secs_f64(), all.as_secs_f64(), web.asked.load(Ordering::Relaxed))
    };
    let out: Vec<String> = std::thread::scope(|sc| {
        let jobs: Vec<_> = [(true, ms(250)), (false, ms(250)), (true, s(600)), (false, s(600))].into_iter().map(|(b, d)| (b, d, sc.spawn(move || run(b, d)))).collect();
        jobs.into_iter().map(|(b, d, j)| format!("{} {}: {}", if d > s(10) { "site never answers" } else { "250 ms, 2 MB/s" }, if b { "before" } else { "after" }, j.join().unwrap())).collect()
    });
    println!("\n== sextant mcp, first call with lists two days old ==\n{}", out.join("\n"));
}

#[test]
#[ignore]
fn j_exchange_hold() {
    // Price checks at the player's pace until a limit holds the next one, then a bulk search.
    println!("\n== bulk search right after item searches were held ==\nseconds between checks | checks before the hold | item hold s = bulk wait today | bulk wait by its own limits");
    for pace in [2, 5, 10, 12, 20] {
        let (clock, w) = wire(1, ms(250));
        let c = trade(&clock, &w);
        let mut n = 0;
        let hold = loop {
            match run_search(&c, "Standard", &query(), 20) {
                Ok(Found { fetch_error: None, .. }) if n < 200 => n += 1,
                Ok(f) => break f.fetch_error.and_then(|e| e.retry_after()).unwrap_or_default(),
                Err(e) => break e.retry_after().unwrap(),
            }
            clock.go(s(pace));
        };
        let bulk = super::price::own_wait(c.limiter(), &Body::Exchange(serde_json::json!({})));
        println!("{pace} | {n} | {:.1} | {:.1}", hold.as_secs_f64(), bulk.as_secs_f64());
    }
}

/// A generator good enough to scatter a browser's requests.
struct Dice(u64);
impl Dice { fn below(&mut self, n: u64) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 % n } }

/// A player with the trade site open in a browser: `browse` hits over the 280 s before, at
/// random times, then price checks every `pace` s for 5 minutes while the browser goes on at `later` hits a minute.
/// Checks shown, s they were held in all, longest hold, refusals of our own requests.
fn beside_browser(seed: u64, searches: usize, fetches: usize, pace: u64, later: u64) -> (usize, f64, f64, usize) {
    let (clock, w) = wire(1, ms(250));
    let c = trade(&clock, &w);
    let mut dice = Dice(seed * 7919 + 1);
    let mut plan: Vec<(Duration, &str)> = (0..searches + fetches).map(|i| (ms(dice.below(280_000)), if i < searches { "/search/" } else { "/fetch/" })).collect();
    plan.extend((0..later * 10).map(|i| (ms(280_000 + dice.below(600_000)), if i % 4 == 0 { "/search/" } else { "/fetch/" })));
    plan.sort();
    let mut plan = plan.into_iter().peekable();
    let mut browse = |until: Duration| while let Some((t, url)) = plan.next_if(|p| p.0 <= until) { w.books.lock().unwrap().count(url, t); };
    clock.go(s(280));
    browse(clock.now());
    let mut refused = 0;
    let ours = |e: &NetError| usize::from(matches!(e, NetError::RateLimited { local: false, .. }));
    let (mut done, mut total, mut longest) = (0, 0.0f64, 0.0f64);
    let end = clock.now() + s(300);
    while clock.now() < end {
        browse(clock.now());
        let begin = clock.now();
        loop {
            let hold = c.limiter().wait_time("search").max(c.limiter().wait_time("fetch"));
            clock.go(hold);
            browse(clock.now());
            match run_search(&c, "Standard", &query(), 20) {
                Ok(Found { fetch_error: None, .. }) => break,
                Ok(f) => refused += f.fetch_error.as_ref().map_or(0, ours),
                Err(e) => refused += ours(&e),
            }
            if clock.now() > end + s(3600) { break }
        }
        let held = (clock.now() - begin).as_secs_f64() - 0.75;
        (done, total, longest) = (done + 1, total + held.max(0.0), longest.max(held));
        clock.go(s(pace));
    }
    (done, total, longest, refused)
}

#[test]
#[ignore]
fn k_reconcile() {
    use sextant_net::ratelimit::RECONCILE;
    println!("\n== price checks for 5 min beside a browser, 200 random runs each ==\nbrowser searches, listing pages before; hits/min after; s between checks | mode | checks done (mean) | held in all s (median, mean) | longest hold s (median, worst) | runs held > 30 s | site refusals");
    for (searches, fetches, later, pace) in [(4, 40, 0, 10), (4, 20, 0, 10), (10, 10, 0, 6), (20, 20, 0, 10), (26, 10, 0, 10), (4, 30, 4, 10), (8, 45, 2, 5)] {
        for on in [false, true] {
            RECONCILE.store(on, Ordering::SeqCst);
            let runs: Vec<_> = (1..=200).map(|seed| beside_browser(seed, searches, fetches, pace, later)).collect();
            let sorted = |f: &dyn Fn(&(usize, f64, f64, usize)) -> f64| { let mut v: Vec<f64> = runs.iter().map(f).collect(); v.sort_by(f64::total_cmp); v };
            let (t, l) = (sorted(&|r| r.1), sorted(&|r| r.2));
            println!("{searches}, {fetches}; {later}; {pace} | {} | {:.1} | {:.1}, {:.1} | {:.1}, {:.1} | {} | {}", if on { "after " } else { "before" }, runs.iter().map(|r| r.0).sum::<usize>() as f64 / 200.0, t[100], t.iter().sum::<f64>() / 200.0, l[100], l[199], l.iter().filter(|x| **x > 30.0).count(), runs.iter().map(|r| r.3).sum::<usize>());
        }
    }
    RECONCILE.store(true, Ordering::SeqCst);
}
