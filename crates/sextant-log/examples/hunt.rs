//! Hunt benchmark (not product code): `hunt <mode> <path> [n]`.
use sextant_log::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};
struct A;
static N: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
fn up(n: u64) {
    N.fetch_add(1, Relaxed);
    let l = LIVE.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(l, Relaxed);
}
unsafe impl GlobalAlloc for A {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { up(l.size() as u64); unsafe { System.alloc(l) } }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { up(l.size() as u64); unsafe { System.alloc_zeroed(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { LIVE.fetch_sub(l.size() as u64, Relaxed); unsafe { System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 { LIVE.fetch_sub(l.size() as u64, Relaxed); up(n as u64); unsafe { System.realloc(p, l, n) } }
}
#[global_allocator]
static G: A = A;
fn cpu() -> f64 {
    let s = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    s.split(' ').next().unwrap().parse::<f64>().unwrap() / 1e6
}
fn bench<T>(name: &str, n: usize, mut f: impl FnMut() -> T) {
    let (mut c, mut w) = (vec![], vec![]);
    let (mut allocs, mut peak) = (0, 0);
    for _ in 0..n {
        let (a0, l0) = (N.load(Relaxed), LIVE.load(Relaxed));
        PEAK.store(l0, Relaxed);
        let (c0, t) = (cpu(), Instant::now());
        let r = f();
        w.push(t.elapsed().as_secs_f64() * 1e3);
        c.push(cpu() - c0);
        allocs = N.load(Relaxed) - a0;
        peak = PEAK.load(Relaxed).saturating_sub(l0);
        drop(r);
    }
    c.sort_by(f64::total_cmp);
    w.sort_by(f64::total_cmp);
    println!("{name}: n={n} wall ms med {:.3} [{:.3}..{:.3}] cpu med {:.3} allocs {allocs} peak {:.2} MB", w[n / 2], w[0], w[n - 1], c[n / 2], peak as f64 / 1e6);
}
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(15);
    let p1 = Game::Poe1;
    match a[0].as_str() {
        "tail" => {
            println!("== {}", a[1]);
            let mut lines = vec![];
            bench("read 4MiB tail", n, || { lines = TailReader::new(&a[1], StartAt::LastBytes(4 << 20)).read_new().unwrap(); });
            let mut ev = vec![];
            bench("parse", n, || ev = lines.iter().filter_map(|l| parse_line(l, p1)).collect::<Vec<_>>());
            println!("lines {} events {}", lines.len(), ev.len());
            bench("replay session", n, || { let mut s = SessionTracker::new(p1); s.replay(&ev, ReplayScope::SinceLastLogin); s });
            bench("replay session All", n, || { let mut s = SessionTracker::new(p1); s.replay(&ev, ReplayScope::All); s });
            bench("replay level", n, || { let mut s = LevelTracker::new(p1); s.replay(&ev); s });
            bench("replay campaign", n, || { let mut s = CampaignProgress::new(p1); s.replay(&ev); s });
            bench("feed trades", n, || { let mut s = TradeTracker::new(); for e in &ev { s.feed_all(e); } s });
            bench("language scan read 512K", n, || TailReader::new(&a[1], StartAt::LastBytes(512 << 10)).read_new().unwrap());
        }
        "whole" => bench(&format!("whole read_new {}", a[1]), n, || TailReader::new(&a[1], StartAt::Beginning).read_new().unwrap().len()),
        "whole-parse" => bench(&format!("whole read+parse {}", a[1]), n, || read_events(&a[1], p1, StartAt::Beginning).unwrap().len()),
        "idle" => {
            let mut r = TailReader::new(&a[1], StartAt::End);
            r.read_new().unwrap();
            bench("idle poll x1000", n, || for _ in 0..1000 { r.read_new().unwrap(); });
        }
        "locate" => bench("locate x20", n, || for _ in 0..20 { std::hint::black_box(locate_logs_in(std::path::Path::new(&a[1]), &[])); }),
        // A log that turns up after its tailer started; status() is what the engine's tick calls.
        "late" => {
            let dst = format!("{}.late", a[1]);
            let _ = std::fs::remove_file(&dst);
            let (t, rx) = LogTailer::spawn_with(&dst, p1, TailerOptions { start: StartAt::LastBytes(4 << 20), ..Default::default() }).unwrap();
            std::thread::sleep(Duration::from_millis(700));
            std::fs::hard_link(&a[1], &dst).unwrap();
            let (t0, mut worst, mut msgs, mut first) = (Instant::now(), Duration::ZERO, 0u64, None);
            loop {
                let s = Instant::now();
                let st = t.status();
                worst = worst.max(s.elapsed());
                while let Ok(m) = rx.try_recv() {
                    if matches!(m, TailMessage::Event(_)) { msgs += 1; first.get_or_insert(t0.elapsed()); }
                }
                if msgs > 0 && msgs >= st.events { break; }
                std::thread::sleep(Duration::from_millis(1));
            }
            println!("late {}: events {msgs} first after {first:?} all after {:?}; worst status() block {worst:?}; peak heap {:.0} MB", a[1], t0.elapsed(), PEAK.load(Relaxed) as f64 / 1e6);
            drop(t);
            let _ = std::fs::remove_file(&dst);
        }
        // Live lines: write-to-event latency, and a burst.
        "live" => {
            use std::io::Write;
            let dst = format!("{}.live", a[1]);
            std::fs::write(&dst, "").unwrap();
            let (t, rx) = LogTailer::spawn(&dst, p1, TailerOptions { start: StartAt::LastBytes(4 << 20), ..Default::default() }).unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let mut f = std::fs::OpenOptions::new().append(true).open(&dst).unwrap();
            let line = b"2026/12/07 19:05:00 301000 cff945b9 [INFO Client 4242] : MyWitch (Elementalist) is now level 92\r\n";
            bench("live line write->event", 101, || { f.write_all(line).unwrap(); rx.recv().unwrap(); std::thread::sleep(Duration::from_millis(2)); });
            bench("burst 1000 lines, one write each", 11, || { for _ in 0..1000 { f.write_all(line).unwrap(); } for _ in 0..1000 { rx.recv().unwrap(); } });
            drop(t);
            let _ = std::fs::remove_file(&dst);
        }
        // Prototypes: memchr-style splitting, and parsing borrowed lines without a String each.
        "proto" => {
            use std::io::{BufRead, Read, Seek, SeekFrom};
            let tail = || {
                let mut f = std::fs::File::open(&a[1]).unwrap();
                let len = f.metadata().unwrap().len();
                f.seek(SeekFrom::Start(len.saturating_sub(4 << 20))).unwrap();
                std::io::BufReader::with_capacity(64 << 10, f.take(4 << 20))
            };
            bench("proto split only (Vec<String>)", n, || {
                let (mut r, mut buf, mut out) = (tail(), Vec::new(), Vec::new());
                while { buf.clear(); r.read_until(b'\n', &mut buf).unwrap() > 0 } {
                    let l = String::from_utf8_lossy(&buf);
                    out.push(l.trim_end_matches(['\r', '\n']).to_owned());
                }
                out
            });
            bench("proto split+parse streaming", n, || {
                let (mut r, mut buf, mut out) = (tail(), Vec::new(), Vec::new());
                while { buf.clear(); r.read_until(b'\n', &mut buf).unwrap() > 0 } {
                    let l = String::from_utf8_lossy(&buf);
                    out.extend(parse_line(&l, p1));
                }
                out
            });
            bench("today read+parse 4MiB", n, || read_events(&a[1], p1, StartAt::LastBytes(4 << 20)).unwrap());
        }
        m => panic!("{m}"),
    }
}
