//! The panel's game switch, saved searches, market history and stash tracker.

use rune::{El, col, el, row, spacer, text, text_input};

use super::icons;
use super::model::*;
use super::panel::{PanelState, empty_hint};
use super::theme::{self, Btn, pal};
use crate::bus::Cmd;

/// Colour that stands for a game wherever the two must not be confused.
pub fn game_color(poe2: bool) -> rune::Color {
    rune::color::hex(if poe2 { "#5fb4d8" } else { "#d9703f" }).unwrap_or(rune::Color::WHITE)
}

/// A small `PoE 1` / `PoE 2` label in the game's colour.
pub fn game_badge(poe2: bool) -> El {
    let c = game_color(poe2);
    el().h(16.0).px(5.0).center().radius(4.0).fill(c.alpha(0.16)).child(text(if poe2 { "PoE 2" } else { "PoE 1" }).font(theme::SMALL_STRONG).color(c))
}

/// `PoE 1 | PoE 2`: shows which game every search, price and stash refers to, and switches it.
pub fn game_switch(poe2: bool) -> El {
    let p = pal();
    let side = |label: &'static str, this: bool| {
        let on = this == poe2;
        let c = game_color(this);
        el().key(format!("game-{label}"))
            .h(22.0)
            .px(8.0)
            .center()
            .radius(5.0)
            .fill(if on { c.alpha(0.22) } else { rune::Color::TRANSPARENT })
            .border(1.0, if on { c.alpha(0.7) } else { rune::Color::TRANSPARENT })
            .hover_fill(c.alpha(0.14))
            .cursor(rune::Cursor::Pointer)
            .role("radio")
            .label(if this { "Path of Exile 2" } else { "Path of Exile" })
            .checked(on)
            .help(if this { "Path of Exile 2" } else { "Path of Exile" })
            .on_press(move |s: &mut PanelState| {
                if s.poe2 != this {
                    s.bus.send(Cmd::SetGame(this));
                }
            })
            .child(text(label).font(theme::SMALL_STRONG).color(if on { c } else { p.faint }).a11y_hidden())
    };
    row().padding(2.0).gap(2.0).radius(7.0).fill(p.surface).border(1.0, p.border).child(side("PoE 1", false)).child(side("PoE 2", true))
}

pub fn saved_searches(s: &PanelState) -> El {
    let p = pal();
    let mut list = col().w_full().gap(2.0);
    for (id, name) in s.saved.iter().cloned() {
        list = list.child(
            row()
                .key(format!("saved-{id}"))
                .w_full()
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover_fill(p.surface)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(format!("Run saved search {name}"))
                .on_press(move |s: &mut PanelState| {
                    s.market.status = SearchStatus::Loading;
                    s.bus.send(Cmd::RunSaved(id));
                })
                .child(text(name).font(theme::BODY).color(p.text).truncate().grow(1.0).shrink())
                .child(
                    theme::icon_button(&rune_kit::glyphs::CLOSE, "Delete this saved search")
                        .key(format!("saved-{id}-delete"))
                        .size(20.0, 20.0)
                        .on_press(move |s: &mut PanelState| s.bus.send(Cmd::DeleteSaved(id))),
                ),
        );
    }
    col().w_full().gap(6.0).child(theme::caption("Saved searches")).child(list)
}

fn change_text(change: Option<f32>) -> Option<El> {
    let p = pal();
    let c = change?;
    let color = if c > 0.5 {
        p.good
    } else if c < -0.5 {
        p.bad
    } else {
        p.muted
    };
    let sign = if c > 0.0 { "+" } else { "" };
    Some(text(format!("{sign}{c:.0}%")).font(theme::SMALL_STRONG).color(color).w(40.0).align(rune::Align::End))
}

fn refresh_trends(s: &mut PanelState) {
    s.bus.send(Cmd::Trends { category: s.trends.category, filter: s.trends_filter.text.trim().to_owned() });
}

pub fn trends_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.trends;
    let mut body = col().padding(14.0).gap(10.0);
    if v.categories.is_empty() {
        let why = if v.note.is_empty() { "Prices are still loading." } else { v.note.as_str() };
        return body.child(empty_hint(&["No market data yet", why]));
    }
    let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
    for (i, name) in v.categories.iter().enumerate() {
        chips = chips.child(theme::chip(name, (i == v.category).then_some(true)).key(format!("trend-cat-{i}")).on_press(move |s: &mut PanelState| {
            s.trends.category = i;
            refresh_trends(s);
        }));
    }
    let filter = el().w_full().h(28.0).px(9.0).radius(7.0).fill(p.surface).border(1.0, p.border).center_y().child(
        text_input(&s.trends_filter, theme::BODY)
            .key("trend-filter")
            .label("Filter by name")
            .single_line()
            .w_full()
            .color(p.text)
            .placeholder("Filter by name", p.faint)
            .on_edit(|s: &mut PanelState| &mut s.trends_filter)
            .on_focus_change(|s: &mut PanelState, on, _| {
                if on {
                    s.take_keys();
                }
            })
            .on_input_change(|s: &mut PanelState, _| refresh_trends(s)),
    );
    body = body.child(chips).child(filter);
    let mut list = col().w_full().radius(8.0).border(1.0, p.border).clip_rounded(8.0);
    for (i, r) in v.rows.iter().enumerate() {
        let mut line = row().key(format!("trend-{i}")).w_full().min_h(30.0).px(8.0).gap(8.0).center_y().fill(if i % 2 == 1 { p.surface.alpha(0.5) } else { rune::Color::TRANSPARENT });
        line = line.child(icons::icon(&r.icon, 22.0).unwrap_or_else(|| el().size(22.0, 22.0)));
        let mut names = col().grow(1.0).shrink().min_w(0.0).child(text(r.name.clone()).font(theme::BODY).color(p.text).truncate());
        if !r.detail.is_empty() {
            names = names.child(text(r.detail.clone()).font(theme::SMALL).color(p.faint).truncate());
        }
        line = line.child(names);
        if r.trend.len() > 1 {
            let up = r.change.unwrap_or(0.0) >= 0.0;
            line = line.child(theme::sparkline(&r.trend, if up { p.good } else { p.bad }));
        }
        if let Some(c) = change_text(r.change) {
            line = line.child(c);
        }
        if let Some(m) = &r.value {
            line = line.child(el().w(84.0).justify_end().child(theme::money(m, false)));
        }
        list = list.child(line);
    }
    if v.rows.is_empty() {
        body = body.child(text("Nothing matches that filter.").font(theme::SMALL).color(p.muted));
    } else {
        body = body.child(list);
    }
    if !v.note.is_empty() {
        body = body.child(text(v.note.clone()).font(theme::SMALL).color(p.faint).wrap());
    }
    body
}

pub fn stash_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.stash;
    let mut body = col().padding(14.0).gap(12.0);
    if !v.supported {
        return body.child(empty_hint(&["Stash tracking is for Path of Exile 1", "Path of Exile 2 has no stash API, so there is nothing to read. Switch the game above to see your PoE 1 stash."]));
    }
    if !v.signed_in {
        return body
            .child(empty_hint(&["Sign in to value your stash", "Sextant reads your stash tabs from pathofexile.com and prices what it finds with poe.ninja. Your session is kept in the system keyring where there is one, and never in a file."]))
            .child(row().w_full().justify_center().child(theme::button("Open account settings", Btn::Primary).key("stash-signin").on_press(|s: &mut PanelState| s.bus.send(Cmd::ShowTab("account".into())))));
    }
    let busy = !v.progress.is_empty();
    let mut head = row().w_full().gap(10.0).items_end();
    let mut total = col().gap(2.0).child(theme::caption("Stash value"));
    match &v.total {
        Some(m) => {
            total = total.child(theme::money(m, true));
            let mut sub = Vec::new();
            if !v.total_alt.is_empty() {
                sub.push(v.total_alt.clone());
            }
            if !v.delta.is_empty() {
                sub.push(v.delta.clone());
            }
            if !sub.is_empty() {
                total = total.child(text(sub.join(" · ")).font(theme::SMALL).color(p.muted));
            }
        }
        None => total = total.child(text("Not read yet").font(theme::BODY).color(p.muted)),
    }
    head = head.child(total).child(spacer());
    if v.history.len() > 1 {
        head = head.child(theme::sparkline(&v.history, p.accent));
    }
    head = head.child(theme::button(if busy { "Reading…" } else { "Refresh" }, Btn::Primary).key("stash-refresh").on_press(|s: &mut PanelState| {
        if s.stash.progress.is_empty() {
            s.bus.send(Cmd::StashRefresh);
        }
    }));
    body = body.child(theme::card().w_full().padding(12.0).child(head));
    if busy {
        body = body.child(text(v.progress.clone()).font(theme::SMALL).color(p.muted));
    }
    if !v.error.is_empty() {
        body = body.child(text(v.error.clone()).font(theme::SMALL).color(p.bad).wrap());
    }
    if !v.tabs.is_empty() {
        let mut tabs = row().w_full().flex_wrap().gaps(6.0, 6.0);
        for (name, value) in &v.tabs {
            tabs = tabs.child(
                row().h(22.0).px(8.0).gap(6.0).center_y().radius(6.0).fill(p.surface).border(1.0, p.border)
                    .child(text(name.clone()).font(theme::SMALL).color(p.muted))
                    .child(text(value.clone()).font(theme::SMALL_STRONG).color(p.text)),
            );
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("By tab")).child(tabs));
    }
    if !v.items.is_empty() {
        let mut list = col().w_full().radius(8.0).border(1.0, p.border).clip_rounded(8.0);
        for (i, r) in v.items.iter().enumerate() {
            let name = if r.count > 1 { format!("{} × {}", r.count, r.name) } else { r.name.clone() };
            list = list.child(
                row().key(format!("stash-{i}")).w_full().min_h(30.0).px(8.0).gap(8.0).center_y().fill(if i % 2 == 1 { p.surface.alpha(0.5) } else { rune::Color::TRANSPARENT })
                    .child(icons::icon(&r.icon, 22.0).unwrap_or_else(|| el().size(22.0, 22.0)))
                    .child(col().grow(1.0).shrink().min_w(0.0).child(text(name).font(theme::BODY).color(p.text).truncate()).child(text(r.tab.clone()).font(theme::SMALL).color(p.faint).truncate()))
                    .child(theme::money(&r.total, false)),
            );
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("Most valuable")).child(list));
    }
    let mut foot = Vec::new();
    if !v.updated.is_empty() {
        foot.push(format!("Read {}", v.updated));
    }
    if v.unvalued > 0 {
        foot.push(format!("{} items have no market price (rares, magic and unidentified gear) and are not counted", v.unvalued));
    }
    if !foot.is_empty() {
        body = body.child(text(foot.join(" · ")).font(theme::SMALL).color(p.faint).wrap());
    }
    body
}
