//! What waits for a weekly table (modifiers, or a language's names) that is past its age: the
//! table as today (downloaded first) against the saved copy, on a local server.
//!
//! `saved_tables <repo> <delay ms> <bytes/s on the wire> <ok|hang>`
//!
//! Documents are the repository's trimmed fixtures repeated up to the sizes `repoe.rs` states
//! (PoE1: 3.1 MB base items, 23.4 MB modifiers, 4.5 MB translations), sent gzipped; the server
//! takes as long as the stated wire sizes need (0.2, 1.6, 0.5 MB). Sizes of the small documents and of the
//! translated ones are assumed equal to their English originals'.
use flate2::{Compression, write::GzEncoder};
use sextant_core::locale::{Language, LocaleTable};
use sextant_net::locale::LocaleClient;
use sextant_net::repoe::RepoeClient;
use sextant_net::{ClientConfig, DataCache, Game};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime};

/// The process's CPU time so far, in ms (10 ms steps).
fn cpu() -> u64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap();
    let f: Vec<&str> = s.rsplit(')').next().unwrap().split_whitespace().collect();
    (f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()) * 10
}

/// Repeats a document's entries, told apart, until it is `size` bytes. `names`: number the names too.
fn grow(doc: &str, size: usize, names: bool) -> String {
    let times = size.div_ceil(doc.len()).max(1);
    let rename = |v: &Value, n: usize| {
        let mut v = v.clone();
        if names && n > 0 && let Some(name) = v.get("name").and_then(Value::as_str).map(|s| format!("{s} {}", tag(n))) {
            v["name"] = name.into();
        }
        v
    };
    match serde_json::from_str(doc).unwrap() {
        Value::Object(o) => Value::Object((0..times).flat_map(|n| o.iter().map(move |(k, v)| (if n == 0 { k.clone() } else { format!("{k}~{n}") }, v.clone())).map(move |(k, v)| (k, rename(&v, n)))).collect()).to_string(),
        Value::Array(a) => Value::Array((0..times).flat_map(|n| a.iter().map(move |v| {
            let mut v = v.clone();
            if n > 0 {
                v["ids"] = serde_json::json!([format!("{}~{n}", v["ids"])]);
                for lang in ["English", "Korean"] {
                    for t in v.get_mut(lang).and_then(Value::as_array_mut).into_iter().flatten() {
                        let s = format!("{} {}", t["string"].as_str().unwrap_or_default(), tag(n));
                        t["string"] = s.into();
                    }
                }
            }
            v
        })).collect()).to_string(),
        _ => unreachable!(),
    }
}
/// A number in letters: digits would be read as rolls.
fn tag(mut n: usize) -> String {
    let mut s = String::new();
    while n > 0 { s.push((b'a' + (n % 26) as u8) as char); n /= 26; }
    s
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (repo, delay, rate, hang) = (a[1].clone(), Duration::from_millis(a[2].parse().unwrap()), a[3].parse::<f64>().unwrap(), a[4] == "hang");
    let read = |p: &str| std::fs::read_to_string(format!("{repo}/testdata/{p}")).unwrap();
    const MB: usize = 1_000_000;
    let mut docs: HashMap<String, (Vec<u8>, f64)> = HashMap::new();
    let mut put = |url: &str, body: String, wire: f64| {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(body.as_bytes()).unwrap();
        docs.insert(url.into(), (gz.finish().unwrap(), wire * MB as f64));
    };
    put("/version.txt", "3.30.0.6".into(), 0.0);
    for (what, wire) in [("crafting_bench_options", 0.03), ("essences", 0.02), ("fossils", 0.02)] {
        put(&format!("/{what}.min.json"), read(&format!("reference/poe1_{what}.json")), wire);
    }
    put("/mods.min.json", grow(&read("reference/poe1_mods.json"), 23_400_000, false), 1.6);
    put("/m/base_items.min.json", grow(&read("reference/poe1_base_items.json"), 3_100_000, true), 0.2);
    put("/item_classes.min.json", read("locale/poe1_item_classes.json"), 0.01);
    for (dir, lang) in [("", "en"), ("/Korean", "ko")] {
        put(&format!("{dir}/base_items.min.json"), grow(&read(&format!("locale/poe1_base_items_{lang}.json")), 3_100_000, true), 0.2);
        put(&format!("{dir}/uniques.min.json"), grow(&read(&format!("locale/poe1_uniques_{lang}.json")), 400_000, true), 0.05);
    }
    // The same entries in both languages, though the texts differ in length.
    let en = read("locale/poe1_stat_translations_en.json");
    let ko = read("locale/poe1_stat_translations_ko.json");
    put("/stat_translations.min.json", grow(&en, 4_500_000, false), 0.5);
    put("/Korean/stat_translations.min.json", grow(&ko, 4_500_000 * ko.len() / en.len(), false), 0.5);

    let (docs, asked, sent) = (Arc::new(docs), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    {
        let (docs, asked, sent) = (docs.clone(), asked.clone(), sent.clone());
        std::thread::spawn(move || for mut s in l.incoming().flatten() {
            let (docs, asked, sent) = (docs.clone(), asked.clone(), sent.clone());
            std::thread::spawn(move || loop {
                let (mut req, mut b) = (Vec::new(), [0u8; 4096]);
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) { Ok(0) | Err(_) => return, Ok(n) => req.extend_from_slice(&b[..n]) }
                }
                let path = String::from_utf8_lossy(&req).split(' ').nth(1).unwrap().to_owned();
                asked.fetch_add(1, Relaxed);
                if hang { return std::thread::sleep(Duration::from_secs(600)); }
                let Some((body, wire)) = docs.get(&path) else { let _ = write!(s, "HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n"); continue };
                sent.fetch_add(*wire as usize, Relaxed);
                std::thread::sleep(delay + Duration::from_secs_f64(wire / rate));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", body.len());
                if s.write_all(body).is_err() { return }
            });
        });
    }

    let dir = tempfile::tempdir_in(std::env::var("TMPDIR").unwrap()).unwrap();
    let cache = DataCache::new(dir.path());
    let cfg = ClientConfig::default();
    let mods = RepoeClient::new(Game::Poe1, &cfg).unwrap();
    // The modifier table's own base items are the larger reference fixture; the languages' are theirs.
    let locale = LocaleClient::new(Game::Poe1, &cfg).unwrap().with_base_urls(&base, &base);
    let old = SystemTime::now() - Duration::from_secs(8 * 86_400);
    let age = |key: &str| std::fs::File::options().write(true).open(cache.path(key)).unwrap().set_modified(old).unwrap();

    // Saved copies, made straight from the documents.
    let text = |url: &str| { let mut s = String::new(); flate2::read::GzDecoder::new(&docs[url].0[..]).read_to_string(&mut s).unwrap(); s };
    let mut b = sextant_core::modref::ModTableBuilder::new(Game::Poe1);
    b.add_base_items(&text("/m/base_items.min.json")).unwrap();
    b.add_bench(&text("/crafting_bench_options.min.json")).unwrap();
    b.add_essences(&text("/essences.min.json")).unwrap();
    b.add_fossils(&text("/fossils.min.json")).unwrap();
    b.add_mods(&text("/mods.min.json")).unwrap();
    cache.write(&mods.table_key(), &b.finish().of_version(Some("3.30.0.6".into())).to_compact_json()).unwrap();
    let mut b = sextant_core::locale::LocaleTableBuilder::new(Game::Poe1, Language::Korean);
    b.add_classes(&text("/item_classes.min.json"), &text("/base_items.min.json")).unwrap();
    b.add_repoe_bases(&text("/base_items.min.json"), &text("/Korean/base_items.min.json")).unwrap();
    b.add_repoe_uniques(&text("/uniques.min.json"), &text("/Korean/uniques.min.json")).unwrap();
    b.add_repoe_stats(&text("/stat_translations.min.json"), &text("/Korean/stat_translations.min.json")).unwrap();
    let t: LocaleTable = b.finish().unwrap();
    cache.write(&locale.table_key(Language::Korean), &t.to_json()).unwrap();
    drop(t);
    let size = |key: &str| std::fs::metadata(cache.path(key)).unwrap().len() as f64 / 1e6;
    let (mk, lk) = (mods.table_key(), locale.table_key(Language::Korean));
    println!("tables on disk: modifiers {:.1} MB, Korean {:.1} MB", size(&mk), size(&lk));

    // Two servers in one: the modifier client asks under its own base-items path.
    let mods = mods.with_base_url(&base);
    let run = |what: &str, how: &str, job: &dyn Fn() -> String| {
        let (n, bytes, c, t) = (asked.load(Relaxed), sent.load(Relaxed), cpu(), Instant::now());
        let end = job();
        println!("{what:9} {how:6} usable after {:8.0} ms, cpu {:5} ms, {} requests, {:.2} MB | {end}", t.elapsed().as_secs_f64() * 1e3, cpu() - c, asked.load(Relaxed) - n, (sent.load(Relaxed) - bytes) as f64 / 1e6);
    };
    for _ in 0..if hang { 1 } else { 3 } {
        age(&mk);
        run("modifiers", "saved", &|| format!("stale {}", mods.saved_table(&cache).unwrap().stale));
        run("modifiers", "today", &|| mods.mod_table(&cache).map_or_else(|e| e.to_string(), |t| format!("stale {}", t.stale)));
        age(&lk);
        run("Korean", "saved", &|| format!("stale {}", locale.saved_table(&cache, Language::Korean).unwrap().stale));
        run("Korean", "today", &|| locale.table(&cache, Language::Korean).map_or_else(|e| e.to_string(), |t| format!("stale {}", t.stale)));
    }
}
