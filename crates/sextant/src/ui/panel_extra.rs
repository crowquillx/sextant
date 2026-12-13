//! The panel's game switch, saved searches, market history and stash tracker.

use rune::{El, TextEdit, col, edit_access, el, row, text, text_input};

use super::icons;
use super::model::*;
use super::panel::{PanelState, empty_hint};
use super::theme::{self, Framed, pal};
use crate::bus::Cmd;

pub use super::theme::game_color;

/// A small `PoE 1` / `PoE 2` label in the game's colour.
pub fn game_badge(poe2: bool) -> El {
    let c = game_color(poe2);
    el().h(16.0).px(5.0).center().radius(theme::R).fill(c.alpha(0.16)).child(text(if poe2 { "PoE 2" } else { "PoE 1" }).font(theme::SMALL_STRONG).color(c))
}

/// The top of the panel: which game this is, and the way to the other one. Each side names the
/// game and its league; the panel below belongs entirely to the lit one.
pub fn game_bar(s: &PanelState) -> El {
    let p = pal();
    let side = |this: bool| {
        let on = this == s.poe2;
        let c = game_color(this);
        let name = if this { "Path of Exile 2" } else { "Path of Exile" };
        let league = s.leagues[usize::from(this)].clone();
        let ink = if on { theme::lettering() } else { p.muted };
        let mut cell = row()
            .key(if this { "game-poe2" } else { "game-poe1" })
            .w(if s.single { super::panel::PANEL_WIDTH } else { super::panel::PANEL_WIDTH / 2.0 })
            .h(44.0)
            .px(12.0).gap(9.0).center_y()
            .fill(rune::Color::BLACK.alpha(0.25))
            .gradient(c.alpha(if on { 0.26 } else { 0.04 }), c.alpha(if on { 0.06 } else { 0.0 }))
            .border_sides([2.0, 0.0, 0.0, 0.0], if on { c } else { rune::Color::TRANSPARENT })
            .role("tab")
            .label(name)
            .checked(on)
            .child(rune::icon(&theme::COMPASS, 29.0).color(if on { ink } else { p.faint.alpha(0.65) }))
            .child(col().shrink().min_w(0.0)
                .child(text(name).font(theme::LABEL).color(ink).truncate().a11y_hidden())
                .child(text(league).font(theme::SMALL).color(if on { p.text } else { p.faint }).truncate().a11y_hidden()));
        if !on {
            cell = cell.hover_fill(c.alpha(0.08)).cursor(rune::Cursor::Pointer).help(format!("Switch to {name}")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::SetGame(this)));
        }
        cell
    };
    let mut bar = row().w_full().border_sides([0.0, 0.0, 1.0, 0.0], p.border_strong.alpha(0.6));
    // With one game in use the other is simply not there.
    if !s.single || !s.poe2 {
        bar = bar.child(side(false));
    }
    if !s.single || s.poe2 {
        bar = bar.child(side(true));
    }
    bar
}

/// A small text button for a list row.
fn row_action(label: &str, key: String, hint: &str) -> El {
    let p = pal();
    row().key(key).h(20.0).px(6.0).radius(theme::R).center_y().hover_fill(p.raised).cursor(rune::Cursor::Pointer).role("button").label(hint)
        .child(text(label).font(theme::SMALL).color(p.muted).a11y_hidden())
}

fn saved_rename(id: u64, edit: &TextEdit) -> El {
    let p = pal();
    let commit = move |s: &mut PanelState| {
        if let Some((id, edit)) = s.saved_edit.take() {
            s.bus.send(Cmd::RenameSaved { id, name: edit.text.clone() });
        }
    };
    row().key(format!("saved-{id}-rename")).w_full().h(26.0).px(8.0).gap(6.0).center_y().radius(theme::R).fill(p.surface).border(1.0, p.accent)
        .child(
            text_input(edit, theme::BODY)
                .key(format!("saved-{id}-name"))
                .label("Name of the saved search")
                .single_line()
                .grow(1.0)
                .shrink()
                .color(p.text)
                .max_len(80)
                .on_edit(edit_access(|s: &mut PanelState| match &mut s.saved_edit {
                    Some((_, edit)) => edit,
                    None => &mut s.saved_scratch,
                }))
                .on_focus_change(|s: &mut PanelState, on, _| {
                    if on {
                        s.take_keys();
                    }
                })
                .on_submit(move |s: &mut PanelState, _| commit(s)),
        )
        .child(row_action("Save", format!("saved-{id}-rename-ok"), "Keep the new name").on_press(commit))
        .child(row_action("Cancel", format!("saved-{id}-rename-cancel"), "Keep the old name").on_press(|s: &mut PanelState| s.saved_edit = None))
}

pub fn saved_searches(s: &PanelState) -> El {
    let p = pal();
    let mut list = col().w_full().gap(2.0);
    let count = s.saved.len();
    for (n, saved) in s.saved.iter().enumerate() {
        let (id, name) = (saved.id, saved.name.clone());
        if let Some((_, edit)) = s.saved_edit.as_ref().filter(|(editing, _)| *editing == id) {
            list = list.child(saved_rename(id, edit));
            continue;
        }
        let open = s.saved_open == Some(id);
        let mut line = row()
            .key(format!("saved-{id}"))
            .w_full()
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(theme::R)
            .hover_fill(p.surface)
            .cursor(rune::Cursor::Pointer)
            .role("button")
            .label(format!("Run saved search {name}"))
            .on_press(move |s: &mut PanelState| {
                s.market.status = SearchStatus::Loading;
                s.bus.send(Cmd::RunSaved(id));
            })
            .child(text(name.clone()).font(theme::BODY).color(p.text).truncate().grow(1.0).shrink().min_w(0.0));
        let watching = saved.live.as_ref().is_some_and(|l| l.running);
        if let Some(l) = saved.live.as_ref().filter(|l| l.hits > 0) {
            let label = if l.unseen > 0 { format!("{} new", l.unseen) } else { format!("{} found", l.hits) };
            line = line.child(theme::chip(&label, (l.unseen > 0).then_some(true)).key(format!("saved-{id}-found")).help("Show what this search found").on_press(move |s: &mut PanelState| s.bus.send(Cmd::LiveShow(id))));
        }
        if !saved.exchange {
            line = line.child(if watching {
                row_action("Stop", format!("saved-{id}-stop"), "Stop watching for new listings").on_press(move |s: &mut PanelState| s.bus.send(Cmd::LiveStop(id)))
            } else {
                row_action("Watch", format!("saved-{id}-watch"), "Watch for new listings and say when there is one (needs your pathofexile.com session)").on_press(move |s: &mut PanelState| s.bus.send(Cmd::LiveStart(id)))
            });
        }
        line = line
            .child(
                theme::icon_button(if open { &rune_kit::glyphs::CHEVRON_UP } else { &rune_kit::glyphs::CHEVRON_DOWN }, "Rename, move, share or open on the trade site")
                    .key(format!("saved-{id}-more"))
                    .size(20.0, 20.0)
                    .on_press(move |s: &mut PanelState| s.saved_open = (s.saved_open != Some(id)).then_some(id)),
            )
            .child(
                theme::icon_button(&rune_kit::glyphs::CLOSE, "Delete this saved search")
                    .key(format!("saved-{id}-delete"))
                    .size(20.0, 20.0)
                    .on_press(move |s: &mut PanelState| s.bus.send(Cmd::DeleteSaved(id))),
            );
        list = list.child(line);
        if let Some(l) = &saved.live {
            list = list.child(row().key(format!("saved-{id}-live")).w_full().px(8.0).gap(6.0).items_start()
                .child(el().size(6.0, 6.0).radius(3.0).mt(5.0).fill(theme::tone_color(l.tone)))
                .child(text(l.status.clone()).font(theme::SMALL).color(if l.tone == Tone::Good { p.muted } else { theme::tone_color(l.tone) }).wrap().grow(1.0).shrink().min_w(0.0)));
        }
        if open {
            let buttons = row().key(format!("saved-{id}-buttons")).w_full().px(2.0).gap(2.0).center_y()
                .child(row_action("Rename", format!("saved-{id}-edit"), "Rename this saved search").on_press(move |s: &mut PanelState| {
                    let mut edit = TextEdit::new(name.clone());
                    edit.focused = true;
                    edit.set_selection(0, edit.text.len());
                    s.saved_edit = Some((id, edit));
                    s.take_keys();
                }))
                .child(row_action("Share", format!("saved-{id}-share"), "Copy this search as a code someone else can paste").on_press(move |s: &mut PanelState| s.bus.send(Cmd::ShareSaved(Some(id)))))
                .child(row_action("Trade site", format!("saved-{id}-site"), "Open this search on the trade site").on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenSaved(id))))
                .children((n > 0).then(|| row_action("Up", format!("saved-{id}-up"), "Move this saved search up").on_press(move |s: &mut PanelState| s.bus.send(Cmd::MoveSaved { id, by: -1 }))))
                .children((n + 1 < count).then(|| row_action("Down", format!("saved-{id}-down"), "Move this saved search down").on_press(move |s: &mut PanelState| s.bus.send(Cmd::MoveSaved { id, by: 1 }))));
            list = list.child(buttons);
        }
    }
    if let Some(name) = &s.saved_undo {
        list = list.child(
            row().key("saved-undo").w_full().h(24.0).px(8.0).gap(6.0).center_y()
                .child(text(format!("Deleted “{name}”")).font(theme::SMALL).color(p.faint).truncate().grow(1.0).shrink())
                .child(row_action("Undo", "saved-undo-button".into(), "Put the deleted search back").on_press(|s: &mut PanelState| s.bus.send(Cmd::RestoreSaved))),
        );
    }
    let head = row().w_full().gap(2.0).center_y()
        .child(theme::caption("Saved searches").grow(1.0))
        .children((count > 1).then(|| row_action("Share all", "saved-share-all".into(), "Copy every saved search of this game as one code").on_press(|s: &mut PanelState| s.bus.send(Cmd::ShareSaved(None)))))
        .child(row_action("Paste code", "saved-paste".into(), "Add the searches of a code someone shared, from the clipboard").on_press(|s: &mut PanelState| s.bus.send(Cmd::PasteSaved)));
    if count == 0 && s.saved_undo.is_none() {
        list = list.child(text("Save keeps a search here, to run again or to watch for new listings.").font(theme::SMALL).color(p.faint).wrap());
    }
    col().w_full().gap(6.0).child(head).child(list)
}

fn change_color(c: f32) -> rune::Color {
    let p = pal();
    if c >= 0.5 {
        p.good
    } else if c <= -0.5 {
        p.bad
    } else {
        p.muted
    }
}

fn change_text(change: Option<f32>) -> Option<El> {
    let c = change?.round() as i32;
    let color = change_color(c as f32);
    let sign = if c > 0 { "+" } else { "" };
    Some(text(format!("{sign}{c}%")).font(theme::SMALL_STRONG).color(color).w(40.0).align(rune::Align::End))
}

pub fn refresh_trends(s: &mut PanelState) {
    s.bus.send(Cmd::Trends(TrendsQuery { category: s.trends.category, filter: s.trends_filter.text.trim().to_owned(), sort: s.trends.sort, starred: s.trends.starred }));
}

pub fn trends_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.trends;
    let mut body = col().padding(14.0).gap(10.0).child(super::panel::market_views(s).key("trends-views"));
    if v.categories.is_empty() {
        let why = if v.note.is_empty() { "Prices are still loading." } else { v.note.as_str() };
        return body.child(empty_hint(&["No market data yet", why]).key("trends-empty"));
    }
    let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
    chips = chips.child(theme::chip(&if v.stars > 0 { format!("Starred {}", v.stars) } else { "Starred".into() }, v.starred.then_some(true)).key("trend-starred").on_press(|s: &mut PanelState| {
        s.trends.starred = !s.trends.starred;
        refresh_trends(s);
    }));
    for (i, name) in v.categories.iter().enumerate() {
        chips = chips.child(theme::chip(name, (!v.starred && i == v.category).then_some(true)).key(format!("trend-cat-{i}")).on_press(move |s: &mut PanelState| {
            s.trends.category = i;
            s.trends.starred = false;
            refresh_trends(s);
        }));
    }
    let filter = el().key("trends-filter-box").w_full().h(28.0).px(9.0).well().center_y().child(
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
    let order = super::panel_tools::segments("trend-sort", &TrendSort::ALL.map(|(_, label)| label), TrendSort::ALL.iter().position(|(sort, _)| *sort == v.sort).unwrap_or(0), |s: &mut PanelState, i| {
        s.trends.sort = TrendSort::ALL[i].0;
        refresh_trends(s);
    });
    body = body.child(chips.key("trends-chips")).child(order.key("trends-order")).child(filter);
    let mut list = col().w_full().radius(theme::R).border(1.0, p.border).clip_rounded(theme::R);
    list = list.child(row().w_full().px(8.0).h(24.0).gap(8.0).center_y().fill(p.raised)
        .child(theme::caption("Item").grow(1.0))
        .child(theme::caption("7-day change").w(102.0).align(rune::Align::Center))
        .child(theme::caption("Value").w(96.0).align(rune::Align::End))
        .child(el().w(20.0)));
    for (i, r) in v.rows.iter().enumerate() {
        let mut line = row().key(format!("trend-{i}")).w_full().min_h(30.0).px(8.0).py(4.0).gap(8.0).center_y().fill(if i % 2 == 1 { p.surface.alpha(0.5) } else { rune::Color::TRANSPARENT });
        line = line.child(icons::icon(&r.icon, 22.0).unwrap_or_else(|| el().size(22.0, 22.0)));
        let mut names = col().grow(1.0).shrink().min_w(0.0).child(text(r.name.clone()).font(theme::BODY).color(p.text).truncate());
        if !r.detail.is_empty() {
            names = names.child(text(r.detail.clone()).font(theme::SMALL).color(p.faint).truncate());
        }
        line = line.child(names);
        line = line.child(theme::sparkline(&r.trend, change_color(r.change.unwrap_or_default())))
            .child(change_text(r.change).unwrap_or_else(|| el().w(40.0)));
        if let Some(m) = &r.value {
            // Every number names its unit, and one quoted in divines also gives its worth in the
            // currency the list is sorted by.
            let mut worth = col().w(96.0).items_end().gap(1.0).child(theme::money_labeled(m));
            if let Some(b) = &r.base {
                worth = worth.child(text(format!("≈ {} {}", fmt_amount(b.amount), currency_short(&b.currency))).font(theme::SMALL).color(p.faint));
            }
            line = line.child(worth);
        } else {
            line = line.child(el().w(96.0));
        }
        let key = r.key.clone();
        let (glyph, hint) = if r.starred { (&rune_kit::glyphs::STAR_FILLED, "Take the star away") } else { (&rune_kit::glyphs::STAR, "Star: keep this in the Starred list") };
        line = line.child(theme::icon_button(glyph, hint).key(format!("trend-{i}-star")).size(20.0, 20.0).on_press(move |s: &mut PanelState| s.bus.send(Cmd::TrendStar(key.clone()))));
        list = list.child(line);
    }
    if v.rows.is_empty() {
        let why = if v.starred && v.stars == 0 {
            "Nothing is starred yet. The star beside an entry keeps it here."
        } else if v.starred && s.trends_filter.text.trim().is_empty() {
            "poe.ninja has no price for what you starred at the moment."
        } else {
            "Nothing matches that filter."
        };
        body = body.child(text(why).key("trends-none").font(theme::SMALL).color(p.muted).wrap());
    } else {
        body = body.child(list.key("trends-list"));
    }
    if !v.note.is_empty() {
        body = body.child(text(v.note.clone()).key("trends-note").font(theme::SMALL).color(p.faint).wrap());
    }
    body
}
