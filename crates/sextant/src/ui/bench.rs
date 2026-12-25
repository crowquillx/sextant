//! Research only: CPU, allocations, views and shaping per event for every view.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use rune::{Cx, El, Env, Ime, Runtime, TextEdit};

use super::model::*;
use super::panel::{self, PanelState, Tab};
use super::preview::*;
use super::{grid, hud, settings, trades};
use crate::bus::Bus;

struct Count;
thread_local! { static N: Cell<(u64, u64)> = const { Cell::new((0, 0)) }; }
fn add(b: usize) { let _ = N.try_with(|n| { let (a, c) = n.get(); n.set((a + 1, c + b as u64)); }); }
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { add(l.size()); unsafe { System.alloc(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, s: usize) -> *mut u8 { add(s); unsafe { System.realloc(p, l, s) } }
}
#[global_allocator]
static A: Count = Count;

fn med(v: &mut [f64]) -> f64 { v.sort_by(f64::total_cmp); if v.is_empty() { 0.0 } else { v[v.len() / 2] } }
fn p95(v: &mut [f64]) -> f64 { v.sort_by(f64::total_cmp); if v.is_empty() { 0.0 } else { v[(v.len() - 1) * 95 / 100] } }

fn settle<S: 'static>(rt: &mut Runtime<S>) -> usize {
    let mut n = 0;
    while n < 240 && rt.frame(1.0 / 60.0) { n += 1; }
    n
}

/// `event` then the frame it causes; then on to rest, counting frames.
fn run<S: 'static>(name: &str, ev: &str, rt: &mut Runtime<S>, n: usize, mut event: impl FnMut(&mut Runtime<S>, usize)) {
    settle(rt);
    let (mut cpu, mut view, mut layout, mut text, mut paint, mut apply, mut al, mut kb, mut sh, mut cm, mut rb, mut fr) = (vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
    for i in 0..n {
        rune::take_frame_phases();
        let (c0, r0, s0, a0) = (rt.stats.commits, rt.stats.rebuilds, rt.text.shaped, N.get());
        let t = rune::thread_cpu_ns().unwrap_or(0.0);
        event(rt, i);
        let more = rt.frame(1.0 / 60.0);
        cpu.push((rune::thread_cpu_ns().unwrap_or(0.0) - t) / 1e6);
        let (a1, p, q) = (N.get(), rune::take_frame_phases(), rune::PHASES);
        view.push(p[q]); layout.push(p[q + 2]); text.push(p[q + 3]); paint.push(p[q + 4]); apply.push(p[q + 5]);
        al.push((a1.0 - a0.0) as f64); kb.push((a1.1 - a0.1) as f64 / 1024.0);
        sh.push((rt.text.shaped - s0) as f64);
        cm.push((rt.stats.commits - c0) as f64); rb.push((rt.stats.rebuilds - r0) as f64);
        fr.push(1.0 + if more { 1.0 + settle(rt) as f64 } else { 0.0 });
    }
    println!("{name:<20} {ev:<8} cpu {:>7.3} p95 {:>7.3} | view {:>6.3} layout {:>6.3} text {:>6.3} apply {:>6.3} paint {:>6.3} | allocs {:>7.0} kB {:>7.0} shaped {:>4.0} commits {:.0} rebuilds {:.0} frames {:>3.0} nodes {:>5} inst {:>5}",
        med(&mut cpu), p95(&mut cpu), med(&mut view), med(&mut layout), med(&mut text), med(&mut apply), med(&mut paint), med(&mut al), med(&mut kb), med(&mut sh), med(&mut cm), med(&mut rb), med(&mut fr), rt.stats.layout_nodes, rt.instances.len());
}

fn stretch<T: Clone>(v: &mut Vec<T>, n: usize, name: impl Fn(&mut T, usize)) {
    let base = v.clone();
    *v = (0..n).map(|i| { let mut t = base[i % base.len()].clone(); name(&mut t, i); t }).collect();
}

fn heavy(s: &mut PanelState) {
    let se = &mut s.logs.session;
    stretch(&mut se.feed, 200, |l, i| l.1 = format!("{} #{i}", l.1));
    stretch(&mut se.feed_all, 400, |l, i| l.1 = format!("{} #{i}", l.1));
    stretch(&mut se.maps, 120, |m, i| m.detail = format!("{} {i}", m.detail));
    stretch(&mut s.logs.trades.history, 300, |h, i| h[2] = format!("{} {i}", h[2]));
    s.logs.trades.history_total = 300;
    stretch(&mut s.stash.items, 150, |r, i| r.name = format!("{} {i}", r.name));
    stretch(&mut s.stash.tab_rows, 60, |r, i| r.name = format!("{} {i}", r.name));
    stretch(&mut s.trends.rows, 80, |r, i| { r.name = format!("{} {i}", r.name); r.key = r.name.clone(); });
    stretch(&mut s.sales.rows, 150, |r, i| { r.id = format!("s{i}"); r.item = format!("{} {i}", r.item); });
    let mods: Vec<String> = sextant_core::map_danger::map_mod_rules(sextant_core::Game::Poe1).iter().flat_map(|r| r.examples.clone()).collect();
    s.tools.regex.mods = mods.iter().cycle().take(180).enumerate().map(|(id, t)| RegexMod { id, text: format!("{t} {id}"), state: (id % 9 == 0) as u8, dangerous: id % 7 == 0, wanted: false }).collect();
    let all = sextant_core::sheets(sextant_core::Game::Poe1);
    let big = all.iter().max_by_key(|x| x.rows.len()).unwrap();
    s.tools.sheets = all.iter().map(|x| x.title.clone()).collect();
    s.tools.current = crate::engine::tools::sheet_view(big, None, false);
    s.tools.sheet_groups = crate::engine::tools::sheet_groups(all);
    s.tools.profile = crate::engine::tools::profile_view(sextant_core::Game::Poe1, "B", None, None, &[]);
}

fn full() -> PanelState {
    let mut s = mock_panel_rare();
    s.logs.session = mock_session_panel();
    s.logs.guide = mock_guide_panel();
    s.logs.trades = mock_trades_panel();
    s.stash = mock_stash();
    s.trends = mock_trends();
    s.sales = mock_sales();
    s.build = mock_build();
    s.modref = mock_modref();
    s.compare = mock_compare();
    s.adopt_tools(mock_tools());
    s.market = mock_search();
    s
}

fn view(s: &PanelState, cx: &mut Cx<PanelState>) -> El { panel::view(s, cx) }

fn panel_case(name: &str, big: bool, field: &str, set: fn(&mut PanelState)) {
    if let Ok(only) = std::env::var("CASE") && !only.split(',').any(|o| name.starts_with(o)) { return; }
    let mut s = full();
    if big { heavy(&mut s); }
    set(&mut s);
    let label = format!("{name}{}", if big { "+" } else { "" });
    let mut rt = Runtime::new(s, view, (448.0, 980.0), Env::new(true, 1.0));
    settle(&mut rt);
    let n = 40;
    run(&label, "same", &mut rt, n, |rt, _| rt.update(|_, _| {}));
    run(&label, "tick", &mut rt, n, |rt, i| rt.update(move |s, _| s.logs.session.area = format!("Mesa (level 83) · Map · 03:{:02}", i % 60)));
    run(&label, "hover", &mut rt, n, |rt, i| rt.pointer_move(200.0, 300.0 + (i * 26 % 600) as f32));
    run(&label, "scroll", &mut rt, n, |rt, i| rt.wheel(200.0, 500.0, if i < 20 { -40.0 } else { 40.0 }));
    if !field.is_empty() {
        rt.click(field);
        settle(&mut rt);
        run(&label, "type", &mut rt, 12, |rt, i| rt.ime(Ime::Commit(["a", "b"][i % 2].into())));
    }
}

#[test]
#[ignore]
fn frame_costs() {
    super::theme::load_fonts();
    for big in [false, true] {
        panel_case("price", big, "", |_| {});
        panel_case("inspect", big, "", |s| { s.tab = Tab::Inspect; s.modref_open = true; });
        panel_case("market", big, "market-query", |s| s.tab = Tab::Market);
        panel_case("trends", big, "trend-filter", |s| s.tab = Tab::Trends);
        panel_case("stash", big, "stash-filter", |s| s.tab = Tab::Stash);
        panel_case("sales", big, "sales-filter", |s| s.tab = Tab::Sales);
        panel_case("build-skills", big, "", |s| s.tab = Tab::Build);
        panel_case("build-gear", big, "", |s| { s.tab = Tab::Build; s.build_section = 1; });
        panel_case("build-stats", big, "", |s| { s.tab = Tab::Build; s.build_section = 3; });
        panel_case("regex", big, "regex-filter", |s| s.tab = Tab::Tools);
        panel_case("sheets", big, "sheet-search", |s| { s.tab = Tab::Tools; s.tools_section = 2; });
        panel_case("profile", big, "profile-filter", |s| { s.tab = Tab::Tools; s.tools_section = super::panel_tools::MAP_CHECK_SECTION; });
        panel_case("guide", big, "gem-filter", |s| { s.tab = Tab::Tools; s.tools_section = 3; });
        panel_case("ses-overview", big, "", |s| { s.tab = Tab::Tools; s.tools_section = 4; });
        panel_case("ses-maps", big, "", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session_tab = 1; });
        panel_case("ses-log", big, "", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session_tab = 3; });
        panel_case("ses-chat", big, "", |s| { s.tab = Tab::Tools; s.tools_section = 4; s.logs.session_tab = 3; s.logs.log_chatter = true; });
        panel_case("trade-log", big, "", |s| { s.tab = Tab::Tools; s.tools_section = 5; });
    }
    let env = || Env::new(true, 1.0);
    let mut rt = Runtime::new(mock_hud(), hud::view, (300.0, 600.0), env());
    run("hud", "same", &mut rt, 60, |rt, _| rt.update(|_, _| {}));
    run("hud", "tick", &mut rt, 60, |rt, i| rt.update(move |s, _| s.view.area_time = format!("03:{:02}", i % 60)));
    let mut rt = Runtime::new(mock_trades(), trades::view, (348.0, 900.0), env());
    run("trades", "same", &mut rt, 60, |rt, _| rt.update(|_, _| {}));
    run("trades", "hover", &mut rt, 60, |rt, i| rt.pointer_move(150.0, (i * 26 % 600) as f32));
    for (name, marks) in [("grid", 0), ("grid-quad-60", 60)] {
        let mut g = mock_grid();
        if marks > 0 { g.view.cells = 24; g.view.marks = (0..marks).map(|i| GridMark { cell: Some([i % 24 + 1, i / 24 + 1, 1, 1]), slot: None, text: format!("{i}"), strong: i < 10 }).collect(); }
        let mut rt = Runtime::new(g, grid::view, (1920.0, 1080.0), env());
        run(name, "same", &mut rt, 60, |rt, _| rt.update(|_, _| {}));
    }
    let mut rt = Runtime::new(hud::ToastState { text: "Rate limited".into(), tone: Tone::Warn, busy: false }, hud::toast_view, (420.0, 56.0), env());
    run("toast", "same", &mut rt, 60, |rt, _| rt.update(|_, _| {}));
    for (name, nav) in [("set-game", ""), ("set-general", "nav-General"), ("set-hotkeys", "nav-Hotkeys"), ("set-price", "nav-Price check"), ("set-trade", "nav-Trade"), ("set-widgets", "nav-Widgets"), ("set-system", "nav-System")] {
        let mut rt = Runtime::new(settings::SettingsState::new(Bus::dead(), crate::config::Config::default()), settings::view, (800.0, 640.0), env());
        settle(&mut rt);
        if !nav.is_empty() { rt.click(nav); }
        run(name, "same", &mut rt, 40, |rt, _| rt.update(|_, _| {}));
        run(name, "hover", &mut rt, 40, |rt, i| rt.pointer_move(400.0, (i * 26 % 600) as f32));
        run(name, "scroll", &mut rt, 40, |rt, i| rt.wheel(400.0, 400.0, if i < 20 { -40.0 } else { 40.0 }));
    }
    let _ = TextEdit::new("");
}
