//! Time from the start of a price load until estimates are possible, against bench-net/mock.mjs.
//! `pricebench <port> <same|new|dead|refused|mem-same|mem-new> <n>`
use sextant_net::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
fn ms(s: Instant) -> f64 { s.elapsed().as_secs_f64() * 1e3 }
fn show(name: &str, mut v: Vec<f64>) { v.sort_by(f64::total_cmp); println!("{name}: n={} median {:.1} ms (min {:.1}, max {:.1})", v.len(), v[v.len() / 2], v[0], v[v.len() - 1]); }
fn hwm() -> u64 { std::fs::read_to_string("/proc/self/status").unwrap().lines().find_map(|l| l.strip_prefix("VmHWM:")?.trim().strip_suffix(" kB")?.parse().ok()).unwrap() }

/// One load as `Engine::refresh_prices` does it: until the first prices, until the last.
fn load(c: &NinjaClient, cache: &DataCache, g: Game, league: &str) -> (f64, f64, bool) {
    let s = Instant::now();
    let first = std::cell::Cell::new(None);
    let seen = std::cell::RefCell::new(None); // held as the engine does, for the memory runs
    let (i, e) = c.price_index_kept_first(cache, g, league, |k| { first.set(Some(ms(s))); *seen.borrow_mut() = Some(k); }).unwrap();
    let t = ms(s); drop(i); (first.get().unwrap_or(t), t, e.is_some())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (port, what, n): (u16, &str, usize) = (a[1].parse().unwrap(), &a[2], a[3].parse().unwrap());
    let who = std::env::var("WHO").unwrap_or_default();
    for (f, g, league) in [("ninja_poe1_Covens", Game::Poe1, "Covens"), ("ninja_poe2_Conquerors_of_Wraeclast", Game::Poe2, "Conquerors of Wraeclast")] {
        if std::env::var("GAME").is_ok_and(|x| x != g.short()) { continue }
        let home = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".cache/sextant");
        let old = {
            let mut idx = PriceIndex::from_json(&std::fs::read_to_string(home.join(format!("{f}.json"))).unwrap()).unwrap();
            idx.tag = if what.ends_with("new") { "\"other\"" } else { "\"same\"" }.into();
            idx.fetched_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() - 7200;
            idx.to_json().unwrap()
        };
        let one = || {
            let d = tempfile::tempdir_in("target").unwrap();
            let cache = DataCache::for_prices(d.path());
            cache.write(&format!("ninja_{}_{league}", g.short()), &old).unwrap();
            // A start has no open connection yet. Without TLS in the way the shipped transport is used.
            let c = if matches!(what, "dead" | "refused") { NinjaClient::new(&ClientConfig::default()).unwrap() } else { NinjaClient::with_transport(T::new(port, None, None), "") };
            load(&c, &cache, g, league)
        };
        if let Some(kind) = what.strip_prefix("mem-") {
            let before = hwm(); let r = one();
            println!("{who} {} {kind}: peak {} MB, of it before the load {} MB ({:.0} ms)", g.short(), hwm() / 1024, before / 1024, r.1);
            continue;
        }
        let r: Vec<_> = if what == "dead" { std::thread::scope(|s| (0..n).map(|i| { let one = &one; s.spawn(move || { std::thread::sleep(Duration::from_millis(400 * i as u64)); one() }) }).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect()) } else { (0..n).map(|_| one()).collect() };
        assert!(r.iter().all(|x| x.2 == matches!(what, "dead" | "refused")));
        show(&format!("{who} {} {what} first prices", g.short()), r.iter().map(|x| x.0).collect());
        show(&format!("{who} {} {what} refreshed  ", g.short()), r.iter().map(|x| x.1).collect());
    }
}
