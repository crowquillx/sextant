//! The Stash tab, and the panel-only state of the Stash, Sales and Tools tabs (what is typed,
//! what is unfolded).

use rune::{El, TextEdit, col, el, row, spacer, text};

use super::icons;
use super::model::*;
use super::panel::{PanelState, empty_hint};
use super::panel_tools::{field, list_box, stripe};
use super::theme::{self, Framed, Btn, pal};
use crate::bus::Cmd;

/// What these tabs keep between frames and never send to the engine until asked.
pub struct LocalUi {
    pub stash_filter: TextEdit,
    /// The full table of tabs and characters is unfolded.
    pub stash_tabs_open: bool,
    /// The list of earlier readings is unfolded.
    pub stash_compare_open: bool,
    /// The group of unpriced items that is unfolded, by its reason: a new reading may list the
    /// groups in another order.
    pub unvalued_open: Option<String>,
    /// The sale whose details are unfolded, by its id: new sales push the list down.
    pub sale_open: Option<String>,
    pub export_name: TextEdit,
    pub sheet_search: TextEdit,
    pub profile_filter: TextEdit,
    /// Only the rules the profile rates differently from the built-in list.
    pub profile_changed_only: bool,
    pub rule_pattern: TextEdit,
    pub rule_label: TextEdit,
    /// Index into [`RULE_SEVERITIES`].
    pub rule_severity: usize,
}

pub const RULE_SEVERITIES: [&str; 4] = ["deadly", "warning", "info", "good"];

impl Default for LocalUi {
    fn default() -> Self {
        let edit = || TextEdit::new("");
        LocalUi {
            stash_filter: edit(),
            stash_tabs_open: false,
            stash_compare_open: false,
            unvalued_open: None,
            sale_open: None,
            export_name: edit(),
            sheet_search: edit(),
            profile_filter: edit(),
            profile_changed_only: false,
            rule_pattern: edit(),
            rule_label: edit(),
            rule_severity: 0,
        }
    }
}

/// The notice both account tabs show when the site has refused the session.
pub(super) fn expired_card(key: &'static str) -> El {
    let p = pal();
    theme::card().key(key).w_full().padding(12.0).border(1.0, p.bad.alpha(0.6)).child(
        row().w_full().gap(10.0).center_y()
            .child(
                col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                    .child(text("Your Path of Exile session has expired").font(theme::BODY_STRONG).color(p.bad))
                    .child(text("pathofexile.com no longer accepts your saved session. New data will not be fetched until you sign in again; your last snapshot is shown below.").font(theme::SMALL).color(p.muted).wrap()),
            )
            .child(theme::button("Sign in again", Btn::Primary).key(format!("{key}-open")).on_press(|s: &mut PanelState| s.bus.send(Cmd::ShowTab("account".into())))),
    )
}

/// A caption with a fold button beside it.
fn fold_head(title: String, key: &'static str, open: bool, toggle: fn(&mut PanelState)) -> El {
    row().w_full().gap(8.0).center_y().child(theme::caption(&title)).child(spacer()).child(theme::button(if open { "Hide" } else { "Show" }, Btn::Ghost).key(key).on_press(move |s: &mut PanelState| toggle(s)))
}

fn send_filter(s: &mut PanelState) {
    s.stash.filter.text = s.local.stash_filter.text.trim().to_owned();
    s.bus.send(Cmd::StashFilter(s.stash.filter.clone()));
}

/// The kinds of item as chips, and the least an entry must be worth.
fn narrow(v: &StashView) -> El {
    let mut chips = row().key("stash-kinds").w_full().flex_wrap().gaps(5.0, 5.0);
    for k in &v.kinds {
        let (id, on) = (k.id.clone(), k.id == v.filter.kind);
        chips = chips.child(theme::chip(&format!("{} {}", k.label, k.value), on.then_some(true)).key(format!("stash-kind-{id}")).on_press(move |s: &mut PanelState| {
            s.stash.filter.kind = if on { String::new() } else { id.clone() };
            send_filter(s);
        }));
    }
    let least = super::panel_tools::segments("stash-minimum", &STASH_MINIMUMS, v.filter.minimum, |s, i| {
        s.stash.filter.minimum = i;
        send_filter(s);
    });
    col().w_full().gap(6.0).child(chips).child(least)
}

pub fn stash_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.stash;
    let mut body = col().padding(14.0).gap(12.0);
    if !v.supported {
        return body.child(empty_hint(&["No stash tracker in Path of Exile 2", "Path of Exile 2 has no stash API, so Sextant cannot read your stash. Use Sales to see what sold through your merchant tabs."]));
    }
    if !v.signed_in {
        return body
            .child(empty_hint(&["Sign in to value your stash", "Sextant reads your stash tabs from pathofexile.com and prices what it finds with poe.ninja. Your session is kept in the system keyring when available, and never in a file."]))
            .child(row().w_full().justify_center().child(theme::button("Open account settings", Btn::Primary).key("stash-signin").on_press(|s: &mut PanelState| s.bus.send(Cmd::ShowTab("account".into())))));
    }
    if v.expired {
        body = body.child(expired_card("stash-expired"));
    }
    let busy = !v.progress.is_empty();
    let mut head = row().w_full().gap(10.0).items_end();
    let mut total = col().gap(2.0).child(theme::caption(if v.partial { "Stash value · at least" } else { "Stash value" }));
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
        None => total = total.child(text("No snapshot yet").font(theme::BODY).color(p.muted)),
    }
    head = head.child(total).child(spacer());
    if v.history.len() > 1 {
        head = head.child(theme::sparkline(&v.history, p.accent));
    }
    if v.total.is_some() {
        head = head.child(
            theme::button("Export", Btn::Ghost).key("stash-export").help("Export priced items to a CSV file").on_press(|s: &mut PanelState| s.bus.send(Cmd::StashExport)),
        );
    }
    head = head.child(theme::button(if busy { "Refreshing…" } else { "Refresh" }, Btn::Primary).key("stash-refresh").on_press(|s: &mut PanelState| {
        if s.stash.progress.is_empty() {
            s.bus.send(Cmd::StashRefresh);
        }
    }));
    body = body.child(theme::card().w_full().padding(12.0).child(head));
    if !v.export_note.is_empty() {
        body = body.child(text(v.export_note.clone()).key("stash-export-note").font(theme::SMALL).color(p.muted).wrap());
    }
    if busy {
        body = body.child(text(v.progress.clone()).key("stash-progress").font(theme::SMALL).color(p.muted));
    }
    if !v.error.is_empty() {
        body = body.child(text(v.error.clone()).key("stash-error").font(theme::SMALL).color(p.bad).wrap());
    }

    // What the reading does not cover. Never folded away: the total above depends on it.
    if !v.gaps.is_empty() {
        let mut list = col().w_full().gap(3.0);
        for (i, (name, why)) in v.gaps.iter().enumerate() {
            list = list.child(
                row().key(format!("stash-gap-{i}")).w_full().gap(8.0).items_start()
                    .child(text(name.clone()).font(theme::SMALL_STRONG).color(p.text).w(130.0).wrap())
                    .child(text(why.clone()).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink().w(0.0)),
            );
        }
        body = body.child(
            col().key("stash-gaps").w_full().padding(10.0).gap(6.0).radius(theme::R).fill(p.warn.alpha(0.08)).border(1.0, p.warn.alpha(0.5))
                .child(text(if v.partial { "This snapshot is partial: the total leaves these out" } else { "Not included in this snapshot" }).font(theme::SMALL_STRONG).color(p.warn).wrap())
                .child(list),
        );
    }

    // What changed.
    if v.total.is_some() {
        let mut block = col().key("stash-changes").w_full().gap(6.0);
        block = block.child(theme::caption(if v.changes_title.is_empty() { "What changed" } else { v.changes_title.as_str() }));
        if !v.changes.is_empty() {
            let mut list = list_box();
            for (i, c) in v.changes.iter().enumerate() {
                let color = if c.up { p.good } else { p.bad };
                list = list.child(
                    row().key(format!("stash-change-{i}")).w_full().min_h(24.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                        .child(text(c.count.clone()).font(theme::NUM).color(color).w(44.0))
                        .child(text(c.name.clone()).font(theme::SMALL).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
                        .child(text(c.value.clone()).font(theme::NUM).color(color)),
                );
            }
            block = block.child(list);
        }
        if !v.changes_note.is_empty() {
            block = block.child(text(v.changes_note.clone()).font(theme::SMALL).color(p.muted).wrap());
        }
        if !v.history_note.is_empty() {
            block = block.child(text(v.history_note.clone()).key("stash-history-note").font(theme::SMALL).color(p.faint).wrap());
        }
        if !v.compare.is_empty() {
            block = block.child(fold_head(format!("Earlier readings · {}", v.compare.len()), "stash-compare-fold", s.local.stash_compare_open, |s| s.local.stash_compare_open = !s.local.stash_compare_open));
            if s.local.stash_compare_open {
                let mut list = list_box();
                for (i, c) in v.compare.iter().enumerate() {
                    let at = c.at;
                    let mut line = row().key(format!("stash-compare-{i}")).w_full().min_h(28.0).px(8.0).py(3.0).gap(8.0).center_y().fill(if c.selected { p.accent_dim } else { stripe(i) });
                    let mut what = col().grow(1.0).shrink().min_w(0.0).child(text(c.label.clone()).font(theme::SMALL_STRONG).color(if c.reason.is_empty() { p.text } else { p.muted }));
                    if !c.reason.is_empty() {
                        what = what.child(text(format!("Cannot be compared: {}", c.reason)).font(theme::SMALL).color(p.faint).wrap());
                    }
                    line = line.child(what);
                    line = if c.selected {
                        line.child(text("Comparing").font(theme::SMALL_STRONG).color(p.accent))
                    } else {
                        line.child(theme::button("Compare", Btn::Ghost).key(format!("stash-compare-{i}-pick")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::StashCompare(at))))
                    };
                    list = list.child(line);
                }
                block = block.child(list);
            }
        }
        body = body.child(block);
    }

    // Tabs and characters.
    if !v.tabs.is_empty() || !v.tab_rows.is_empty() {
        let mut block = col().w_full().gap(6.0).child(fold_head(
            if v.coverage.is_empty() { "By tab".to_owned() } else { format!("By tab · {}", v.coverage) },
            "stash-tabs-fold",
            s.local.stash_tabs_open,
            |s| s.local.stash_tabs_open = !s.local.stash_tabs_open,
        ));
        if s.local.stash_tabs_open && !v.tab_rows.is_empty() {
            let mut list = list_box();
            for (i, t) in v.tab_rows.iter().enumerate() {
                list = list.child(
                    row().key(format!("stash-tab-{i}")).w_full().min_h(24.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                        .child(text(t.name.clone()).font(theme::SMALL_STRONG).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
                        .child(text(t.kind.clone()).font(theme::SMALL).color(p.faint))
                        .child(text(t.value.clone()).font(theme::NUM).color(p.text).w(70.0))
                        .child(match t.index {
                            Some(tab) => el().w(58.0).child(theme::chip(if t.shown { "Marked" } else { "Mark" }, t.shown.then_some(true)).key(format!("stash-tab-{i}-mark")).help("Show item values over the open stash tab").on_press(move |s: &mut PanelState| s.bus.send(Cmd::StashShow(tab)))),
                            None => el().w(58.0),
                        }),
                );
            }
            block = block.child(list);
        } else {
            let mut tabs = row().w_full().flex_wrap().gaps(6.0, 6.0);
            for (name, value) in &v.tabs {
                tabs = tabs.child(
                    row().h(22.0).px(8.0).gap(6.0).center_y().well()
                        .child(text(name.clone()).font(theme::SMALL).color(p.muted))
                        .child(text(value.clone()).font(theme::SMALL_STRONG).color(p.text)),
                );
            }
            block = block.child(tabs);
        }
        body = body.child(block);
    }

    // Items.
    if v.total.is_some() {
        let mut block = col().w_full().gap(6.0)
            .child(theme::caption(&{
                let entries = |n: usize| if n == 1 { "1 entry".to_owned() } else { format!("{n} entries") };
                match (&v.filter, v.filter == StashFilter::default()) {
                    (_, true) => format!("Most valuable · {} priced {}", v.items_total, if v.items_total == 1 { "entry" } else { "entries" }),
                    (f, _) if !f.text.is_empty() => format!("{} {} “{}” · {}", entries(v.items_total), if v.items_total == 1 { "matches" } else { "match" }, f.text, v.items_value),
                    _ => format!("{} · {}", entries(v.items_total), v.items_value),
                }
            }))
            .child(narrow(v))
            .child(row().w_full().child(field(&s.local.stash_filter, "stash-filter", "Filter by item, kind or tab", |s| &mut s.local.stash_filter, send_filter, Some(send_filter))));
        if v.items.is_empty() {
            block = block.child(text(if v.filter == StashFilter::default() { "Nothing in this reading has a market price." } else { "No priced item matches." }).font(theme::SMALL).color(p.muted));
        } else {
            let mut list = list_box();
            for (i, r) in v.items.iter().enumerate() {
                let name = if r.count > 1 { format!("{} × {}", r.count, r.name) } else { r.name.clone() };
                let under = if r.note.is_empty() { r.tab.clone() } else { format!("{} · {}", r.tab, r.note) };
                let mut line = row().key(format!("stash-{i}")).w_full().min_h(30.0).px(8.0).py(4.0).gap(8.0).center_y().fill(stripe(i))
                    .child(icons::icon(&r.icon, 22.0).unwrap_or_else(|| el().size(22.0, 22.0)))
                    .child(col().grow(1.0).shrink().min_w(0.0).child(text(name).font(theme::BODY).color(p.text).truncate()).child(text(under).font(theme::SMALL).color(if r.uncertain { p.warn } else { p.faint }).truncate()));
                if r.uncertain {
                    line = line.child(text("≈").font(theme::BODY_STRONG).color(p.warn).help("This price is uncertain: few listings, or a guess between variants of the item"));
                }
                list = list.child(line.child(theme::money(&r.total, false)));
            }
            block = block.child(list);
        }
        let mut notes = Vec::new();
        if v.items_more > 0 {
            notes.push(if v.items_more == 1 {
                "1 more entry matches and is counted in the total; narrow the filter to see it.".to_owned()
            } else {
                format!("{} more entries match and are counted in the total; narrow the filter to see them.", v.items_more)
            });
        }
        if v.ambiguous > 0 {
            notes.push(format!("{} {} priced by guessing between variants the stash does not tell apart (marked ≈).", v.ambiguous, if v.ambiguous == 1 { "entry is" } else { "entries are" }));
        }
        if !notes.is_empty() {
            block = block.child(text(notes.join(" ")).font(theme::SMALL).color(p.faint).wrap());
        }
        body = body.child(block);
    }

    // What has no price, and why.
    if v.unvalued > 0 || !v.missing_price_types.is_empty() {
        let mut block = col().key("stash-unvalued").w_full().gap(6.0).child(theme::caption(&format!("Not counted · {} without a price", v.unvalued)));
        if !v.missing_price_types.is_empty() {
            let those = if v.missing_price_types.len() == 1 { "that kind" } else { "those kinds" };
            block = block.child(
                text(format!("poe.ninja had no price list for {} when this was valued, so items of {those} have no price here.", v.missing_price_types.join(", "))).key("stash-missing-types").font(theme::SMALL).color(p.warn).wrap(),
            );
        }
        if !v.unvalued_groups.is_empty() {
            let mut list = list_box();
            for (g, group) in v.unvalued_groups.iter().enumerate() {
                let open = s.local.unvalued_open.as_deref() == Some(group.reason.as_str());
                let can_open = !group.items.is_empty();
                let mut head = row().key(format!("stash-unvalued-{g}")).w_full().min_h(28.0).px(8.0).gap(8.0).center_y().fill(p.surface)
                    .child(text(group.reason.clone()).font(theme::SMALL_STRONG).color(p.text).wrap().grow(1.0).shrink().min_w(0.0))
                    .child(text(group.count.to_string()).font(theme::NUM).color(p.muted));
                if can_open {
                    let reason = group.reason.clone();
                    head = head.child(theme::button(if open { "Hide" } else { "Show" }, Btn::Ghost).key(format!("stash-unvalued-{g}-fold")).on_press(move |s: &mut PanelState| s.local.unvalued_open = if open { None } else { Some(reason.clone()) }));
                }
                list = list.child(head);
                if open {
                    for (i, (name, place, count)) in group.items.iter().enumerate() {
                        list = list.child(
                            row().key(format!("stash-unvalued-{g}-{i}")).w_full().min_h(22.0).px(8.0).pl(18.0).gap(8.0).center_y().fill(stripe(i))
                                .child(text(if *count > 1 { format!("{count} × {name}") } else { name.clone() }).font(theme::SMALL).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
                                .child(text(place.clone()).font(theme::SMALL).color(p.faint)),
                        );
                    }
                    if group.more > 0 {
                        list = list.child(row().w_full().px(8.0).pl(18.0).py(3.0).child(text(format!("and {} more", group.more)).font(theme::SMALL).color(p.faint)));
                    }
                } else if !can_open && group.more > 0 {
                    list = list.child(row().w_full().px(8.0).pl(18.0).py(3.0).child(text("Only the count was kept for this snapshot, not the item list.").font(theme::SMALL).color(p.faint)));
                }
            }
            block = block.child(list);
        }
        body = body.child(block);
    }

    let mut foot = col().key("stash-foot").w_full().gap(2.0);
    let mut first = Vec::new();
    if !v.updated.is_empty() {
        first.push(format!("Updated {}", v.updated));
    }
    if !v.prices_note.is_empty() {
        first.push(v.prices_note.clone());
    }
    if !first.is_empty() {
        foot = foot.child(text(first.join(" · ")).font(theme::SMALL).color(p.faint).wrap());
    }
    if !v.auto.is_empty() {
        foot = foot.child(text(v.auto.clone()).key("stash-auto").font(theme::SMALL).color(p.faint).wrap());
    }
    body.child(foot)
}
