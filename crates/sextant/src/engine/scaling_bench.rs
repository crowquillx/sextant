//! Growth benchmark: times each candidate at n, 4n, 16n and prints the growth exponent.
//! `cargo test --release -p sextant scaling_bench -- --ignored --nocapture --test-threads 1`

use std::hint::black_box;
use std::sync::atomic::Ordering;
use std::time::Instant;

use sextant_core::Game;
use sextant_core::build::parse_pob_xml;
use sextant_log::{CampaignProgress, CompletedTrade, LevelTracker, LogEvent, SessionTracker, Splits, TradeTracker, parse_line};
use sextant_net::merchant::{PROTO, Sale, SaleLog, parse_history};
use sextant_net::PriceIndex;

use super::sales::{SalesQuery, UtcOffset, sales_view};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(name)).unwrap()
}

/// CPU time of this thread in milliseconds: other work on the machine does not count.
fn cpu() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid timespec to write to.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

/// The median wall time of the last timing, in milliseconds: well over the CPU time, the core was shared or it waited for the disk.
static WALL: std::sync::Mutex<f64> = std::sync::Mutex::new(0.0);

/// Median, least and most CPU milliseconds of up to `most` runs (or 1.5 s of them).
fn time<T>(most: usize, mut f: impl FnMut() -> T) -> (f64, f64, f64) {
    let begun = Instant::now();
    let (mut t, mut wall) = (Vec::new(), Vec::new());
    while t.len() < most && (t.len() < 3 || begun.elapsed().as_secs_f64() < 1.5) {
        let (at, on) = (Instant::now(), cpu());
        let out = black_box(f());
        t.push(cpu() - on);
        wall.push(at.elapsed().as_secs_f64() * 1e3);
        drop(out);
    }
    wall.sort_by(f64::total_cmp);
    *WALL.lock().unwrap() = wall[wall.len() / 2];
    t.sort_by(f64::total_cmp);
    (t[t.len() / 2], t[0], t[t.len() - 1])
}

/// Prints `name` at each size, with the exponent between neighbours.
fn grow(name: &str, sizes: &[usize], mut run: impl FnMut(usize) -> (f64, f64, f64)) {
    let mut was: Option<(usize, f64)> = None;
    let mut line = format!("{name:<44}");
    for &n in sizes {
        let (mid, lo, hi) = run(n);
        let e = was.map(|(m, t)| format!(" e={:.2}", (mid / t).ln() / (n as f64 / m as f64).ln())).unwrap_or_default();
        line.push_str(&format!(" | n={n}: {mid:.3} ms cpu [{lo:.3}..{hi:.3}], wall {:.3}{e}", *WALL.lock().unwrap()));
        was = Some((n, mid));
    }
    println!("{line}");
}

const NOW: u64 = 1_796_200_000;

/// `n` merchant sales with full items, a sale every ten minutes, none pending.
fn sales(n: usize) -> Vec<Sale> {
    let page: Vec<Sale> = parse_history(&fixture("merchant/history_poe1_page1.json")).unwrap().into_iter().filter(|s| s.has_item).collect();
    (0..n)
        .map(|i| {
            let mut s = page[i % page.len()].clone();
            let id = format!("{:064x}", i as u128 * 0x9E37_79B9_7F4A_7C15);
            s.sold_at = NOW - 600 * i as u64;
            s.id = format!("{id}@{}", s.sold_at);
            s.item_id = Some(id);
            s.price_amount = 1.0 + (i % 40) as f64;
            s.game = Some(Game::Poe1);
            s.league = Some("Standard".into());
            s
        })
        .collect()
}

#[test]
#[ignore = "benchmark"]
fn bench_sales() {
    let sizes = [312, 1250, 5000];
    let rates = {
        let mut p = PriceIndex::new(Game::Poe1, "Standard");
        p.add_exchange_overview("Currency", &fixture("net/ninja_poe1_exchange_currency.json")).unwrap();
        p.rates
    };
    for proto in 0..3u8 {
        println!("-- sales, prototype {proto}");
        PROTO.store(proto, Ordering::Relaxed);
        if proto < 2 {
            grow("merge into an empty log", &sizes, |n| {
                let all = sales(n);
                let mut copies: Vec<_> = (0..12).map(|_| all.clone()).collect();
                time(12, || {
                    let mut log = SaleLog::new();
                    log.merge(copies.pop().unwrap());
                    log
                })
            });
            grow("merge 100 fresh into n", &sizes, |n| {
                let mut old = SaleLog::new();
                let mut all = sales(n);
                let fresh: Vec<Sale> = all.drain(..100).collect();
                old.merge(all);
                let mut copies: Vec<_> = (0..12).map(|_| (old.clone(), fresh.clone())).collect();
                time(12, || {
                    let (mut log, new) = copies.pop().unwrap();
                    log.merge(new);
                    log
                })
            });
            grow("SaleLog::from_json", &sizes, |n| {
                let mut log = SaleLog::new();
                log.merge(sales(n));
                let json = log.to_json().unwrap();
                time(15, || SaleLog::from_json(&json).unwrap())
            });
        }
        for (label, window, filter, offset) in [
            ("sales_view 7 days", 1, "", UtcOffset::Local),
            ("sales_view All", 3, "", UtcOffset::Local),
            ("sales_view All, filter 'life'", 3, "life", UtcOffset::Local),
            ("sales_view All, filter 'zzz'", 3, "zzz", UtcOffset::Local),
        ] {
            grow(label, &sizes, |n| {
                let mut log = SaleLog::new();
                log.merge(sales(n));
                let q = SalesQuery { game: Game::Poe1, league: "Standard", window, filter, now: NOW + 60, rates: Some(&rates), currency: "divine", utc_offset: offset };
                time(25, || sales_view(&log, &q))
            });
        }
    }
    PROTO.store(0, Ordering::Relaxed);
    grow("store the log (JSON + fsync)", &sizes, |n| {
        let mut log = SaleLog::new();
        log.merge(sales(n));
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-sales.json");
        let r = time(15, || crate::store::save_bytes(&path, log.to_json().unwrap().as_bytes(), true).unwrap());
        print!("[{} KB] ", std::fs::metadata(&path).unwrap().len() / 1024);
        std::fs::remove_file(&path).unwrap();
        r
    });
}

#[test]
#[ignore = "benchmark"]
fn sales_prototypes_agree() {
    let rates = {
        let mut p = PriceIndex::new(Game::Poe1, "Standard");
        p.add_exchange_overview("Currency", &fixture("net/ninja_poe1_exchange_currency.json")).unwrap();
        p.rates
    };
    // Sales of every shape: pending ones, their details arriving, repeats, shared seconds.
    let mut pool = sales(400);
    for (i, s) in pool.iter_mut().enumerate() {
        s.sold_at = NOW - 600 * (i as u64 / 3);
        s.price_amount = (i % 2) as f64 + 1.0;
        if i % 5 < 2 {
            s.has_item = false;
            s.item = None;
            s.item_id = (i % 5 == 1).then(|| "x".to_owned());
        }
        if i % 7 == 0 {
            s.id = format!("again{}", i % 21);
        }
    }
    let mut seed = 7u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let mut merges = 0;
    for _ in 0..300 {
        let (mut a, mut b) = (SaleLog::with_cap(150), SaleLog::with_cap(150));
        for _ in 0..4 {
            let batch: Vec<Sale> = (0..next(80)).map(|_| pool[next(pool.len())].clone()).collect();
            PROTO.store(0, Ordering::Relaxed);
            let x = a.merge_added(batch.clone());
            PROTO.store(1, Ordering::Relaxed);
            let y = b.merge_added(batch);
            assert_eq!((x, &a), (y, &b));
            merges += 1;
        }
        for (window, filter) in [(0, ""), (1, "life"), (3, ""), (3, "zzz")] {
            let q = SalesQuery { game: Game::Poe1, league: "Standard", window, filter, now: NOW + 60, rates: Some(&rates), currency: "divine", utc_offset: UtcOffset::Local };
            PROTO.store(0, Ordering::Relaxed);
            let x = sales_view(&a, &q);
            PROTO.store(2, Ordering::Relaxed);
            assert!(x == sales_view(&a, &q), "views differ");
        }
    }
    PROTO.store(0, Ordering::Relaxed);
    println!("{merges} merges and {} views equal", 300 * 4);
}

#[test]
#[ignore = "benchmark"]
fn bench_trends() {
    use super::extra::{trend_key, trends_view};
    use crate::ui::model::{TrendSort, TrendsQuery};
    // A copy of the real price cache: SEXTANT_BENCH_PRICES names it.
    let Ok(path) = std::env::var("SEXTANT_BENCH_PRICES") else { return println!("no price file") };
    let text = std::fs::read_to_string(path).unwrap();
    println!("{}", &text[..text.len().min(120)]);
    let whole = PriceIndex::from_json(&text).or_else(|_| {
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let inner = ["body", "index", "data"].iter().find_map(|k| v.get(k)).unwrap();
        PriceIndex::from_json(&inner.as_str().map(str::to_owned).unwrap_or_else(|| inner.to_string()))
    });
    let whole = whole.unwrap();
    let all = whole.entries.len();
    println!("entries {all}");
    // Every 16th, every 4th and every entry, currency kept whole (it is what the rest converts through).
    let cut = |n: usize| {
        let step = all / n;
        let mut p = whole.clone();
        let mut i = 0;
        p.entries.retain(|e| {
            i += 1;
            e.category == "Currency" || i % step == 0
        });
        p
    };
    let sizes = [all / 16, all / 4, all];
    let stars: Vec<String> = whole.entries.iter().step_by(all / 40).map(trend_key).collect();
    for (label, filter, sort, starred) in [
        ("trends first category", "", TrendSort::Worth, false),
        ("trends filter 'a'", "a", TrendSort::Worth, false),
        ("trends filter 'a' rising", "a", TrendSort::Rising, false),
        ("trends filter 'the' rising", "the", TrendSort::Rising, false),
        ("trends 40 stars", "", TrendSort::Worth, true),
    ] {
        grow(label, &sizes, |n| {
            let p = cut(n);
            let q = TrendsQuery { category: 0, filter: filter.into(), sort, starred };
            time(15, || trends_view(whole.game, &p, &q, &stars, 3))
        });
    }
    let json = whole.to_json().unwrap();
    grow("price index from_json", &[1], |_| time(8, || PriceIndex::from_json(&json).unwrap()));
}

#[test]
#[ignore = "benchmark"]
fn bench_stash() {
    use super::stash::tests::{prices_for_tests, reading_for_tests};
    use super::stash::{TabBook, ViewQuery, snapshot, stash_view};
    use crate::ui::model::StashFilter;
    let prices = prices_for_tests();
    // n items over n/100 tabs, names made distinct by tab so entries grow too.
    let reading = |n: usize| {
        let mut r = reading_for_tests(&[]);
        let (items, tabs) = (r.fetch.items.clone(), r.fetch.tabs.clone());
        let count = (n / 100).max(1);
        r.fetch.tabs = (0..count)
            .map(|t| {
                let mut tab = tabs[t % tabs.len()].clone();
                (tab.index, tab.id, tab.name) = (t as u32, format!("id{t}"), format!("Tab {t}"));
                tab
            })
            .collect();
        r.fetch.fetched = (0..count as u32).collect();
        r.fetch.requested = r.fetch.fetched.clone();
        r.fetch.items = (0..n)
            .map(|i| {
                let mut item = items[i % items.len()].clone();
                item.tab_index = (i % count) as u32;
                (item.x, item.y) = ((i / count % 24) as u32, (i / count / 24) as u32);
                item
            })
            .collect();
        r
    };
    let sizes = [1000, 4000, 16000];
    grow("stash snapshot (worker)", &sizes, |n| {
        let r = reading(n);
        time(10, || snapshot("Standard", &r, &prices))
    });
    grow("stash TabBook::from_fetch (worker)", &sizes, |n| {
        let r = reading(n);
        time(10, || TabBook::from_fetch("Standard", "A#1", &r.fetch, &prices, NOW))
    });
    for (label, text) in [("stash view, 400 readings", ""), ("stash view, 400 readings, filter", "tab or")] {
        grow(label, &sizes, |n| {
            let r = reading(n);
            let first = snapshot("Standard", &r, &prices);
            let all: Vec<_> = (0..400u64)
                .map(|i| {
                    let mut s = first.clone();
                    s.snap.taken_at = NOW - (400 - i) * 1800;
                    if i < 370 {
                        s.snap.items.clear();
                    }
                    s
                })
                .collect();
            let refs: Vec<&_> = all.iter().collect();
            print!("[{} entries] ", first.snap.items.len());
            let q = ViewQuery { filter: StashFilter { text: text.into(), ..StashFilter::default() }, compare: None };
            time(15, || stash_view(&refs, &q, NOW))
        });
    }
    grow("stash tab marks, items in the tab", &[36, 144, 576], |n| {
        let mut r = reading(n * 2);
        for i in &mut r.fetch.items {
            i.tab_index = 0;
        }
        r.fetch.items.truncate(n);
        let book = TabBook::from_fetch("Standard", "A#1", &r.fetch, &prices, NOW);
        time(50, || book.marks("Standard", 0, 0.0))
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_builds() {
    use super::build::{Library, build_view};
    let builds: Vec<_> = ["pob_real_cospri_coc_clusters_3_13", "pob_real_dual_saviour_3_13", "pob_real_occultist_vortex_3_13", "pob_real_perforate_berserker_clusters_3_13", "pob_real_toxic_rain_clusters_3_13"]
        .iter()
        .map(|n| parse_pob_xml(&fixture(&format!("builds/{n}.xml"))).unwrap())
        .collect();
    let library = |n: usize| {
        let mut l = Library::default();
        for i in 0..n {
            let mut b = builds[i % builds.len()].clone();
            b.name = format!("Build {i}");
            l.add(b, String::new());
        }
        l
    };
    let sizes = [10, 40, 160];
    grow("build library save (JSON + write)", &sizes, |n| {
        let l = library(n);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/bench-builds.json");
        let r = time(12, || crate::store::save(&path, &l, false).unwrap());
        print!("[{} KB] ", std::fs::metadata(&path).unwrap().len() / 1024);
        std::fs::remove_file(&path).unwrap();
        r
    });
    grow("fingerprint every build", &sizes, |n| {
        let l = library(n);
        time(20, || l.builds.iter().map(|b| b.build.fingerprint()).collect::<Vec<_>>())
    });
    grow("Library::matching, no match", &sizes, |n| {
        let l = library(n);
        let mut b = builds[0].clone();
        b.name = "other".into();
        time(20, || l.matching(&b, ""))
    });
    grow("build_view of the active build", &[1], |_| time(20, || build_view(&builds[0], None)));
}

/// A log of `maps` maps, each with a completed trade and some chat.
fn events(maps: usize) -> (Vec<LogEvent>, usize) {
    let mut lines = vec!["2026/12/07 00:00:00 1 a [INFO Client 1] Connecting to instance server at 1.2.3.4:6112".to_owned()];
    let mut at = 0u64;
    for m in 0..maps {
        let mut say = |text: String| {
            at += 9;
            let (d, s) = (at / 86_400, at % 86_400);
            lines.push(format!("2026/12/{:02} {:02}:{:02}:{:02} {at} a [INFO Client 1] {text}", 1 + d % 28, s / 3600, s / 60 % 60, s % 60));
        };
        say(format!("Generating level 83 area \"MapWorldsBeach\" with seed {}", m + 100));
        say(": You have entered Beach.".into());
        say(format!("@From Buyer_{m}: Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard (stash tab \"A\"; position: left 5, top 1)"));
        say("Generating level 60 area \"HideoutCelestial\" with seed 1".into());
        say(": You have entered Celestial Hideout.".into());
        say(format!(": Buyer_{m} has joined the area."));
        say(": Trade accepted.".into());
        say(format!(": Buyer_{m} has left the area."));
        for k in 0..12 {
            say(format!("#Someone{k}: selling some thing or other, whisper me please {m}"));
        }
    }
    let bytes = lines.iter().map(|l| l.len() + 1).sum();
    (lines.iter().filter_map(|l| parse_line(l, Game::Poe1)).collect(), bytes)
}

#[test]
#[ignore = "benchmark"]
fn bench_log() {
    use super::logwatch::{Book, Saved, Trackers, start_up};
    let sizes = [125, 500, 2000];
    let replay = |ev: &[LogEvent], history: Vec<CompletedTrade>| {
        let (mut session, mut level, mut splits, mut campaign, mut trades, mut book) =
            (SessionTracker::new(Game::Poe1), LevelTracker::new(Game::Poe1), Splits::new(Game::Poe1), CampaignProgress::new(Game::Poe1), TradeTracker::with_history(history), Book::default());
        start_up(&mut Trackers { session: &mut session, level: &mut level, splits: &mut splits, campaign: &mut campaign, trades: &mut trades, book: &mut book }, ev, false, false);
        (session, level, splits, trades, book)
    };
    grow("log start-up replay (maps in the backlog)", &sizes, |n| {
        let (ev, bytes) = events(n);
        print!("[{} KB, {} events] ", bytes / 1024, ev.len());
        time(5, || replay(&ev, Vec::new()))
    });
    grow("log start-up, same + as many old trades", &sizes, |n| {
        let (ev, _) = events(n);
        let old = replay(&ev, Vec::new()).3.history().to_vec();
        print!("[{} trades] ", old.len());
        time(5, || replay(&ev, old.iter().cloned().map(|mut t| { t.player.push('x'); t }).collect()))
    });
    grow("SessionTracker::summary (maps)", &sizes, |n| {
        let s = replay(&events(n).0, Vec::new()).0;
        time(100, || s.summary(None))
    });
    grow("session panel rows + CSV (maps)", &sizes, |n| {
        let s = replay(&events(n).0, Vec::new()).0;
        time(50, || (s.map_runs().iter().map(|r| super::session::map_row(r, 0)).collect::<Vec<_>>(), super::session::maps_csv(s.map_runs())))
    });
    grow("trade history CSV (trades)", &sizes, |n| {
        let t = replay(&events(n).0, Vec::new()).3;
        time(50, || sextant_log::to_csv(t.history()))
    });
    grow("log state save (maps)", &sizes, |n| {
        let (session, level, splits, trades, book) = replay(&events(n).0, Vec::new());
        time(20, || serde_json::to_vec(&Saved::of(None, &session, &level, &splits, &trades, &book)).unwrap())
    });
    grow("feed one map's lines after n maps", &sizes, |n| {
        let (ev, _) = events(n + 1);
        let mut s = SessionTracker::new(Game::Poe1);
        let split = ev.len() * n / (n + 1);
        ev[..split].iter().for_each(|e| s.feed(e));
        time(30, || {
            let mut s = s.clone();
            ev[split..].iter().for_each(|e| s.feed(e));
            s
        })
    });
}

#[test]
#[ignore = "benchmark"]
fn bench_regex() {
    use sextant_core::mapregex::{build_regex_with, map_background, map_mods, search_limit};
    let Ok(path) = std::env::var("SEXTANT_BENCH_MODREF") else { return println!("no modref file") };
    let table = sextant_net::repoe::from_compact_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    let (mods, background) = (map_mods(&table), map_background(&table));
    println!("{} map mods, {} background lines", mods.len(), background.len());
    let top = mods.len();
    grow("map regex, mods chosen to avoid", &[top / 16, top / 4, top], |n| {
        let avoid: Vec<usize> = (0..n).map(|i| i * top / n).collect();
        time(8, || build_regex_with(&mods, &avoid, &[], search_limit(Game::Poe2), &background))
    });
}

/// What the engine thread does about the log while a player plays: the state file every 20 s, the
/// open panel's three log sections every second and on every log line, a clone per summary.
#[test]
#[ignore = "benchmark"]
fn bench_play() {
    use super::logwatch::{Book, Saved, Trackers, start_up};
    let (ev, _) = events(60);
    let (mut session, mut level, mut splits, mut campaign, mut trades, mut book) =
        (SessionTracker::new(Game::Poe1), LevelTracker::new(Game::Poe1), Splits::new(Game::Poe1), CampaignProgress::new(Game::Poe1), TradeTracker::new(), Book::default());
    start_up(&mut Trackers { session: &mut session, level: &mut level, splits: &mut splits, campaign: &mut campaign, trades: &mut trades, book: &mut book }, &ev, false, false);
    let with = |n: usize| TradeTracker::with_history(trades.history().iter().cycle().take(n).cloned().collect());
    let sizes = [0, 60, 500, 2000, 8000];
    // As it was: the whole tracker through JSON twice, to drop the history on the way.
    let value = |t: &TradeTracker| Saved { trades: super::logwatch::tracker_with_history(t, &[]).and_then(|t| serde_json::to_value(t).ok()), ..Saved::of(None, &session, &level, &splits, &TradeTracker::new(), &book) };
    let fast = |t: &TradeTracker| Saved::of(None, &session, &level, &splits, t, &book);
    grow("state file bytes built, today", &sizes, |n| { let t = with(n); time(30, || serde_json::to_vec(&value(&t)).unwrap()) });
    grow("state file bytes built, prototype", &sizes, |n| { let t = with(n); time(30, || serde_json::to_vec(&fast(&t)).unwrap()) });
    for n in sizes {
        let t = with(n);
        assert_eq!(serde_json::to_value(value(&t)).unwrap(), serde_json::to_value(fast(&t)).unwrap());
    }
    grow("history CSV, built + compared + cloned", &sizes, |n| {
        let t = with(n);
        let was = sextant_log::to_csv(t.history());
        time(50, || { let c = sextant_log::to_csv(t.history()); (c == was, c.clone()) })
    });
    let bytes = serde_json::to_vec(&value(&with(60))).unwrap();
    // The state directory is on a disk, not in memory: so is this.
    let dir = std::path::PathBuf::from(std::env::var("SEXTANT_BENCH_DIR").unwrap_or_else(|_| std::env::temp_dir().display().to_string()));
    for (name, sync) in [("write + fsync + rename", true), ("write + rename", false)] {
        let path = dir.join("bench-state.json");
        let mut wall: Vec<f64> = (0..60).map(|_| {
            let at = Instant::now();
            if sync { crate::store::save_bytes(&path, &bytes, false).unwrap() } else {
                let tmp = path.with_extension("tmp");
                std::fs::write(&tmp, &bytes).unwrap();
                std::fs::rename(&tmp, &path).unwrap();
            }
            at.elapsed().as_secs_f64() * 1e3
        }).collect();
        wall.sort_by(f64::total_cmp);
        println!("{name} ({} KB): median {:.2} ms, p90 {:.2}, worst {:.2} (wall)", bytes.len() / 1024, wall[30], wall[54], wall[59]);
    }
}
