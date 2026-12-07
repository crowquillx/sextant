//! The small always-on widgets: campaign guide and session statistics, plus transient toasts.

use rune::{Cx, El, col, el, row, spacer, text};
use rune_kit::glyphs;

use super::model::*;
use super::theme::{self, pal};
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
    theme::with_skin(if s.view.poe2 { theme::Skin::Poe2 } else { theme::Skin::Poe1 }, || view_in(s, cx))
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
        .child(super::panel_extra::game_badge(v.poe2))
        .child(text(v.act.clone()).font(theme::SMALL_STRONG).color(p.accent).truncate().shrink().min_w(0.0))
        .child(spacer())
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
        let mut meta = row().gap(4.0).flex_wrap();
        if !st.zone.is_empty() && st.current && st.tasks.is_empty() {
            meta = meta.child(text(st.zone.clone()).font(theme::SMALL).color(p.faint));
        }
        if st.optional {
            meta = meta.child(theme::tag(&Tag::new("optional", Tone::Neutral)));
        }
        for t in &st.tags {
            meta = meta.child(theme::tag(t));
        }
        body = body.child(meta);
        list = list.child(row().key(format!("guide-step-{i}")).w_full().gap(8.0).items_start().child(marker.mt(5.0)).child(body));
    }
    theme::card().key("guide").w_full().opacity(s.opacity).padding(10.0).gap(8.0).child(head).child(list)
}

fn session(s: &HudState) -> El {
    let p = pal();
    let v = &s.view;
    let mut c = theme::card().key("session").w_full().opacity(s.opacity).padding(10.0).gap(6.0);
    c = c.child(
        row().w_full().gap(6.0).center_y()
            .child(text(if v.area.is_empty() { "No area yet".to_owned() } else { v.area.clone() }).font(theme::BODY_STRONG).color(p.text).truncate().grow(1.0))
            .child(text(v.area_time.clone()).font(theme::NUM).color(p.accent)),
    );
    if !v.stats.is_empty() {
        let mut grid = row().w_full().gap(12.0).flex_wrap();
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

pub fn toast_view(s: &ToastState, _: &mut Cx<ToastState>) -> El {
    let p = pal();
    let c = theme::tone_color(s.tone);
    let mut pill = row().key("toast").px(12.0).h(30.0).gap(8.0).center_y().radius(15.0).fill(p.bg).border(1.0, c.alpha(0.5))
        .shadow(4.0, 16.0, p.shadow);
    pill = pill.child(el().size(7.0, 7.0).radius(3.5).fill(c));
    pill = pill.child(text(s.text.clone()).font(theme::BODY_STRONG).color(p.text).truncate().max_w(520.0));
    col().padding(10.0).child(pill)
}
