//! Hunt benchmark: the real views in rune's headless runtime (no window, no GPU).
//! cargo test --release -p sextant ui_bench -- --ignored --nocapture --test-threads=1
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use rune::{Cx, El, Env, Runtime, TextEdit};

use super::model::*;
use super::panel::{PanelState, Tab};
use super::preview as mock;
use super::{hud, panel, tree};
use crate::bus::Bus;

thread_local! { static N: Cell<(u64, u64)> = const { Cell::new((0, 0)) }; }
struct Count;
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = N.try_with(|n| { let (a, b) = n.get(); n.set((a + 1, b + l.size() as u64)); });
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, s: usize) -> *mut u8 {
        let _ = N.try_with(|n| { let (a, b) = n.get(); n.set((a + 1, b + s as u64)); });
        unsafe { System.realloc(p, l, s) }
    }
}
#[global_allocator]
static A: Count = Count;

fn cpu() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e3 + t.tv_nsec as f64 / 1e6
}

/// Settles, then times `n` steps: `act` plus one 60 Hz frame. Prints ms of thread CPU.
fn run<S: 'static>(name: &str, s: S, view: fn(&S, &mut Cx<S>) -> El, size: (f32, f32), n: usize, mut act: impl FnMut(&mut Runtime<S>, usize)) {
    let t0 = cpu();
    let mut rt = Runtime::new(s, view, size, Env::new(true, 1.0));
    rt.frame(1.0 / 60.0);
    let first = cpu() - t0;
    for _ in 0..240 { if !rt.frame(1.0 / 60.0) { break; } }
    for i in 0..4 { act(&mut rt, i); rt.frame(1.0 / 60.0); }
    let c0 = rt.stats.commits;
    let (mut ms, mut acts, mut allocs) = (Vec::new(), Vec::new(), 0);
    for i in 0..n {
        let (a, t) = (N.get().0, cpu());
        act(&mut rt, i);
        let mid = cpu();
        rt.frame(1.0 / 60.0);
        let end = cpu();
        ms.push(end - t);
        acts.push(mid - t);
        allocs += N.get().0 - a;
    }
    let commits = rt.stats.commits - c0;
    ms.sort_by(f64::total_cmp);
    acts.sort_by(f64::total_cmp);
    println!("{name:<34} first {first:7.2}  p50 {:7.3}  p10 {:7.3}  p95 {:7.3}  max {:7.3}  act {:6.3}  commits/frame {:.2}  allocs {:>7}", ms[n / 2], ms[n / 10], ms[n * 95 / 100], ms[n - 1], acts[n / 2], commits as f64 / n as f64, allocs / n as u64);
}

/// A tree the size of the real one: clusters of six on a square lattice inside the real bounds.
fn big_tree(n: usize, art: bool) -> tree::TreeState {
    let src = mock::mock_tree();
    let proto: Vec<TreeNodeView> = src.view.nodes.iter().take(6).cloned().collect();
    let clusters = n / 6;
    let side = (clusters as f32).sqrt().ceil() as usize;
    let (mut nodes, mut edges) = (Vec::new(), Vec::new());
    let step = 24000.0 / side as f32;
    for c in 0..clusters {
        let at = [(c % side) as f32 * step - 12000.0, (c / side) as f32 * step - 12000.0];
        let taken = c % 27 == 0;
        for (j, p) in proto.iter().enumerate() {
            let a = j as f32 / 6.0 * std::f32::consts::TAU;
            let mut n = p.clone();
            n.pos = [at[0] + a.cos() * 200.0, at[1] + a.sin() * 200.0];
            n.taken = taken;
            n.id = (c * 6 + j) as u32 + 1;
            n.name = format!("{} {c}", p.name);
            n.art = art.then_some((0, [(j as u32) * 64, 0, 64, 64]));
            nodes.push(n);
            let arc = (0..=10).map(|t| { let g = a + t as f32 / 60.0 * std::f32::consts::TAU; [at[0] + g.cos() * 200.0, at[1] + g.sin() * 200.0] }).collect();
            // As many arcs as the real tree has (see `ui_bench_tree_split`); the rest are straight.
            let arc: Vec<[f32; 2]> = arc;
            let arc = if j * 100 < 6 * ARC_PERCENT { arc } else { vec![arc[0], arc[10]] };
            edges.push((arc, taken));
        }
    }
    if art { tree::put_art("bench-sheet", 1024, 64, vec![200; 1024 * 64 * 4]); }
    let mut v = (*src.view).clone();
    v.sheets = if art { vec!["bench-sheet".into()] } else { Vec::new() };
    v.lists[2].rows = (0..30).map(|i| TreeListRow { name: format!("Notable {i}"), detail: "20% increased Projectile Damage · +30 to Dexterity".into(), pos: Some([0.0; 2]), id: i, tone: Tone::Neutral }).collect();
    v.nodes = nodes;
    v.edges = edges;
    v.bounds = [-12200.0, -12200.0, 12200.0, 12200.0];
    let mut s = tree::TreeState::new(Bus::dead());
    s.set(v);
    s.list = 2;
    s
}

const ARC_PERCENT: usize = 50;
const SCREEN: (f32, f32) = (2560.0, 1440.0);
const PANEL: (f32, f32) = (448.0, 1000.0);

fn cam(mut s: tree::TreeState, zoom: f32) -> tree::TreeState { s.cam = [0.0, 0.0]; s.zoom = zoom; s }

fn mode(m: u32) { tree::PROTO.store(m, std::sync::atomic::Ordering::Relaxed); }

/// Shares of the real tree: how many of its connections are arcs, as `tree_view` lays them out.
fn real_shape() -> f32 {
    let v = mock::real_cluster_tree();
    let arcs = v.edges.iter().filter(|(p, _)| p.len() > 2).count();
    println!("real 3.13 trimmed: nodes {} edges {} arcs {arcs}", v.nodes.len(), v.edges.len());
    arcs as f32 / v.edges.len().max(1) as f32
}

fn trees(n: usize, modes: &[(u32, &str)], reps: usize) {
    for &(m, what) in modes {
        mode(m);
        for (label, zoom) in [("whole", 0.05f32), ("build", 0.10), ("mid", 0.16), ("close", 0.35)] {
            run(&format!("{what} {n} {label} hover"), cam(big_tree(n, true), zoom), tree::view, SCREEN, reps, |rt, i| rt.pointer_move(900.0 + (i % 100) as f32 * 7.0, 500.0 + (i % 37) as f32 * 9.0));
            run(&format!("{what} {n} {label} pan"), cam(big_tree(n, true), zoom), tree::view, SCREEN, reps, |rt, i| rt.update(|s, _| s.cam = [(i % 50) as f32 * 9.0, 0.0]));
            if label == "build" || label == "close" {
                // Along the empty strip between clusters' centres: no passive is ever under the pointer.
                run(&format!("{what} {n} {label} empty"), { let mut s = cam(big_tree(n, true), zoom); s.cam = [40000.0, 0.0]; s.cam = [0.0, 0.0]; s }, tree::view, SCREEN, reps, |rt, i| { let _ = i; rt.pointer_move(1500.0 + (i % 2) as f32 * 0.5, 703.0); });
            }
        }
        let mut s = cam(big_tree(n, true), 0.10);
        s.find = TextEdit::new("dexterity");
        s.list = 99;
        run(&format!("{what} {n} build search hover"), s, tree::view, SCREEN, reps, |rt, i| rt.pointer_move(900.0 + (i % 100) as f32 * 7.0, 500.0));
        let mut s = cam(big_tree(n, true), 0.10);
        s.list = 99;
        run(&format!("{what} {n} build search type"), s, tree::view, SCREEN, reps, |rt, i| rt.update(|s, _| s.find = TextEdit::new(["d", "de", "dex", "dext"][i % 4])));
    }
    mode(0);
}

fn view_only<S: 'static>(name: &str, n: usize, mut f: impl FnMut() -> S) {
    let mut ms = Vec::new();
    for _ in 0..n { let t = cpu(); std::hint::black_box(f()); ms.push(cpu() - t); }
    ms.sort_by(f64::total_cmp);
    println!("{name:<34} p50 {:7.4}", ms[n / 2]);
}

fn repeat<T: Clone>(v: &[T], n: usize) -> Vec<T> { v.iter().cycle().take(n).cloned().collect() }

fn panel_cases(name: &str, make: impl Fn() -> PanelState) {
    run(&format!("panel {name} push"), make(), panel::view, PANEL, 60, |rt, _| rt.update(|_, _| {}));
    run(&format!("panel {name} hover"), make(), panel::view, PANEL, 120, |rt, i| rt.pointer_move(200.0 + (i % 9) as f32, 300.0 + (i % 60) as f32 * 9.0));
    run(&format!("panel {name} scroll"), make(), panel::view, PANEL, 120, |rt, i| rt.wheel(200.0, 500.0, if i < 60 { -60.0 } else { 60.0 }));
}

const BASE: &[(u32, &str)] = &[(0, "base")];
const PARTS: &[(u32, &str)] = &[(1, "strokes"), (3, "strokes+lod"), (2, "lod")];
const CACHE: &[(u32, &str)] = &[(4, "memo"), (12, "memo+noop"), (31, "all")];

macro_rules! tree_bench { ($($name:ident $n:literal $m:expr;)*) => { $(#[test] #[ignore] fn $name() { super::theme::load_fonts(); trees($n, $m, 40); })* } }
tree_bench! {
    ui_bench_tree_base 3300 BASE;
    ui_bench_tree_parts 3300 PARTS;
    ui_bench_tree_cache 3300 CACHE;
    ui_bench_tree2_base 4900 BASE;
    ui_bench_tree2_all 4900 &[(31, "all")];
}

/// Where a zoomed-out frame goes: our `draw`, and nothing else of the frame.
#[test]
#[ignore]
fn ui_bench_tree_split() {
    super::theme::load_fonts();
    real_shape();
    for m in [0, 1, 3] { mode(m); let s = cam(big_tree(3300, true), 0.10); view_only(&format!("draw() mode {m}"), 40, || tree::bench_draw(&s)); }
    mode(0);
    let s = cam(big_tree(3300, true), 0.10);
    view_only("hit test", 200, || tree::bench_hit(&s));
}

#[test]
#[ignore]
fn ui_bench_hud() {
    super::theme::load_fonts();
    run("hud push same", mock::mock_hud(), hud::view, (320.0, 700.0), 200, |rt, _| rt.update(|_, _| {}));
    run("hud push clock", mock::mock_hud(), hud::view, (320.0, 700.0), 200, |rt, i| rt.update(|s, _| s.view.area_time = format!("03:{:02}", i % 60)));
    run("hud idle frame", mock::mock_hud(), hud::view, (320.0, 700.0), 200, |_, _| {});
}

#[test]
#[ignore]
fn ui_bench_panel() {
    super::theme::load_fonts();
    panel_cases("rare", mock::mock_panel_rare);
    let listings = |n: usize| move || { let mut s = mock::mock_panel_rare(); s.search.listings = repeat(&mock::mock_search_detailed().listings, n); s };
    panel_cases("rare 100 listings", listings(100));
    let stash = |n: usize| move || { let mut s = mock::mock_panel_rare(); s.tab = Tab::Stash; s.stash = mock::mock_stash(); s.stash.items = repeat(&s.stash.items, n); s };
    panel_cases("stash 150", stash(150));
    let sales = |n: usize| move || { let mut s = mock::mock_panel_rare(); s.tab = Tab::Sales; s.sales = mock::mock_sales(); let r = s.sales.rows.clone(); s.sales.rows = repeat(&r, n); for (i, r) in s.sales.rows.iter_mut().enumerate() { r.id = i.to_string(); } s };
    panel_cases("sales 150", sales(150));
}

#[test]
#[ignore]
fn ui_bench_logs() {
    super::theme::load_fonts();
    let base = |section: usize, tab: usize| { let mut s = mock::mock_panel_rare(); s.tab = Tab::Tools; s.tools_section = section; s.logs.session = mock::mock_session_panel(); s.logs.trades = mock::mock_trades_panel(); s.logs.session_tab = tab; s };
    for n in [30, 200, 1000] {
        panel_cases(&format!("maps {n}"), move || { let mut s = base(4, 1); s.logs.session.maps = repeat(&s.logs.session.maps, n); s });
    }
    panel_cases("feed 400", move || { let mut s = base(4, 3); s.logs.log_chatter = true; s.logs.session.feed_all = repeat(&s.logs.session.feed_all, 400); s });
    panel_cases("trades 300", move || { let mut s = base(5, 0); s.logs.trades.history = repeat(&s.logs.trades.history, 300); s });
}
