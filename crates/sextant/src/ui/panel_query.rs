//! The search editor of the price tab (stats, stat groups, the trade site's filters) and the
//! result list with what can be done with a listing.

use rune::{El, Key, KeyEvent, TextEdit, col, edit_access, el, icon, row, spacer, text, text_input};
use rune_kit::glyphs;

use super::model::*;
use super::panel::{PanelState, is_unread, parse_count, parse_num};
use super::theme::{self, Framed, Btn, pal};
use crate::bus::Cmd;

/// The text fields of one added filter.
pub struct FilterFields {
    pub min: TextEdit,
    pub max: TextEdit,
    pub text: TextEdit,
    /// Red, green, blue, white.
    pub sockets: [TextEdit; 4],
}

impl FilterFields {
    pub fn of(row: &FilterRow) -> FilterFields {
        let num = |v: Option<f64>| TextEdit::new(v.map(fmt_edit).unwrap_or_default());
        FilterFields { min: num(row.min), max: num(row.max), text: TextEdit::new(row.text.clone()), sockets: row.sockets.map(|n| TextEdit::new(n.map(|n| n.to_string()).unwrap_or_default())) }
    }

    pub fn edit(&self, row: &FilterRow) -> FilterEdit {
        FilterEdit {
            enabled: row.enabled,
            min: parse_num(&self.min.text),
            max: parse_num(&self.max.text),
            option: row.option.clone(),
            text: self.text.text.trim().to_owned(),
            sockets: [0, 1, 2, 3].map(|i| self.sockets[i].text.trim().parse::<u32>().ok()),
        }
    }
}

/// Which list of options is open under the search editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    /// A pick-one filter of the query (index into `QueryView::choices`).
    Choice(usize),
    /// The options of an added filter (index into `QueryView::filters`).
    FilterOption(usize),
}

/// Which rows of a query are worth their place when it is first shown: what is ticked, what the
/// item itself says, and the choices people change. The rest is one press away, so that the
/// listings fit under it. Decided once per query: a row does not vanish when it is unticked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    stats: Vec<bool>,
    ranges: Vec<bool>,
    filters: Vec<bool>,
    toggles: Vec<bool>,
    choices: Vec<bool>,
}

impl Kept {
    /// Rows past this many are folded away unless they are ticked.
    const STATS: usize = 12;

    pub fn of(q: &QueryView) -> Kept {
        // Sums the trade site makes up are for ticking, not for reading: the item says the same.
        let mut stats: Vec<bool> = q.stats.iter().map(|r| r.enabled || r.custom || r.kind != "pseudo").collect();
        if !stats.contains(&true) {
            stats.fill(true);
        }
        let mut shown = 0;
        for (keep, r) in stats.iter_mut().zip(&q.stats) {
            shown += usize::from(*keep);
            *keep &= r.enabled || r.custom || shown <= Kept::STATS;
        }
        Kept {
            stats,
            // A range without a value is one the player added.
            ranges: q.ranges.iter().map(|r| r.enabled || (r.min.is_none() && r.max.is_none())).collect(),
            filters: q.filters.iter().map(|f| f.enabled).collect(),
            toggles: q.toggles.iter().map(|t| t.state.is_some() || t.id == "corrupted").collect(),
            choices: q.choices.iter().map(|c| c.selected != 0 || matches!(c.id.as_str(), "status" | "listed")).collect(),
        }
    }
}

/// A row the fold does not hide: kept, ticked since, or one that sets the price.
fn unfolded(s: &PanelState, kept: &[bool], i: usize, on: bool, marks: &[Mark]) -> bool {
    s.show_all_stats || s.query.bulk || on || kept.get(i).copied().unwrap_or(true) || marks.get(i).is_some_and(|m| m.level >= 3)
}

/// A small text field. `submit` searches, as Enter does everywhere in the editor.
#[allow(clippy::too_many_arguments)]
pub(super) fn field(edit: &TextEdit, key: String, placeholder: &'static str, width: f32, max_len: usize, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static) -> El {
    field_with(edit, key, placeholder, width, max_len, dim, access, |input| input)
}

#[allow(clippy::too_many_arguments)]
fn field_with(edit: &TextEdit, key: String, placeholder: &'static str, width: f32, max_len: usize, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static, more: impl FnOnce(El) -> El) -> El {
    field_full(edit, key, placeholder, width, max_len, dim, access, PanelState::search_now, more)
}

/// [`field`] whose Enter does `submit` instead of searching with the editor.
#[allow(clippy::too_many_arguments)]
pub(super) fn field_submitting(edit: &TextEdit, key: String, placeholder: &'static str, width: f32, max_len: usize, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static, submit: fn(&mut PanelState)) -> El {
    field_full(edit, key, placeholder, width, max_len, dim, access, submit, |input| input)
}

#[allow(clippy::too_many_arguments)]
fn field_full(edit: &TextEdit, key: String, placeholder: &'static str, width: f32, max_len: usize, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static, submit: fn(&mut PanelState), more: impl FnOnce(El) -> El) -> El {
    let p = pal();
    let mut holder = el().h(22.0).px(6.0).well().center_y().opacity(if dim { 0.45 } else { 1.0 });
    holder = if width > 0.0 { holder.w(width) } else { holder.grow(1.0).shrink() };
    holder.child(more(
        text_input(edit, theme::NUM)
            .key(key)
            .label(placeholder)
            .single_line()
            .w_full()
            .color(p.text)
            .placeholder(placeholder, p.faint)
            .max_len(max_len)
            .on_edit(access)
            .on_focus_change(|s: &mut PanelState, on, _| {
                if on {
                    s.take_keys();
                }
            })
            .on_submit(move |s: &mut PanelState, tx| {
                submit(s);
                s.give_keys_back(tx);
            }),
    ))
}

/// Marks a number field whose text cannot be read, and so changes nothing.
pub(super) fn typed_number(field: El, unread: bool) -> El {
    if unread { field.border(1.0, pal().bad).help("This is not a number, so it is ignored") } else { field }
}

fn num_field(edit: &TextEdit, key: String, placeholder: &'static str, dim: bool, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static) -> El {
    let access = std::rc::Rc::new(access);
    let (read, clear) = (access.clone(), access.clone());
    let unread = is_unread(&edit.text, parse_num);
    let input = field_with(edit, key, placeholder, 48.0, 9, dim, edit_access(move |s: &mut PanelState| read(s)), move |input| {
        input
            // Up and down step the number, with Shift by ten; a right click empties the field.
            .on_input_key(move |s: &mut PanelState, ev: &KeyEvent, _| {
                let by = match ev.key {
                    Key::Up => 1.0,
                    Key::Down => -1.0,
                    _ => return false,
                };
                let edit = access(s);
                let Some(text) = stepped(&edit.text, if ev.mods.shift { by * 10.0 } else { by }) else { return false };
                edit.replace_text(text);
                true
            })
            .on_secondary_press(move |s: &mut PanelState, _, _| clear(s).clear())
    });
    typed_number(input, unread)
}

/// A typed number moved by `by`; a field with no number in it starts at zero, one with something
/// else is left alone.
fn stepped(text: &str, by: f64) -> Option<String> {
    let from = if text.trim().is_empty() { 0.0 } else { parse_num(text)? };
    Some(fmt_edit(from + by))
}

/// A small text button inside a row.
fn link(label: &str, key: String, hint: &str) -> El {
    let p = pal();
    row().key(key).h(20.0).px(6.0).radius(theme::R).center_y().hover_fill(p.raised).cursor(rune::Cursor::Pointer).role("button").label(hint).help(hint).child(text(label).font(theme::SMALL_STRONG).color(p.accent).a11y_hidden())
}

fn remove_button(key: String, hint: &str) -> El {
    theme::icon_button(&glyphs::CLOSE, hint).key(key).size(20.0, 20.0)
}

pub(super) fn query_section(s: &PanelState) -> El {
    let q = &s.query;
    let mut sec = col().w_full().gap(8.0);
    // How many rows are folded away.
    let mut folded = 0;

    if q.profiles.len() > 1 {
        let mut seg = theme::segments_track().w_full();
        for (i, name) in q.profiles.iter().enumerate() {
            let on = i == q.profile;
            seg = seg.child(
                el().key(format!("profile-{i}"))
                    .grow(1.0)
                    .h(24.0)
                    .center()
                    .segment(on)
                    .cursor(rune::Cursor::Pointer)
                    .role("tab")
                    .label(name.clone())
                    .checked(on)
                    .on_press(move |s: &mut PanelState| {
                        if s.query.profile != i {
                            s.query.profile = i;
                            let edits = s.edits();
                            s.bus.send(Cmd::Profile { generation: s.generation, profile: i, edits });
                        }
                    })
                    .child(theme::segment_text(name, on)),
            );
        }
        sec = sec.child(seg);
    }

    if let Some(ex) = &q.exchange {
        sec = sec.child(exchange_options(s, ex));
    }

    if !q.stats.is_empty() {
        let mut list = col().w_full().gap(1.0);
        if s.value.stats.iter().any(|m| m.level > 0) {
            list = list.child(legend().key("marks-legend"));
        }
        for (i, r) in q.stats.iter().enumerate() {
            if unfolded(s, &s.kept.stats, i, r.enabled, &s.value.stats) {
                list = list.child(stat_row(s, i));
            } else {
                folded += 1;
            }
        }
        sec = sec.child(list);
    }

    if q.groups.len() > 1 {
        let mut list = col().w_full().gap(1.0).child(theme::caption("Stat groups"));
        for g in 1..q.groups.len() {
            list = list.child(group_row(s, g));
        }
        sec = sec.child(list);
    }

    if !q.ranges.is_empty() {
        let mut list = col().w_full().gap(1.0);
        let before = folded;
        for (i, r) in q.ranges.iter().enumerate() {
            if unfolded(s, &s.kept.ranges, i, r.enabled, &s.value.ranges) {
                list = list.child(range_row(s, i));
            } else {
                folded += 1;
            }
        }
        if folded - before < q.ranges.len() {
            sec = sec.child(list);
        }
    }

    if !q.filters.is_empty() {
        let mut list = col().w_full().gap(1.0);
        let before = folded;
        for i in 0..q.filters.len() {
            if !unfolded(s, &s.kept.filters, i, q.filters[i].enabled, &[]) {
                folded += 1;
                continue;
            }
            list = list.child(filter_row(s, i));
            if s.picker == Some(Picker::FilterOption(i)) {
                let options: Vec<String> = q.filters[i].options.iter().map(|(_, t)| t.clone()).collect();
                let selected = q.filters[i].options.iter().position(|(id, _)| *id == q.filters[i].option);
                list = list.child(option_list(&format!("filter-{i}-opt"), &options, selected, move |s, n| {
                    let f = &mut s.query.filters[i];
                    if let Some((id, _)) = f.options.get(n) {
                        f.option = id.clone();
                        f.enabled = true;
                    }
                    s.picker = None;
                }));
            }
        }
        if folded - before < q.filters.len() {
            sec = sec.child(list);
        }
    }

    if !q.toggles.is_empty() || !q.choices.is_empty() {
        let mut chips = row().w_full().gap(5.0).flex_wrap();
        for (i, t) in q.toggles.iter().enumerate() {
            if !unfolded(s, &s.kept.toggles, i, t.state.is_some(), &[]) {
                folded += 1;
                continue;
            }
            let toggle_help = if t.id == "collapse" { "Click to toggle on or off" } else { "Click to cycle: any, yes, no" };
            chips = chips.child(theme::chip(&t.label, t.state).key(format!("toggle-{}", t.id)).help(toggle_help).on_press(move |s: &mut PanelState| {
                let t = &mut s.query.toggles[i];
                // "One listing per seller" is on or off; the others are any → yes → no → any.
                t.state = match (t.id.as_str(), t.state) {
                    ("collapse", None) => Some(true),
                    ("collapse", _) => None,
                    (_, None) => Some(true),
                    (_, Some(true)) => Some(false),
                    (_, Some(false)) => None,
                };
            }));
        }
        for (i, c) in q.choices.iter().enumerate() {
            if c.options.len() < 2 {
                continue;
            }
            if !unfolded(s, &s.kept.choices, i, c.selected != 0, &[]) {
                folded += 1;
                continue;
            }
            let label = format!("{}: {}", c.label, c.options.get(c.selected).map(String::as_str).unwrap_or("—"));
            let open = s.picker == Some(Picker::Choice(i));
            chips = chips.child(
                theme::chip(&label, if open || c.selected != 0 { Some(true) } else { None })
                    .key(format!("choice-{}", c.id))
                    .help("Click to choose")
                    .on_press(move |s: &mut PanelState| s.picker = if s.picker == Some(Picker::Choice(i)) { None } else { Some(Picker::Choice(i)) }),
            );
        }
        sec = sec.child(chips);
        if let Some(Picker::Choice(i)) = s.picker
            && let Some(c) = q.choices.get(i)
        {
            sec = sec.child(option_list(&format!("choice-{}-opt", c.id), &c.options, Some(c.selected), move |s, n| {
                if let Some(c) = s.query.choices.get_mut(i) {
                    c.selected = n;
                }
                s.picker = None;
            }));
        }
    }

    if !q.bulk {
        // What was typed counts too: it limits the next search before the engine has it.
        let typed = [&s.price_edits.0, &s.price_edits.1, &s.account_edit].iter().any(|e| !e.text.trim().is_empty());
        let priced = typed || q.price_min.is_some() || q.price_max.is_some() || !q.account.is_empty();
        if s.show_more || priced {
            sec = sec.child(price_row(s));
        }
        let mut links = row().w_full().gap(6.0);
        if folded > 0 || s.show_all_stats {
            let label = if s.show_all_stats { "Show less".to_owned() } else { format!("Show {folded} more") };
            let hint = if s.show_all_stats { "Show only ticked filters and the item's own stats" } else { "Show all searchable properties: totals, item level, quality, sockets, requirements…" };
            links = links.child(link(&label, "query-all".into(), hint).on_press(|s: &mut PanelState| s.show_all_stats = !s.show_all_stats));
        }
        sec = sec.child(
            links.child(
                link(if s.show_more { "Fewer options" } else { "Add a stat, a group or a filter…" }, "query-more".into(), "Price bounds, seller account, extra stats, stat groups and all trade site filters")
                    .on_press(|s: &mut PanelState| s.show_more = !s.show_more),
            ),
        );
        if s.show_more {
            sec = sec.child(add_stat(s)).child(add_group(s)).child(add_filter(s));
        }
    }
    sec
}

/// What the marks beside the checkboxes mean.
fn legend() -> El {
    let mut line = row().w_full().h(18.0).px(6.0).gap(4.0).center_y();
    for (level, says) in [(3, "sets the price"), (2, "adds to price"), (1, "minor")] {
        line = line.child(theme::pips(level)).child(text(says).font(theme::SMALL).color(pal().faint).mr(8.0));
    }
    line
}

/// The mark of one row: how much it matters, and why on hover.
fn mark(m: Option<&Mark>) -> El {
    let Some(m) = m.filter(|m| !m.why.is_empty()) else { return theme::pips(0) };
    let word = match m.level {
        3 => "Sets the price",
        2 => "Adds to the price",
        1 => "Minor",
        _ => "Hardly matters",
    };
    theme::pips(m.level).help(format!("{word}. {}", m.why))
}

/// A wrapped list of options to pick one from.
fn option_list(key: &str, options: &[String], selected: Option<usize>, pick: impl Fn(&mut PanelState, usize) + Clone + 'static) -> El {
    let mut list = row().key(key.to_owned()).w_full().padding(6.0).gaps(4.0, 4.0).flex_wrap().well();
    for (n, label) in options.iter().enumerate() {
        let pick = pick.clone();
        list = list.child(theme::chip(label, (selected == Some(n)).then_some(true)).key(format!("{key}-{n}")).on_press(move |s: &mut PanelState| pick(s, n)));
    }
    list
}

fn exchange_options(s: &PanelState, ex: &ExchangeOptions) -> El {
    let p = pal();
    col().w_full().gap(6.0)
        .child(
            row().w_full().gap(6.0).center_y()
                .child(text("Pay with").font(theme::SMALL).color(p.muted))
                .child(field(&s.bulk_have, "bulk-have".into(), "chaos, divine", 0.0, 80, false, |s: &mut PanelState| &mut s.bulk_have))
                .child(text("Quantity").font(theme::SMALL).color(p.muted))
                .child(typed_number(
                    field_with(&s.bulk_qty, "bulk-qty".into(), "1 lot", 60.0, 7, false, |s: &mut PanelState| &mut s.bulk_qty, |input| input.on_input_change(|s: &mut PanelState, _| s.bulk_qty_typed = true)),
                    is_unread(&s.bulk_qty.text, parse_count),
                )),
        )
        .child(
            row().w_full().gap(5.0).flex_wrap()
                .child(theme::chip("Include low stock", ex.include_unfulfillable.then_some(true)).key("bulk-short").help("Also list sellers who cannot fill a whole lot").on_press(|s: &mut PanelState| {
                    if let Some(x) = s.query.exchange.as_mut() {
                        x.include_unfulfillable = !x.include_unfulfillable;
                    }
                }))
                .child(theme::chip("One offer per seller", ex.collapse.then_some(true)).key("bulk-collapse").help("Show only the best offer from each seller").on_press(|s: &mut PanelState| {
                    if let Some(x) = s.query.exchange.as_mut() {
                        x.collapse = !x.collapse;
                    }
                })),
        )
}

fn stat_row(s: &PanelState, i: usize) -> El {
    let p = pal();
    let r = &s.query.stats[i];
    let (min, max) = &s.stat_edits[i];
    let on = r.enabled && r.searchable;
    let text_color = if !r.searchable {
        p.faint
    } else if on {
        p.text
    } else {
        p.muted
    };
    let mut label = row().grow(1.0).shrink().gap(6.0).center_y();
    label = label.child(theme::checkbox(on, r.searchable)).child(mark(s.value.stats.get(i)));
    label = label.child(el().w(3.0).h(14.0).radius(1.5).fill(theme::kind_color(&r.kind).alpha(if r.searchable { 0.9 } else { 0.3 })).help(theme::kind_label(&r.kind).to_owned()));
    label = label.child(text(r.text.clone()).font(theme::BODY).color(text_color).truncate().grow(1.0).help_when_truncated(r.text.clone()));
    // The item's own value and the range it could have rolled in.
    if !r.have.is_empty() {
        let (shown, hint) = if r.roll.is_empty() { (r.have.clone(), format!("This item has {}", r.have)) } else { (format!("{} ({})", r.have, r.roll), format!("This item has {}; the modifier rolls {}", r.have, r.roll)) };
        label = label.child(text(shown).font(theme::SMALL).color(p.faint).help(hint));
    }
    if !r.tier.is_empty() {
        label = label.child(text(r.tier.clone()).font(theme::SMALL_STRONG).color(if r.tier == "T1" { p.accent } else { p.faint }));
    }
    let mut line = row().w_full().h(26.0).gap(6.0).center_y();
    if r.searchable {
        label = label.cursor(rune::Cursor::Pointer).on_press(move |s: &mut PanelState| {
            let r = &mut s.query.stats[i];
            r.enabled = !r.enabled;
        });
    }
    line = line.child(label);
    if r.searchable {
        line = line
            .child(num_field(min, format!("stat-{i}-min"), "min", !on, edit_access(move |s: &mut PanelState| &mut s.stat_edits[i].0)))
            .child(num_field(max, format!("stat-{i}-max"), "max", !on, edit_access(move |s: &mut PanelState| &mut s.stat_edits[i].1)));
    }
    if r.custom {
        line = line.child(remove_button(format!("stat-{i}-remove"), "Remove this stat from the search").on_press(move |s: &mut PanelState| s.op(QueryOp::RemoveStat(i))));
    }
    let mut cell = col().key(format!("stat-{i}")).w_full().px(6.0).radius(theme::R).hover_fill(p.surface).child(line);
    if !r.searchable {
        let why = if r.reason.is_empty() { "No matching trade filter for this modifier" } else { r.reason.as_str() };
        cell = cell.child(text(why.to_owned()).font(theme::SMALL).color(p.faint).wrap().pl(60.0).pb(4.0));
    } else if s.query.groups.len() > 1 {
        // Which group the stat counts in, and its weight where the group weighs its stats.
        let groups = s.query.groups.len();
        let g = r.group.min(groups - 1);
        let name = if g == 0 { "All of (default)".to_owned() } else { format!("Group {} · {}", g + 1, s.query.groups[g].label) };
        let mut sub = row().w_full().gap(6.0).center_y().pl(60.0).pb(4.0).child(
            theme::chip(&name, (g > 0).then_some(true)).key(format!("stat-{i}-group")).help("Click to move this stat to the next group").on_press(move |s: &mut PanelState| s.op(QueryOp::StatGroup { stat: i, group: (g + 1) % groups })),
        );
        if s.query.groups[g].weighted {
            sub = sub.child(text("Weight").font(theme::SMALL).color(p.muted)).child(num_field(&s.weight_edits[i], format!("stat-{i}-weight"), "1", !on, edit_access(move |s: &mut PanelState| &mut s.weight_edits[i])));
        }
        cell = cell.child(sub);
    }
    cell
}

fn group_row(s: &PanelState, g: usize) -> El {
    let p = pal();
    let r = &s.query.groups[g];
    let (min, max) = &s.group_edits[g];
    let kinds = s.query.group_kinds.len().max(1);
    let kind = r.kind;
    let members = s.query.stats.iter().filter(|x| x.group == g).count();
    let mut line = row().key(format!("group-{g}")).w_full().h(26.0).px(6.0).gap(6.0).center_y().radius(theme::R).hover_fill(p.surface)
        .child(
            row().gap(6.0).center_y().cursor(rune::Cursor::Pointer).on_press(move |s: &mut PanelState| s.query.groups[g].enabled = !s.query.groups[g].enabled)
                .child(theme::checkbox(r.enabled, true))
                .child(text(format!("Group {}", g + 1)).font(theme::BODY).color(if r.enabled { p.text } else { p.muted })),
        )
        .child(theme::chip(&r.label, Some(true)).key(format!("group-{g}-kind")).help("Click to change how the group's stats combine").on_press(move |s: &mut PanelState| s.op(QueryOp::GroupKind { group: g, kind: (kind + 1) % kinds })))
        .child(text(match members {
            0 => "no stats yet".to_owned(),
            1 => "1 stat".to_owned(),
            n => format!("{n} stats"),
        }).font(theme::SMALL).color(p.faint).grow(1.0).shrink().truncate());
    if r.has_value {
        line = line
            .child(num_field(min, format!("group-{g}-min"), "min", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.group_edits[g].0)))
            .child(num_field(max, format!("group-{g}-max"), "max", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.group_edits[g].1)));
    }
    line.child(remove_button(format!("group-{g}-remove"), "Remove this group; its stats go back to the default group").on_press(move |s: &mut PanelState| s.op(QueryOp::RemoveGroup(g))))
}

fn range_row(s: &PanelState, i: usize) -> El {
    let p = pal();
    let r = &s.query.ranges[i];
    let (min, max) = &s.range_edits[i];
    let label = row()
        .grow(1.0)
        .shrink()
        .gap(6.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut PanelState| {
            let r = &mut s.query.ranges[i];
            r.enabled = !r.enabled;
        })
        .child(theme::checkbox(r.enabled, true))
        .child(mark(s.value.ranges.get(i)))
        .child(el().w(3.0).h(14.0))
        .child(text(r.label.clone()).font(theme::BODY).color(if r.enabled { p.text } else { p.muted }).truncate().grow(1.0));
    row()
        .key(format!("range-{}", r.id))
        .w_full()
        .h(26.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(theme::R)
        .hover_fill(p.surface)
        .child(label)
        .child(num_field(min, format!("range-{i}-min"), "min", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.range_edits[i].0)))
        .child(num_field(max, format!("range-{i}-max"), "max", !r.enabled, edit_access(move |s: &mut PanelState| &mut s.range_edits[i].1)))
}

/// One filter from the trade site's list, with the editor its kind needs.
fn filter_row(s: &PanelState, i: usize) -> El {
    let p = pal();
    let f = &s.query.filters[i];
    let e = &s.filter_edits[i];
    let dim = !f.enabled;
    let mut name = text(f.label.clone()).font(theme::BODY).color(if f.enabled { p.text } else { p.muted }).truncate().grow(1.0).help_when_truncated(f.label.clone());
    if !f.tip.is_empty() {
        name = name.help(f.tip.clone());
    }
    let mut label = row().grow(1.0).shrink().gap(6.0).center_y().cursor(rune::Cursor::Pointer).on_press(move |s: &mut PanelState| s.query.filters[i].enabled = !s.query.filters[i].enabled).child(theme::checkbox(f.enabled, true)).child(theme::pips(0)).child(el().w(3.0).h(14.0)).child(name);
    if let Some(v) = f.item_value {
        label = label.child(text(fmt_amount(v)).font(theme::SMALL).color(p.faint).help("This item's own value"));
    }
    let mut line = row().key(format!("filter-{}-{}-{i}", f.group, f.id)).w_full().min_h(26.0).px(6.0).gap(6.0).center_y().radius(theme::R).hover_fill(p.surface).child(label);
    let min_max = |line: El| {
        line.child(num_field(&e.min, format!("filter-{i}-min"), "min", dim, edit_access(move |s: &mut PanelState| &mut s.filter_edits[i].min)))
            .child(num_field(&e.max, format!("filter-{i}-max"), "max", dim, edit_access(move |s: &mut PanelState| &mut s.filter_edits[i].max)))
    };
    let option_chip = || {
        let chosen = f.options.iter().find(|(id, _)| *id == f.option).map(|(_, t)| t.as_str()).unwrap_or("Any");
        let open = s.picker == Some(Picker::FilterOption(i));
        theme::chip(chosen, (open || !f.option.is_empty()).then_some(true)).key(format!("filter-{i}-option")).help("Click to choose").on_press(move |s: &mut PanelState| s.picker = if s.picker == Some(Picker::FilterOption(i)) { None } else { Some(Picker::FilterOption(i)) })
    };
    line = match f.editor {
        FilterEditor::Range => min_max(line),
        FilterEditor::Option => line.child(option_chip()),
        FilterEditor::OptionRange => min_max(line.child(option_chip())),
        FilterEditor::Sockets => {
            let mut line = line;
            for (n, (letter, hint)) in [("R", "Red"), ("G", "Green"), ("B", "Blue"), ("W", "White")].into_iter().enumerate() {
                line = line.child(field(&e.sockets[n], format!("filter-{i}-socket-{n}"), letter, 26.0, 2, dim, edit_access(move |s: &mut PanelState| &mut s.filter_edits[i].sockets[n])).help(hint));
            }
            min_max(line)
        }
        FilterEditor::Input => line.child(field(&e.text, format!("filter-{i}-text"), "value", 150.0, 80, dim, edit_access(move |s: &mut PanelState| &mut s.filter_edits[i].text))),
        FilterEditor::KnownItem => line.child(field(&e.text, format!("filter-{i}-text"), "item name", 150.0, 80, dim, edit_access(move |s: &mut PanelState| &mut s.filter_edits[i].text))),
    };
    line.child(remove_button(format!("filter-{i}-remove"), "Remove this filter").on_press(move |s: &mut PanelState| s.op(QueryOp::RemoveFilter(i))))
}

fn price_row(s: &PanelState) -> El {
    let p = pal();
    row().key("price-bounds").w_full().h(26.0).px(6.0).gap(6.0).center_y()
        .child(text("Price").font(theme::BODY).color(p.muted))
        .child(num_field(&s.price_edits.0, "price-min".into(), "min", false, |s: &mut PanelState| &mut s.price_edits.0))
        .child(num_field(&s.price_edits.1, "price-max".into(), "max", false, |s: &mut PanelState| &mut s.price_edits.1))
        .child(text("Seller").font(theme::BODY).color(p.muted).pl(6.0))
        .child(field(&s.account_edit, "seller-account".into(), "account name", 0.0, 60, false, |s: &mut PanelState| &mut s.account_edit))
}

/// A search box that does not start a trade search on Enter: Enter does `submit` (takes the
/// first of what it found).
fn finder(edit: &TextEdit, key: &'static str, placeholder: &'static str, access: impl for<'a> Fn(&'a mut PanelState) -> &'a mut TextEdit + 'static, changed: fn(&mut PanelState), submit: fn(&mut PanelState)) -> El {
    let p = pal();
    el().w_full().h(24.0).px(8.0).well().center_y().child(
        text_input(edit, theme::BODY)
            .key(key)
            .label(placeholder)
            .single_line()
            .w_full()
            .color(p.text)
            .placeholder(placeholder, p.faint)
            .max_len(80)
            .on_edit(access)
            .on_focus_change(|s: &mut PanelState, on, _| {
                if on {
                    s.take_keys();
                }
            })
            .on_input_change(move |s: &mut PanelState, _| changed(s))
            // Without its own, Enter would press the panel's Search button.
            .on_submit(move |s: &mut PanelState, _| submit(s)),
    )
}

fn hit_row(key: String, label: String, note: String, kind: Option<&str>) -> El {
    let p = pal();
    let mut line = row().key(key).w_full().min_h(22.0).px(6.0).gap(6.0).center_y().radius(theme::R).hover_fill(p.raised).cursor(rune::Cursor::Pointer).role("button").label(label.clone());
    if let Some(kind) = kind {
        line = line.child(el().w(3.0).h(12.0).radius(1.5).fill(theme::kind_color(kind)));
    }
    line = line.child(text(label).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink().a11y_hidden());
    if !note.is_empty() {
        line = line.child(text(note).font(theme::CAPTION).color(p.faint).a11y_hidden());
    }
    line
}

fn add_stat(s: &PanelState) -> El {
    let p = pal();
    let mut c = col().w_full().gap(4.0).child(theme::caption("Add a stat")).child(finder(&s.stat_search, "stat-search", "Search stats, e.g. maximum life", |s: &mut PanelState| &mut s.stat_search, |s| {
        s.stat_enter = false;
        s.bus.send(Cmd::StatSearch { generation: s.generation, text: s.stat_search.text.trim().to_owned() });
    }, PanelState::add_first_stat));
    if !s.stat_hits.is_empty() {
        let mut list = col().w_full().padding(3.0).radius(theme::R).border(1.0, p.border);
        for (n, h) in s.stat_hits.iter().enumerate() {
            let (id, option) = (h.id.clone(), h.option);
            list = list.child(hit_row(format!("stat-hit-{n}"), h.text.clone(), theme::kind_label(&h.kind).to_owned(), Some(&h.kind)).on_press(move |s: &mut PanelState| s.op(QueryOp::AddStat(id.clone(), option))));
        }
        c = c.child(list);
    } else if s.no_stat_found() {
        c = c.child(text("No matching stats found.").font(theme::SMALL).color(p.faint));
    }
    c
}

fn add_group(s: &PanelState) -> El {
    let mut chips = row().w_full().gap(5.0).flex_wrap();
    for (k, name) in s.query.group_kinds.iter().enumerate() {
        chips = chips.child(theme::chip(&format!("+ {name}"), None).key(format!("add-group-{k}")).help("Add a stat group of this kind, then move stats into it").on_press(move |s: &mut PanelState| s.op(QueryOp::AddGroup(k))));
    }
    col().w_full().gap(4.0).child(theme::caption("Add a stat group")).child(chips)
}

/// Filters of the catalog matching what was typed: every word, in the name or its section.
pub(super) fn filter_matches<'a>(catalog: &'a [FilterChoice], typed: &str) -> Vec<&'a FilterChoice> {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    catalog.iter().filter(|f| words.iter().all(|w| f.label.to_lowercase().contains(w) || f.section.to_lowercase().contains(w))).take(30).collect()
}

fn add_filter(s: &PanelState) -> El {
    let p = pal();
    let mut c = col().w_full().gap(4.0).child(theme::caption("Add a filter"));
    if s.filter_catalog.is_empty() {
        return c.child(text("The trade site's filter list has not loaded yet. It is fetched when a price check starts; see Settings → System if it keeps failing.").font(theme::SMALL).color(p.faint).wrap());
    }
    c = c.child(finder(&s.filter_search, "filter-search", "Search trade filters, e.g. sockets, heist, armour", |s: &mut PanelState| &mut s.filter_search, |_| {}, |s| {
        let first = filter_matches(&s.filter_catalog, s.filter_search.text.trim()).first().map(|h| (h.group.clone(), h.id.clone()));
        if let Some((group, id)) = first {
            s.filter_search = TextEdit::new("");
            s.op(QueryOp::AddFilter { group, id });
        }
    }));
    let typed = s.filter_search.text.trim();
    let hits = filter_matches(&s.filter_catalog, typed);
    if !hits.is_empty() {
        let mut list = col().w_full().padding(3.0).radius(theme::R).border(1.0, p.border);
        for (n, h) in hits.into_iter().enumerate() {
            let (group, id) = (h.group.clone(), h.id.clone());
            list = list.child(hit_row(format!("filter-hit-{n}"), h.label.clone(), h.section.clone(), None).on_press(move |s: &mut PanelState| {
                s.filter_search = TextEdit::new("");
                s.op(QueryOp::AddFilter { group: group.clone(), id: id.clone() });
            }));
        }
        c = c.child(list);
    } else if !typed.is_empty() {
        c = c.child(text("No matching filters found.").font(theme::SMALL).color(p.faint));
    }
    c
}

// ------------------------------------------------------------------ results

pub(super) fn results(s: &PanelState, market: bool) -> El {
    let p = pal();
    let v = if market { &s.market } else { &s.search };
    let open = s.open_rows[usize::from(market)];
    let mut c = col().w_full().gap(6.0);
    for (n, (note, tone)) in v.notes.iter().enumerate() {
        let color = if *tone == Tone::Neutral { p.muted } else { theme::tone_color(*tone) };
        c = c.child(text(note.clone()).key(format!("{}note-{n}", if market { "m" } else { "" })).font(theme::SMALL).color(color).wrap());
    }
    if v.histogram.iter().filter(|b| b.count > 0).count() > 1 {
        c = c.child(histogram(v));
    }
    if !v.listings.is_empty() {
        let mut list = col().w_full().radius(theme::R).border(1.0, p.border).clip_rounded(theme::R);
        for (i, l) in v.listings.iter().enumerate() {
            list = list.child(listing_row(l, i, market, open == Some(i)));
        }
        c = c.child(list);
    }
    if v.can_load_more {
        let loading = v.status == SearchStatus::Loading;
        let label = if loading { "Loading…".to_owned() } else { format!("Load more ({} remaining)", v.remaining) };
        c = c.child(
            theme::button(&label, Btn::Ghost)
                .key(if market { "market-load-more" } else { "load-more" })
                .self_center()
                .on_press(move |s: &mut PanelState| {
                    let view = if market { &mut s.market } else { &mut s.search };
                    if view.status != SearchStatus::Loading {
                        view.status = SearchStatus::Loading;
                        s.bus.send(Cmd::LoadMore { generation: if market { u64::MAX } else { s.generation } });
                    }
                }),
        );
    }
    if v.not_returned > 0 {
        let more = if v.not_returned == 1 { "1 more listing matches".to_owned() } else { format!("{} more listings match", v.not_returned) };
        c = c.child(text(format!("{more}, but the trade site only returns the first {}. Narrow the search to reach them.", v.total.saturating_sub(v.not_returned))).font(theme::SMALL).color(p.faint).wrap());
    }
    c
}

fn histogram(v: &SearchView) -> El {
    let p = pal();
    let max = v.histogram.iter().map(|b| b.count).max().unwrap_or(1).max(1) as f32;
    let mut bars = row().w_full().h(44.0).gap(3.0).items_end();
    for b in &v.histogram {
        let t = b.count as f32 / max;
        // A price nobody asks leaves only the base line.
        let (h, alpha) = if b.count == 0 { (1.0, 0.15) } else { ((3.0 + t * 25.0).round(), 0.3 + 0.55 * t) };
        bars = bars.child(
            col().grow(1.0).shrink().gap(2.0).items_center().justify_end().h_full()
                .help(b.help.clone())
                .child(el().w_full().h(h).radius(if b.count == 0 { 0.0 } else { 2.0 }).fill(p.accent.alpha(alpha)))
                .child(text(b.label.clone()).font(theme::CAPTION).color(p.faint).truncate()),
        );
    }
    col().w_full().gap(2.0).child(text(v.histogram_title.clone()).font(theme::SMALL).color(p.muted)).child(bars)
}

fn act(market: bool, row: usize, offer: usize, act: ListingAct) -> impl Fn(&mut PanelState) + 'static {
    move |s: &mut PanelState| s.bus.send(Cmd::Listing { generation: if market { u64::MAX } else { s.generation }, row, offer, act })
}

fn listing_row(l: &ListingRow, i: usize, market: bool, open: bool) -> El {
    let p = pal();
    let prefix = if market { "mlisting" } else { "listing" };
    let dot = match l.presence {
        Presence::Online => p.good,
        Presence::Afk => p.warn,
        Presence::Offline => p.faint,
    };
    let mut price = row().w(104.0).gap(5.0).justify_end().items_end();
    if l.count > 1 {
        price = price.child(text(format!("×{}", l.count)).font(theme::SMALL).color(p.faint).mb(1.0).help(format!("{} listings by this seller at this price", l.count)));
    }
    price = match &l.price {
        Some(m) => price.child(theme::money(m, false)),
        None => price.child(text("no price").font(theme::SMALL).color(p.faint)),
    };
    let who = if l.character.is_empty() { l.seller.clone() } else { l.character.clone() };
    let mut main = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .gap(8.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .role("button")
        .label(if open { "Hide listing details" } else { "Show listing details" })
        .on_press(move |s: &mut PanelState| {
            let slot = &mut s.open_rows[usize::from(market)];
            *slot = if *slot == Some(i) { None } else { Some(i) };
        })
        .child(price)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot).help(match l.presence {
            Presence::Online => "Online",
            Presence::Afk => "AFK",
            Presence::Offline => "Offline",
        }));
    if l.instant {
        main = main.child(icon(&theme::ICON_BOLT, 11.0).color(p.accent).help("Instant buyout"));
    }
    // Where the rows are different items the name matters more than who sells it.
    main = if l.name.is_empty() {
        main.child(text(who.clone()).font(theme::BODY).color(p.text).truncate().grow(1.0).help_when_truncated(l.seller.clone()))
    } else {
        main.child(text(l.name.clone()).font(theme::BODY).color(theme::rarity_color(l.rarity)).truncate().grow(1.0).help(format!("{} · sold by {who}", l.name)))
    };
    if l.gone {
        main = main.child(text("gone").font(theme::SMALL_STRONG).color(p.bad).help("Sold or removed since the search"));
    } else if !l.detail.is_empty() {
        main = main.child(text(l.detail.clone()).font(theme::SMALL).color(p.muted).truncate().max_w(120.0));
    }
    if let Some(fee) = l.fee {
        main = main.child(text(format!("{fee}g")).font(theme::SMALL).color(p.warn).help(format!("The merchant takes {fee} gold for this purchase")));
    }
    main = main.child(text(l.age.clone()).font(theme::SMALL).color(p.faint).w(26.0).align(rune::Align::End));
    let offer = l.offers.first().map(|o| o.index).unwrap_or(0);
    let button = if l.gone {
        el().w(24.0)
    } else {
        match l.action {
            RowAction::Travel => theme::icon_button(&theme::ICON_HOME, "Travel to the seller's hideout to buy it").key(format!("{prefix}-act-{i}")).on_press(act(market, i, offer, ListingAct::Best)),
            RowAction::DirectWhisper => theme::icon_button(&theme::ICON_CHAT, "Whisper the seller through the trade site").key(format!("{prefix}-act-{i}")).on_press(act(market, i, offer, ListingAct::Best)),
            RowAction::Whisper if l.can_whisper => theme::icon_button(&theme::ICON_CHAT, "Whisper the seller in game chat").key(format!("{prefix}-act-{i}")).on_press(act(market, i, offer, ListingAct::Best)),
            _ => theme::icon_button(&theme::ICON_EXTERNAL, "Open on the trade site").key(format!("{prefix}-act-{i}")).on_press(act(market, i, offer, ListingAct::Site)),
        }
    };
    let head = row().w_full().h(27.0).px(8.0).gap(8.0).center_y().hover_fill(p.raised).child(main).child(button);
    let mut cell = col().key(format!("{prefix}-{i}")).w_full().fill(if i % 2 == 1 { p.surface.alpha(0.55) } else { rune::Color::TRANSPARENT }).opacity(if l.gone { 0.55 } else { 1.0 }).child(head);
    if l.confirm {
        cell = cell.child(
            row().key(format!("{prefix}-confirm-{i}")).w_full().px(10.0).py(6.0).gap(8.0).center_y().fill(p.warn.alpha(0.12))
                .child(text("The trade site asks you to confirm before it moves your character to this hideout.").font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink())
                .child(theme::button("Travel", Btn::Primary).key(format!("{prefix}-confirm-yes-{i}")).on_press(act(market, i, offer, ListingAct::Confirm)))
                .child(theme::button("Cancel", Btn::Ghost).key(format!("{prefix}-confirm-no-{i}")).on_press(act(market, i, offer, ListingAct::Cancel))),
        );
    }
    if open {
        cell = cell.child(listing_detail(l, i, market, prefix));
    }
    cell
}

/// Everything else the listing says, and the other things that can be done with it.
fn listing_detail(l: &ListingRow, i: usize, market: bool, prefix: &str) -> El {
    let p = pal();
    let mut d = col().w_full().px(10.0).pt(2.0).pb(8.0).gap(2.0);
    if !l.name.is_empty() {
        d = d.child(text(l.name.clone()).font(theme::BODY_STRONG).color(theme::rarity_color(l.rarity)).wrap());
    }
    for o in &l.offers {
        let stock = o.stock.map(|n| format!(" · stock {n}")).unwrap_or_default();
        let lots = if o.lots == 0 {
            "Stock does not cover one lot".to_owned()
        } else {
            format!("{} lot{}: get {} for {} {}", o.lots, if o.lots == 1 { "" } else { "s" }, fmt_amount(o.receive), fmt_amount(o.pay), currency_short(&o.pay_currency))
        };
        // Two lines an offer: the rate and the stock, then what buying the wanted quantity comes to.
        let mut rate = row().w_full().min_h(22.0).gap(6.0).center_y()
            .child(theme::money(&o.unit, false))
            .child(text(format!("each · {}{stock}", o.ratio)).font(theme::SMALL).color(p.muted).truncate().grow(1.0).shrink().min_w(0.0));
        if o.lots > 0 && !l.gone {
            rate = rate.child(link("Whisper", format!("{prefix}-{i}-offer-{}-whisper", o.index), "Whisper the seller for exactly these amounts").on_press(act(market, i, o.index, ListingAct::Best)));
        }
        let line = col().key(format!("{prefix}-{i}-offer-{}", o.index)).w_full().pb(3.0)
            .child(rate)
            .child(text(lots).font(theme::SMALL).color(if o.covers { p.text } else { p.warn }).wrap().w_full().help(if o.covers { "Whole lots that fill the quantity you asked for" } else { "The seller's stock is short of the quantity you asked for" }));
        d = d.child(line);
    }
    for (kind, line) in &l.lines {
        d = d.child(match kind.as_str() {
            "info" => text(line.clone()).font(theme::SMALL).color(p.faint).wrap(),
            "prop" => text(line.clone()).font(theme::SMALL).color(p.muted).wrap(),
            kind => row().w_full().gap(6.0).items_start()
                .child(el().w(3.0).h(12.0).radius(1.5).fill(theme::kind_color(kind)).mt(1.0).help(theme::kind_label(kind).to_owned()))
                .child(text(line.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink()),
        });
    }
    let mut more = row().w_full().gap(4.0).pt(2.0);
    if l.can_whisper && !l.gone && matches!(l.action, RowAction::Travel | RowAction::DirectWhisper) && l.offers.is_empty() {
        more = more.child(link("Whisper in chat", format!("{prefix}-{i}-chat"), "Paste the listing's whisper into game chat instead").on_press(act(market, i, 0, ListingAct::Chat)));
    }
    more = more.child(link("Trade site", format!("{prefix}-{i}-site"), "Open this search on the trade site").on_press(act(market, i, 0, ListingAct::Site))).child(spacer());
    d.child(more)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::Bus;

    #[test]
    fn typed_values_travel_with_the_search() {
        let mut s = PanelState::new(Bus::dead());
        let q = QueryView {
            stats: vec![StatRow { text: "+# to maximum Life".into(), enabled: true, min: Some(90.0), searchable: true, group: 1, weight: Some(2.0), ..Default::default() }],
            groups: vec![StatGroupRow { label: "And".into(), enabled: true, ..Default::default() }, StatGroupRow { kind: 4, label: "Weighted Sum".into(), has_value: true, weighted: true, min: Some(150.0), enabled: true, ..Default::default() }],
            filters: vec![
                FilterRow { group: "socket_filters".into(), id: "sockets".into(), editor: FilterEditor::Sockets, enabled: true, min: Some(6.0), sockets: [Some(3), None, Some(1), None], ..Default::default() },
                FilterRow { group: "misc_filters".into(), id: "enchanted".into(), editor: FilterEditor::Option, enabled: true, option: "true".into(), ..Default::default() },
            ],
            price_max: Some(80.0),
            account: "Seller#1".into(),
            ..Default::default()
        };
        s.set_item(3, ItemView::default(), q);
        // The user types a red socket count of 4, a group minimum and a price floor.
        s.filter_edits[0].sockets[0] = TextEdit::new("4");
        s.group_edits[1].0 = TextEdit::new("200");
        s.price_edits.0 = TextEdit::new("12,5");
        s.query.filters[1].option = "false".into();
        let e = s.edits();
        assert_eq!(e.weights, vec![Some(2.0)]);
        assert_eq!(e.groups, vec![(true, None, None), (true, Some(200.0), None)]);
        assert_eq!(e.filters[0], FilterEdit { enabled: true, min: Some(6.0), max: None, option: String::new(), text: String::new(), sockets: [Some(4), None, Some(1), None] });
        assert_eq!(e.filters[1].option, "false");
        assert_eq!((e.price_min, e.price_max, e.account.as_str()), (Some(12.5), Some(80.0), "Seller#1"));
        assert!(e.exchange.is_none(), "not a bulk item");
    }

    /// Enter in "Add a stat" adds the first stat found for what is typed, even when the stats
    /// for it are still on their way, and never one found for earlier text.
    #[test]
    fn enter_adds_the_first_stat_found_for_the_typed_text() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut s = PanelState::new(Bus(tx));
        let added = |rx: &std::sync::mpsc::Receiver<crate::bus::Msg>| -> Vec<String> {
            rx.try_iter().filter_map(|m| match m {
                crate::bus::Msg::Cmd(Cmd::QueryOp { op: QueryOp::AddStat(id, _), .. }) => Some(id),
                _ => None,
            }).collect()
        };
        let hit = |id: &str| StatHit { id: id.into(), option: None, text: id.into(), kind: "explicit".into() };
        s.set_stat_hits("life".into(), vec![hit("life")]);
        s.stat_search = TextEdit::new("mana");
        s.add_first_stat();
        assert!(added(&rx).is_empty(), "the stats shown are for “life”");
        s.set_stat_hits("mana".into(), vec![hit("mana"), hit("mana regen")]);
        assert_eq!(added(&rx), ["mana"]);
        s.add_first_stat();
        assert_eq!(added(&rx), ["mana"]);
        s.set_stat_hits("mana".into(), vec![hit("mana")]);
        assert!(added(&rx).is_empty(), "one Enter adds one stat");
    }

    #[test]
    fn no_stat_is_said_to_match_only_once_the_answer_is_there() {
        let mut s = PanelState::new(Bus::dead());
        assert!(!s.no_stat_found());
        s.stat_search = TextEdit::new("life ");
        assert!(!s.no_stat_found(), "still being looked up");
        s.set_stat_hits("life".into(), Vec::new());
        assert!(s.no_stat_found());
        s.stat_search = TextEdit::new("lif");
        assert!(!s.no_stat_found(), "the answer is for “life”");
    }

    #[test]
    fn bulk_items_send_their_exchange_options() {
        let mut s = PanelState::new(Bus::dead());
        let q = QueryView { bulk: true, exchange: Some(ExchangeOptions { have: "chaos".into(), quantity: None, include_unfulfillable: false, collapse: true }), ..Default::default() };
        s.bulk_qty_typed = true;
        s.set_item(4, ItemView::default(), q);
        assert_eq!(s.bulk_have.text, "chaos");
        assert!(!s.edits().quantity_typed, "a new search starts untyped");
        s.bulk_qty = TextEdit::new(" 40 ");
        s.bulk_have = TextEdit::new("chaos, divine");
        assert_eq!(s.edits().exchange, Some(ExchangeOptions { have: "chaos, divine".into(), quantity: Some(40), include_unfulfillable: false, collapse: true }));
        s.bulk_qty = TextEdit::new("0");
        assert_eq!(s.edits().exchange.unwrap().quantity, None, "zero or nonsense means one lot");
    }

    #[test]
    fn filters_are_found_by_name_or_section() {
        let catalog = vec![
            FilterChoice { group: "heist_filters".into(), id: "heist_wings".into(), label: "Wings Revealed".into(), section: "Heist Filters".into() },
            FilterChoice { group: "misc_filters".into(), id: "stored_experience".into(), label: "Stored Experience".into(), section: "Miscellaneous".into() },
        ];
        assert!(filter_matches(&catalog, "  ").is_empty(), "nothing typed, nothing listed");
        assert_eq!(filter_matches(&catalog, "wings").len(), 1);
        assert_eq!(filter_matches(&catalog, "HEIST").first().map(|f| f.id.as_str()), Some("heist_wings"), "the section name finds its filters");
        assert_eq!(filter_matches(&catalog, "stored exp").len(), 1);
        assert!(filter_matches(&catalog, "wings experience").is_empty(), "every word must match");
    }

    #[test]
    fn notes_replace_by_key_and_a_new_item_clears_them() {
        let mut s = PanelState::new(Bus::dead());
        s.set_item(1, ItemView::default(), QueryView::default());
        s.set_note("ninja", "first".into(), Tone::Neutral);
        s.set_note("ninja", "second".into(), Tone::Warn);
        s.set_note("league", "private".into(), Tone::Warn);
        assert_eq!(s.est_notes, vec![("ninja".into(), "second".into(), Tone::Warn), ("league".into(), "private".into(), Tone::Warn)]);
        s.open_rows[0] = Some(2);
        s.show_more = true;
        s.set_item(2, ItemView::default(), QueryView::default());
        assert!(s.est_notes.is_empty() && s.open_rows[0].is_none() && !s.show_more);
    }

    #[test]
    fn arrows_step_a_bound() {
        assert_eq!(stepped("41", 1.0).as_deref(), Some("42"));
        assert_eq!(stepped("41", -10.0).as_deref(), Some("31"));
        assert_eq!(stepped("1.5", 1.0).as_deref(), Some("2.5"));
        assert_eq!(stepped("", 1.0).as_deref(), Some("1"));
        assert_eq!(stepped("150.5", 1.0).as_deref(), Some("151.5"), "a fraction is kept above 100 too");
        assert_eq!(stepped("abc", 1.0), None, "never throws away what is being typed");
    }

    #[test]
    fn what_an_item_does_not_say_is_folded_away() {
        let row = |kind: &str, enabled| StatRow { kind: kind.into(), enabled, searchable: true, ..Default::default() };
        let range = |id: &str, enabled, min| RangeFilter { id: id.into(), label: id.into(), enabled, min, max: None };
        let q = QueryView {
            stats: vec![row("pseudo", true), row("pseudo", false), row("explicit", false)],
            ranges: vec![range("ilvl", false, Some(86.0)), range("links", true, Some(6.0)), range("added", false, None)],
            ..Default::default()
        };
        let kept = Kept::of(&q);
        assert_eq!(kept.stats, [true, false, true]);
        assert_eq!(kept.ranges, [false, true, true]);
        // Nothing but totals: then those are what there is to pick from.
        assert_eq!(Kept::of(&QueryView { stats: vec![row("pseudo", false); 3], ..Default::default() }).stats, [true; 3]);
        // A long list stops, but what is ticked always shows.
        let mut long = vec![row("explicit", false); 20];
        long[19].enabled = true;
        let kept = Kept::of(&QueryView { stats: long, ..Default::default() }).stats;
        assert!(kept[11] && !kept[12] && kept[19]);
        // A row that sets the price shows even so, and unfolding shows everything.
        let mut s = PanelState::new(crate::bus::Bus::dead());
        s.set_query(q);
        assert!(!unfolded(&s, &s.kept.stats, 1, false, &[]));
        assert!(unfolded(&s, &s.kept.stats, 1, false, &[Mark::default(), Mark { level: 3, why: String::new(), measured: false }]));
        s.show_all_stats = true;
        assert!(unfolded(&s, &s.kept.stats, 1, false, &[]));
    }
}
