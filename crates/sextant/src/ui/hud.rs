//! The small always-on widgets: campaign guide and session statistics, plus transient toasts.

use rune::{Cx, El, col, el, row, spacer, text};
use rune_kit::glyphs;

use super::model::*;
use super::theme::{self, Btn, pal};
use crate::bus::{Bus, Cmd};

pub const HUD_WIDTH: f32 = 300.0;

pub struct HudState {
    pub bus: Bus,
    pub view: HudView,
    pub opacity: f32,
    pub from_bottom: bool,
}

impl HudState {
    pub fn new(bus: Bus) -> HudState {
        HudState { bus, view: HudView::default(), opacity: 0.92, from_bottom: false }
    }
}

pub fn view(s: &HudState, cx: &mut Cx<HudState>) -> El {
    theme::apply_motion(cx);
    cx.zoom(theme::scale());
    super::pointer::track(super::pointer::Surface::Hud, theme::with_skin(if s.view.poe2 { theme::Skin::Poe2 } else { theme::Skin::Poe1 }, || view_in(s, cx)))
}

fn view_in(s: &HudState, _: &mut Cx<HudState>) -> El {
    let v = &s.view;
    let mut stack = col().w(HUD_WIDTH).gap(8.0);
    if v.show_guide {
        stack = stack.child(guide(s));
    }
    if v.show_session {
        stack = stack.child(session(s));
    }
    stack
}

fn guide(s: &HudState) -> El {
    let p = pal();
    let v = &s.view;
    let head = row().w_full().gap(6.0).center_y()
        .child(theme::caption("Guide"))
        .children(v.show_game.then(|| super::panel_extra::game_badge(v.poe2)))
        .child(text(v.act.clone()).font(theme::SMALL_STRONG).color(p.accent).truncate().shrink().min_w(0.0))
        .child(spacer())
        .child(text(v.progress.clone()).font(theme::SMALL).color(p.faint).help("Current step in the route"))
        .child(theme::icon_button(&glyphs::CHEVRON_DOWN, "Open the full route, rewards and settings").key("guide-open").size(20.0, 20.0).on_press(|s: &mut HudState| s.bus.send(Cmd::ShowTab("guide".into()))))
        .child(theme::icon_button(&glyphs::CHEVRON_LEFT, "Previous step").key("guide-prev").size(20.0, 20.0).on_press(|s: &mut HudState| s.bus.send(Cmd::Guide(-1))))
        .child(theme::icon_button(&glyphs::CHEVRON_RIGHT, "Next step").key("guide-next").size(20.0, 20.0).on_press(|s: &mut HudState| s.bus.send(Cmd::Guide(1))));
    let mut list = col().w_full().gap(5.0);
    if v.steps.is_empty() {
        list = list.child(text("Enter a campaign area to start the guide.").font(theme::SMALL).color(p.muted).wrap());
    }
    for (i, st) in v.steps.iter().enumerate() {
        let color = if st.current { p.text } else if st.done { p.faint } else { p.muted };
        let marker = if st.done {
            el().size(7.0, 7.0).radius(3.5).fill(p.good.alpha(0.6))
        } else if st.current {
            el().size(7.0, 7.0).radius(3.5).fill(p.accent)
        } else {
            el().size(7.0, 7.0).radius(3.5).border(1.0, p.border_strong)
        };
        let mut body = col().grow(1.0).shrink().gap(2.0)
            .child(text(st.text.clone()).font(if st.current { theme::BODY_STRONG } else { theme::SMALL }).color(color).wrap().max_lines(if st.current { 3 } else { 2 }));
        for (n, (task, optional, hints)) in st.tasks.iter().enumerate() {
            let mut t = col().grow(1.0).shrink().child(text(task.clone()).font(theme::BODY).color(if *optional { p.muted } else { p.text }).wrap());
            for h in hints {
                t = t.child(text(h.clone()).font(theme::SMALL).color(p.faint).wrap());
            }
            body = body.child(row().w_full().gap(6.0).items_start().child(text(format!("{}.", n + 1)).font(theme::SMALL).color(p.faint).w(14.0).mt(2.0)).child(t));
        }
        if !st.note.is_empty() {
            body = body.child(text(st.note.clone()).font(theme::SMALL_STRONG).color(theme::tone_color(Tone::Info)).wrap());
        }
        for r in &st.rewards {
            body = body.child(row().w_full().gap(6.0).items_start().child(theme::tag(&Tag::new("Reward", Tone::Good))).child(text(r.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink()));
        }
        let mut meta = row().gap(4.0).flex_wrap();
        if !st.zone.is_empty() && st.current && st.tasks.is_empty() {
            meta = meta.child(text(st.zone.clone()).font(theme::SMALL).color(p.faint));
        }
        if st.optional {
            meta = meta.child(theme::tag(&Tag::new("Optional", Tone::Neutral)));
        }
        for t in &st.tags {
            meta = meta.child(theme::tag(t));
        }
        body = body.child(meta);
        if st.current && !v.step_level.is_empty() {
            body = body.child(text(v.step_level.clone()).font(theme::SMALL).color(if v.step_level_tone == Tone::Neutral { p.faint } else { theme::tone_color(v.step_level_tone) }).wrap());
        }
        if st.current && !v.gems.is_empty() {
            // The active build's gems that are within reach now.
            let mut gems = col().w_full().gap(1.0).pt(2.0).child(theme::caption("Build gems to pick up"));
            for g in &v.gems {
                gems = gems.child(text(g.clone()).font(theme::SMALL).color(theme::rarity_color(Rarity::Gem)).wrap());
            }
            body = body.child(gems);
        }
        list = list.child(row().key(format!("guide-step-{i}")).w_full().gap(8.0).items_start().child(marker.mt(5.0)).child(body));
    }
    theme::card().key("guide").w_full().opacity(s.opacity).padding(10.0).gap(8.0).child(head).child(list)
}

/// A ticking time beside a truncated title. Its box is sized by the number of characters, not by
/// the glyphs, so the title's room stays put as the digits change: otherwise "Shoreline Hideout ·
/// level 65" truncates and untruncates every few seconds. The digits land at once: a glide of a
/// fraction of a pixel cannot be seen and draws the overlay some 25 times for every second shown.
fn clock(time: &str, color: rune::Color) -> El {
    let width = time.chars().count() as f32 * 7.6;
    row().w(width).justify_end().instant_changes().child(text(time.to_owned()).font(theme::NUM).color(color))
}

fn session(s: &HudState) -> El {
    let p = pal();
    let v = &s.view;
    let mut c = theme::card().key("session").w_full().opacity(s.opacity).padding(10.0).gap(6.0);
    let paused = v.paused;
    let mut head = row().w_full().gap(6.0).center_y()
        .child(text(if v.area.is_empty() { "Session".to_owned() } else { v.area.clone() }).font(theme::BODY_STRONG).color(p.text).truncate().grow(1.0).shrink().min_w(0.0).help_when_truncated(v.area.clone()));
    if !v.area_kind.is_empty() {
        head = head.child(text(v.area_kind.clone()).font(theme::SMALL).color(p.faint));
    }
    head = head
        .child(clock(&v.area_time, if paused { p.muted } else { p.accent }))
        .child(theme::icon_button(&glyphs::CHEVRON_DOWN, "Open session totals, map history, levels and log").key("session-open").size(20.0, 20.0).on_press(|s: &mut HudState| s.bus.send(Cmd::ShowTab("session".into()))));
    c = c.child(head);
    if paused || !v.away.is_empty() {
        let mut state = row().w_full().gap(4.0).center_y().flex_wrap();
        for t in &v.away {
            state = state.child(theme::tag(t));
        }
        if paused {
            state = state
                .child(theme::tag(&Tag::new("Paused", Tone::Warn)))
                .child(spacer())
                .child(theme::button("Resume", Btn::Ghost).key("session-resume").on_press(|s: &mut HudState| s.bus.send(Cmd::SessionPause(false))));
        }
        c = c.child(state);
    }
    if let Some((map, time)) = &v.map {
        c = c.child(
            row().w_full().gap(6.0).center_y()
                .child(theme::caption("Map"))
                .child(text(map.clone()).font(theme::SMALL_STRONG).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
                .child(clock(time, p.accent)),
        );
    }
    if !v.monsters.is_empty() {
        c = c.child(text(v.monsters.clone()).font(theme::SMALL).color(p.info).truncate());
    }
    if !v.level.is_empty() {
        c = c.child(text(v.level.clone()).font(theme::SMALL_STRONG).color(p.muted).truncate());
    }
    if !v.xp_note.is_empty() {
        c = c.child(text(v.xp_note.clone()).font(theme::SMALL).color(if v.xp_penalty { p.warn } else { p.faint }).wrap());
    }
    if let Some((time, running)) = &v.timer {
        c = c.child(
            row().w_full().gap(6.0).center_y().instant_changes()
                .child(theme::caption("Stopwatch"))
                .child(text(time.clone()).font(theme::NUM).color(if *running { p.accent } else { p.muted }))
                .child(spacer())
                .child(theme::button(if *running { "Stop" } else { "Start" }, Btn::Ghost).key("timer-toggle").on_press(|s: &mut HudState| s.bus.send(Cmd::Action(crate::action::Action::TimerToggle))))
                .child(theme::button("Reset", Btn::Ghost).key("timer-reset").on_press(|s: &mut HudState| s.bus.send(Cmd::Action(crate::action::Action::TimerReset)))),
        );
    }
    for (label, time) in &v.splits {
        c = c.child(row().w_full().gap(6.0).center_y().instant_changes().child(theme::caption(label)).child(spacer()).child(text(time.clone()).font(theme::NUM).color(p.text)));
    }
    if !v.stats.is_empty() {
        let mut grid = row().w_full().gap(12.0).flex_wrap().instant_changes();
        for (k, val) in &v.stats {
            grid = grid.child(col().gap(1.0).child(theme::caption(k)).child(text(val.clone()).font(theme::NUM).color(p.text)));
        }
        c = c.child(grid);
    }
    c
}

// ------------------------------------------------------------------ toast

/// A short transient message at the top of the screen (errors, "copied", rate-limit waits).
#[derive(Default)]
pub struct ToastState {
    pub text: String,
    pub tone: Tone,
    /// Shown while a slow step is running.
    pub busy: bool,
}

pub fn toast_view(s: &ToastState, cx: &mut Cx<ToastState>) -> El {
    theme::apply_motion(cx);
    cx.zoom(theme::scale());
    let p = pal();
    let c = theme::tone_color(s.tone);
    let mut pill = row().key("toast").px(12.0).h(30.0).gap(8.0).center_y().radius(theme::R + 1.0).fill(p.bg).border(1.0, c.alpha(0.5))
        .shadow(4.0, 16.0, p.shadow);
    pill = pill.child(el().size(7.0, 7.0).radius(3.5).fill(c));
    pill = pill.child(text(s.text.clone()).font(theme::BODY_STRONG).color(p.text).truncate().max_w(520.0));
    col().padding(10.0).child(pill)
}

#[cfg(test)]
pub(super) mod tests {
    use rune::Runtime;

    use super::*;

    /// The most frames any of `ticks` changes of a shown overlay needs until it rests again.
    pub(in crate::ui) fn frames_per_tick<S: 'static>(rt: &mut Runtime<S>, ticks: i64, set: impl Fn(&mut S, i64)) -> usize {
        let rest = |rt: &mut Runtime<S>| (1..=600).find(|_| !rt.frame(1.0 / 60.0)).expect("the overlay never rests");
        rest(rt);
        (1..=ticks)
            .map(|i| {
                rt.update(|s, _| set(s, i));
                rest(rt)
            })
            .max()
            .unwrap()
    }

    /// The clocks change every second for as long as the overlay is up. Gliding to the new
    /// digits' width took some 25 frames for each of those seconds.
    #[test]
    fn a_clock_tick_draws_once() {
        use crate::engine::listing::{fmt_clock, fmt_span};
        let tick = |s: &mut HudState, i: i64| {
            let secs = 3 * 60 + 50 + i;
            s.view = HudView {
                show_session: true,
                area: "Shoreline Hideout of a rather long name · level 65".into(),
                area_kind: "Map".into(),
                area_time: fmt_clock(secs),
                map: Some(("T16 Mesa".into(), fmt_clock(secs))),
                level: "Level 93 Deadeye · Standard".into(),
                timer: Some((fmt_clock(secs + 7), true)),
                splits: vec![("Act 3".into(), fmt_clock(secs)), ("Campaign".into(), fmt_clock(secs + 3500))],
                stats: [("Session", secs), ("Average map", secs / 2)].map(|(k, v)| (k.to_owned(), fmt_span(v))).to_vec(),
                ..HudView::default()
            };
        };
        let mut state = HudState::new(Bus::dead());
        tick(&mut state, 0);
        let mut rt = Runtime::new(state, view, (HUD_WIDTH, 400.0), rune::Env::new(true, 1.0));
        let frames = frames_per_tick(&mut rt, 90, tick);
        assert!(frames <= 2, "{frames} frames for one tick");
    }
}
