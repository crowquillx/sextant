//! Hunter's benchmark against bench-net/mock.mjs. `netbench <port> <scenario> <n>`
use sextant_net::*;
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant, SystemTime};

/// UreqTransport's settings, but every https host leads to the mock and its certificate is accepted.
struct T { agent: ureq::Agent, port: u16 }
impl T {
    fn new(port: u16, idle: Option<u64>, per_host: Option<usize>) -> Arc<T> {
        let mut b = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(20))).max_redirects(0).proxy(None)
            .tls_config(ureq::tls::TlsConfig::builder().disable_verification(true).build());
        if let Some(s) = idle { b = b.max_idle_age(Duration::from_secs(s)); }
        if let Some(n) = per_host { b = b.max_idle_connections_per_host(n).max_idle_connections(n.max(10)); }
        Arc::new(T { agent: b.build().into(), port })
    }
    fn go(&self, r: &HttpRequest, max: u64) -> Result<HttpBytes, NetError> {
        let path = r.url.splitn(4, '/').nth(3).unwrap_or("");
        let url = format!("https://127.0.0.1:{}/{path}", self.port);
        let off = |e: ureq::Error| NetError::Offline(e.to_string());
        let mut a = match r.method {
            Method::Get => { let mut b = self.agent.get(&url); for (k, v) in &r.headers { b = b.header(k, v); } b.call() }
            Method::Post => { let mut b = self.agent.post(&url); for (k, v) in &r.headers { b = b.header(k, v); } b.send(r.body.as_deref().unwrap_or("")) }
        }.map_err(off)?;
        let headers = a.headers().iter().map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
        let status = a.status().as_u16();
        Ok(HttpBytes { status, headers, body: a.body_mut().with_config().limit(max).read_to_vec().map_err(off)? })
    }
    fn ctl(&self, p: &str) -> String { String::from_utf8(self.go(&HttpRequest::get(format!("https://x/{p}")), 1 << 20).unwrap().body).unwrap() }
}
impl Transport for T {
    fn execute(&self, r: &HttpRequest) -> Result<HttpResponse, NetError> { self.go(r, 64 << 20).map(|b| HttpResponse { status: b.status, headers: b.headers, body: String::from_utf8_lossy(&b.body).into_owned() }) }
    fn execute_bytes(&self, r: &HttpRequest, m: u64) -> Result<HttpBytes, NetError> { self.go(r, m) }
}
fn limiter() -> Arc<RateLimiter> { let l = RateLimiter::new(LimiterConfig::default()); l.seed_trade_defaults(); Arc::new(l) }
fn client(g: Game, t: Arc<T>, l: Arc<RateLimiter>) -> TradeClient { TradeClient::with_parts(g, ClientConfig::default(), t, l) }
fn ms(s: Instant) -> f64 { s.elapsed().as_secs_f64() * 1e3 }
fn show(name: &str, mut v: Vec<f64>) { v.sort_by(f64::total_cmp); println!("{name}: n={} median {:.1} ms (min {:.1}, max {:.1})", v.len(), v[v.len() / 2], v[0], v[v.len() - 1]); }
fn home() -> std::path::PathBuf { std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/sextant") }
/// A cache folder with yesterday's copies of the PoE2 documents.
fn stale_dir(old: bool) -> tempfile::TempDir {
    let d = tempfile::tempdir_in("target").unwrap();
    if old { for k in ["stats", "items", "static", "filters"] {
        let p = d.path().join(format!("poe2_{k}.json"));
        std::fs::copy(home().join(format!("poe2_{k}.json")), &p).unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(SystemTime::now() - Duration::from_secs(25 * 3600)).unwrap();
    } }
    d
}
fn parse(b: &[Cached]) { sextant_core::GameData::from_json(Game::Poe2, &b[0].body, &b[1].body, &b[2].body).unwrap(); }
const DOCS: [DataKind; 3] = [DataKind::Stats, DataKind::Items, DataKind::Static];

/// Engine::run's order: league lists of both games, the league recheck, then load_data.
fn startup(port: u16, old: bool, leagues: bool) -> (f64, String) {
    let (t, l, d) = (T::new(port, None, None), limiter(), stale_dir(old));
    let cache = DataCache::new(d.path());
    let start = Instant::now();
    let out = std::thread::scope(|s| {
        if leagues { for g in [Game::Poe1, Game::Poe2, Game::Poe2] { let c = client(g, t.clone(), l.clone()); s.spawn(move || { let _ = c.leagues(); }); } std::thread::sleep(Duration::from_millis(1)); }
        let c = client(Game::Poe2, t.clone(), l.clone());
        let mut stale = 0; let mut got = Vec::new(); let mut err = String::new();
        for k in DOCS { match cache.trade_data(&c, k) { Ok(x) => { stale += u8::from(x.stale); got.push(x) } Err(e) => { err = e.to_string(); break } } }
        if got.len() == 3 { parse(&got); }
        (ms(start), format!("stale docs {stale} {err}"))
    });
    out
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (port, what, n): (u16, &str, usize) = (a[1].parse().unwrap(), &a[2], a[3].parse().unwrap());
    let icons: usize = std::env::var("ICONS").ok().and_then(|v| v.parse().ok()).unwrap_or(214);
    let ctl = (what != "dead").then(|| T::new(port, None, None));
    let reset = || { if let Some(c) = &ctl { c.ctl("__reset"); } };
    let stats = |n: usize| if let Some(c) = &ctl { println!("   server, {n} runs: {}", c.ctl("__stats")) };
    match what {
        "startup" | "startup-alone" | "startup-fresh" | "dead" => {
            reset();
            // Runs side by side: each has its own limiter, transport and folder.
            let r: Vec<_> = std::thread::scope(|s| (0..n).map(|_| s.spawn(|| startup(if what == "dead" { port + 1 } else { port }, what != "startup-fresh", what != "startup-alone"))).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect());
            println!("   {:?}", r.iter().map(|x| x.1.as_str()).collect::<Vec<_>>());
            show(what, r.into_iter().map(|x| x.0).collect()); stats(n);
        }
        "disk" => { let d = stale_dir(true); let c = DataCache::new(d.path());
            show("old copies from disk, parsed", (0..n).map(|_| { let s = Instant::now(); parse(&DOCS.map(|k| c.read(&format!("poe2_{}", k.as_str())).unwrap())); ms(s) }).collect()); }
        "check" => for count in [10usize, 20] { for warm in [false, true] {
            reset();
            let v = (0..n).map(|_| { let t = T::new(port, None, None); if warm { t.ctl("__stats"); }
                let c = client(Game::Poe2, t, limiter()); let ids: Vec<String> = (0..count).map(|i| format!("id{i}")).collect();
                let s = Instant::now(); let r = c.search("Test", &simple_search_body(None, None, true)).unwrap(); let f = c.fetch_many(&ids, &r.id); assert!(f.error.is_none(), "{:?}", f.error); ms(s) }).collect();
            show(&format!("price check, {count} listings, {}", if warm { "warm connection" } else { "new connection" }), v); stats(n);
        } },
        "idle" => { reset(); for idle in [None, Some(60)] { let t = T::new(port, idle, None); t.ctl("__stats"); std::thread::sleep(Duration::from_secs(16)); let s = Instant::now(); t.ctl("__stats"); println!("request 16 s after the last, max_idle_age {idle:?}: {:.1} ms", ms(s)); } }
        "icons" => for (width, hosts) in [(1usize, None), (4, Some(4)), (8, Some(8))] {
            reset();
            let v = (0..n).map(|_| { let d = tempfile::tempdir_in("target").unwrap(); let c = IconCache::with_transport(d.path(), T::new(port, None, hosts), "");
                let next = AtomicUsize::new(0); let s = Instant::now();
                std::thread::scope(|sc| for _ in 0..width { sc.spawn(|| loop { let i = next.fetch_add(1, Ordering::Relaxed); if i >= icons { break } c.get(&format!("https://web.poecdn.com/{i}.png")).unwrap(); }); }); ms(s) }).collect();
            show(&format!("{icons} icons, {width} at a time"), v); stats(n);
        },
        "prices" => for f in ["ninja_poe1_Covens", "ninja_poe2_Conquerors_of_Wraeclast"] {
            let (g, league) = if f.contains("poe1") { (Game::Poe1, "Covens") } else { (Game::Poe2, "Conquerors of Wraeclast") };
            let d = tempfile::tempdir_in("target").unwrap(); let cache = DataCache::for_prices(d.path());
            let body = std::fs::read_to_string(home().join(format!("{f}.json"))).unwrap();
            let mut idx = match PriceIndex::from_json(&body) { Ok(i) => i, Err(e) => { println!("{f}: {e}"); continue } };
            idx.tag = "\"a\"".into(); idx.fetched_at = 1; let old = idx.to_json().unwrap(); let key = format!("ninja_{}_{league}", g.short());
            let c = NinjaClient::with_transport(T::new(port, None, None), ""); reset();
            let times = Mutex::new(Vec::new());
            let v = (0..n).map(|_| { cache.write(&key, &old).unwrap(); let s = Instant::now(); let (i, e) = c.price_index_cached(&cache, g, league).unwrap(); assert!(e.is_none()); let t = ms(s); let s = Instant::now(); let _ = PriceIndex::from_json(&old).unwrap(); times.lock().unwrap().push(ms(s)); drop(i); t }).collect();
            show(&format!("{f}: {} bytes, {} entries, refresh answered 304", old.len(), idx.entries.len()), v); show("   of which reading the old copy", times.into_inner().unwrap()); stats(n);
        },
        "one" => { let t = T::new(port, None, None); t.ctl("__stats"); for path in ["__stats", "a.png", "api/trade2/fetch/x", "a.png"] { let v = (0..n).map(|_| { let s = Instant::now(); t.go(&HttpRequest::get(format!("https://x/{path}")), 1 << 24).unwrap(); ms(s) }).collect(); show(path, v); } }
        "deadprices" => { let d = tempfile::tempdir_in("target").unwrap(); let cache = DataCache::for_prices(d.path());
            let mut i = PriceIndex::from_json(&std::fs::read_to_string(home().join("ninja_poe2_Conquerors_of_Wraeclast.json")).unwrap()).unwrap(); i.fetched_at = 1; cache.write("ninja_poe2_Conquerors of Wraeclast", &i.to_json().unwrap()).unwrap();
            let c = NinjaClient::with_transport(T::new(port + 1, None, None), ""); let s = Instant::now(); let (i, e) = c.price_index_cached(&cache, Game::Poe2, "Conquerors of Wraeclast").unwrap(); println!("prices, nothing answers: {:.0} ms, stale {} ({})", ms(s), i.stale, e.is_some()); }
        "limiter" => { let d = tempfile::tempdir_in("target").unwrap(); for persist in [false, true] { let l = RateLimiter::new(LimiterConfig::default()); l.set_default_policy("e", "p", &[RateRule::new("Ip", 1000, 300, 1)]); if persist { l.persist(&d.path().join("r.json"), "trade"); }
            for _ in 0..50 { l.acquire("e").unwrap(); }
            show(&format!("limiter, one request, 50 hits held, kept in a file: {persist}"), (0..n).map(|_| { let s = Instant::now(); l.run("e", || Ok(())).unwrap(); ms(s) }).collect()); } }
        "overlap" => { let ids: Vec<String> = (0..20).map(|i| format!("id{i}")).collect();
            for (name, warm, both) in [("one after the other, 1 warm connection", 1, false), ("both fetches at once, 1 warm connection", 1, true), ("both fetches at once, 2 warm connections", 2, true)] {
                show(name, (0..n).map(|_| { let t = T::new(port, None, None); std::thread::scope(|s| for _ in 0..warm { s.spawn(|| t.ctl("__stats")); });
                    let c = client(Game::Poe2, t, limiter()); let s = Instant::now(); let r = c.search("Test", &simple_search_body(None, None, true)).unwrap();
                    if both { std::thread::scope(|sc| for b in ids.chunks(10) { let (c, r) = (&c, &r); sc.spawn(move || c.fetch(b, &r.id).unwrap()); }) } else { c.fetch_many(&ids, &r.id); } ms(s) }).collect()); } }
        "reorder" => show("documents first, league lists after", (0..n).map(|_| { let (t, l, d) = (T::new(port, None, None), limiter(), stale_dir(true)); let cache = DataCache::new(d.path()); let c = client(Game::Poe2, t, l); let s = Instant::now(); let got: Vec<_> = DOCS.iter().map(|k| cache.trade_data(&c, *k).unwrap()).collect(); parse(&got); let x = ms(s); let _ = c.leagues(); x }).collect()),
        _ => panic!("scenario?"),
    }
}
