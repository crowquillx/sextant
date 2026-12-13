//! Tools → Guide, Session and Trades: everything the game log drives that does not fit the
//! always-on widgets.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use rune::{El, Pixels, TextEdit, col, el, row, spacer, text};

use super::model::*;
use super::panel::{PanelState, empty_hint};
use super::panel_tools::{copy_button, field, list_box, segments, stripe};
use super::theme::{self, Btn, pal};
use crate::bus::Cmd;
use crate::engine::guide_edit::RowOp;

/// The panel's side of the three sections.
#[derive(Default)]
pub struct LogPanel {
    pub guide: GuidePanelView,
    pub session: SessionPanelView,
    pub trades: TradesPanelView,
    /// Which part of the session is shown: overview, maps, levels, log.
    pub session_tab: usize,
    /// The session log also lists chat, whispers and server connections.
    pub log_chatter: bool,
    /// The gem lookup's search text.
    pub gem_filter: TextEdit,
    /// Show every step of the act, not only the ones around the current step.
    pub whole_act: bool,
    /// The guide editor is open: a step's row opens it in the editor instead of moving there.
    pub editing: bool,
    /// The editor's note, and the step it was filled from.
    pub note_edit: TextEdit,
    note_for: String,
    /// The editor's new objective.
    pub row_edit: TextEdit,
    /// Renaming the guide shown: the field, open or not.
    pub name_edit: TextEdit,
    pub renaming: bool,
    /// Delete was pressed once; the second press deletes.
    pub confirm_delete: bool,
}

impl LogPanel {
    /// A new guide view from the engine. The editor's note is filled again when it shows
    /// another step, or when the saved note changed; typing is not undone by a refresh.
    pub fn set_guide(&mut self, guide: GuidePanelView) {
        let old_note = self.guide.edit.as_ref().map(|e| e.note.clone());
        match &guide.edit {
            Some(e) if e.key != self.note_for || old_note.as_deref() != Some(e.note.as_str()) => {
                self.note_edit = TextEdit::new(&e.note);
                self.note_for = e.key.clone();
            }
            Some(_) => {}
            None => self.note_for.clear(),
        }
        if self.guide.guide != guide.guide {
            self.renaming = false;
            self.confirm_delete = false;
        }
        self.guide = guide;
    }
}

// ------------------------------------------------------------------ layout pictures

static LAYOUTS: OnceLock<RwLock<HashMap<String, Pixels>>> = OnceLock::new();

fn layouts() -> &'static RwLock<HashMap<String, Pixels>> {
    LAYOUTS.get_or_init(Default::default)
}

/// Whether a layout picture of the user's own has been decoded already.
pub fn has_layout(key: &str) -> bool {
    layouts().read().map(|m| m.contains_key(key)).unwrap_or(false)
}

/// Registers a decoded layout picture under its file path.
pub fn put_layout(key: &str, pixels: Pixels) {
    if let Ok(mut m) = layouts().write() {
        m.insert(key.to_owned(), pixels);
    }
}

fn layout(key: &str) -> Option<El> {
    let pixels = layouts().read().ok()?.get(key).cloned()?;
    let (w, h) = pixels.size();
    if w == 0 || h == 0 {
        return None;
    }
    Some(el().w_full().aspect_ratio(w as f32 / h as f32).radius(theme::R).pixels_fit(&pixels, rune::SurfaceFit::Fit))
}

// ------------------------------------------------------------------ shared pieces

fn facts(rows: &[(String, String)]) -> El {
    facts_with_path(rows, "")
}

/// Label → value rows. A value never runs out of its box: a long word breaks where it must, and
/// the row whose value is `path` shows it shortened in the middle, keeping the game's folder and
/// the file name, with the whole path on hover and a copy button.
fn facts_with_path(rows: &[(String, String)], path: &str) -> El {
    let p = pal();
    let mut list = list_box();
    for (i, (k, v)) in rows.iter().enumerate() {
        let value = if !path.is_empty() && v == path {
            let home = std::env::var("HOME").unwrap_or_default();
            let shown = home_short(path, &home);
            let tail = path_tail_len(&shown);
            col().grow(1.0).shrink().min_w(0.0).gap(4.0)
                .child(
                    text(shown)
                        .key(format!("fact-path-{i}"))
                        .font(theme::NUM)
                        .color(p.text)
                        .wrap_anywhere()
                        .max_lines(2)
                        .elide_middle_with(rune::MiddleTruncate::tail(tail))
                        .help(path.to_owned())
                        .selectable(true),
                )
                .child(row().child(copy_button(format!("fact-path-copy-{i}"), path.to_owned(), "Copy path")))
        } else {
            text(v.clone()).font(theme::NUM).color(p.text).wrap_anywhere().grow(1.0).shrink().min_w(0.0).selectable(true)
        };
        list = list.child(
            row().w_full().min_h(26.0).px(8.0).py(4.0).gap(10.0).items_start().fill(stripe(i))
                .child(text(k.clone()).font(theme::SMALL).color(p.muted).w(132.0))
                .child(value),
        );
    }
    list
}

fn note(s: &str) -> El {
    text(s.to_owned()).font(theme::SMALL).color(pal().faint).wrap()
}

fn banner(s: &str, tone: Tone) -> El {
    let c = theme::tone_color(tone);
    el().w_full().padding(9.0).radius(theme::R).fill(c.alpha(0.1)).border(1.0, c.alpha(0.45)).child(text(s.to_owned()).font(theme::SMALL_STRONG).color(c).wrap().grow(1.0).shrink().min_w(0.0))
}

fn section(title: &str) -> El {
    col().w_full().gap(6.0).child(theme::caption(title))
}

fn task_list(tasks: &[(String, bool, Vec<String>)]) -> El {
    let p = pal();
    let mut list = col().w_full().gap(4.0);
    for (n, (task, optional, hints)) in tasks.iter().enumerate() {
        let mut t = col().grow(1.0).shrink().min_w(0.0).child(text(task.clone()).font(theme::BODY).color(if *optional { p.muted } else { p.text }).wrap());
        if *optional {
            t = t.child(text("optional").font(theme::CAPTION).color(p.faint));
        }
        for h in hints {
            t = t.child(text(h.clone()).font(theme::SMALL).color(p.faint).wrap());
        }
        list = list.child(row().w_full().gap(6.0).items_start().child(text(format!("{}.", n + 1)).font(theme::SMALL).color(p.faint).w(18.0).mt(2.0)).child(t));
    }
    list
}

// ------------------------------------------------------------------ guide

/// How many steps are listed around the current one before "Show the whole act".
const NEARBY: usize = 9;

fn gem_lookup(s: &PanelState) -> El {
    let p = pal();
    let mut body = section("Gem lookup").child(row().w_full().child(field(&s.logs.gem_filter, "gem-filter", "Search gems by name…", |s| &mut s.logs.gem_filter, |_| {}, None)));
    let needle = s.logs.gem_filter.text.trim().to_lowercase();
    if needle.len() >= 2 {
        let mut hits: Vec<&sextant_log::Gem> = sextant_log::gems().iter().filter(|g| g.name.to_lowercase().contains(&needle)).collect();
        hits.sort_by_key(|g| (!g.name.to_lowercase().starts_with(&needle), g.required_level, g.name));
        if hits.is_empty() {
            body = body.child(note("No matching gem found."));
        }
        let more = hits.len().saturating_sub(12);
        let mut list = list_box();
        for (i, g) in hits.into_iter().take(12).enumerate() {
            let kind = match (g.attribute, g.support) {
                (sextant_log::GemAttribute::Strength, true) => "Strength support",
                (sextant_log::GemAttribute::Strength, false) => "Strength",
                (sextant_log::GemAttribute::Dexterity, true) => "Dexterity support",
                (sextant_log::GemAttribute::Dexterity, false) => "Dexterity",
                (sextant_log::GemAttribute::Intelligence, true) => "Intelligence support",
                (sextant_log::GemAttribute::Intelligence, false) => "Intelligence",
                (sextant_log::GemAttribute::None, true) => "Support",
                (sextant_log::GemAttribute::None, false) => "Skill",
            };
            list = list.child(
                row().w_full().min_h(26.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                    .child(text(g.name).font(theme::BODY).color(theme::rarity_color(Rarity::Gem)).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(text(kind).font(theme::SMALL).color(p.muted))
                    .child(text(format!("level {}", g.required_level)).font(theme::NUM).color(p.text)),
            );
        }
        body = body.child(list);
        if more > 0 {
            body = body.child(note(&format!("{more} more — keep typing to narrow results.")));
        }
    }
    body
}

/// Which guide is shown, and making, renaming, sharing and deleting guides of your own.
fn guide_picker(s: &PanelState) -> El {
    let v = &s.logs.guide;
    let mut chips = row().w_full().gap(4.0).flex_wrap()
        .child(theme::chip("Built-in route", v.guide.is_none().then_some(true)).key("guide-pick-builtin").help("The default built-in route").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideSelect(None))));
    for (i, (id, name)) in v.guides.iter().cloned().enumerate() {
        let on = v.guide.as_deref() == Some(id.as_str());
        chips = chips.child(theme::chip(&name, on.then_some(true)).key(format!("guide-pick-{i}")).help("Custom guide").on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideSelect(Some(id.clone())))));
    }
    let editing = s.logs.editing;
    let mut tools = row().w_full().gap(6.0).center_y().flex_wrap()
        .child(theme::chip("Edit", editing.then_some(true)).key("guide-edit").help("Edit notes and objectives per area. Picking a step opens it in the editor without moving your place in the route.").on_press(|s: &mut PanelState| {
            s.logs.editing = !s.logs.editing;
            if !s.logs.editing {
                s.bus.send(Cmd::GuideBrowse(None));
            }
        }))
        .child(theme::button("New guide", Btn::Ghost).key("guide-new").help("Create a custom guide starting from the one shown").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideNew)))
        .child(theme::button("Paste code", Btn::Ghost).key("guide-import").help("Import a guide code from the clipboard").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideImport)));
    if v.guide.is_some() {
        tools = tools
            .child(theme::button("Copy code", Btn::Ghost).key("guide-export").help("Copy this guide's edits as a shareable code. Nothing about you or your characters is included.").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideExport)))
            .child(theme::button("Rename", Btn::Ghost).key("guide-rename").on_press(|s: &mut PanelState| {
                let name = s.logs.guide.guide.as_ref().and_then(|id| s.logs.guide.guides.iter().find(|(g, _)| g == id)).map(|(_, n)| n.clone()).unwrap_or_default();
                s.logs.name_edit = TextEdit::new(&name);
                s.logs.renaming = !s.logs.renaming;
            }))
            .child(theme::button(if s.logs.confirm_delete { "Confirm delete?" } else { "Delete" }, Btn::Ghost).key("guide-delete").help("Delete this custom guide").on_press(|s: &mut PanelState| {
                if s.logs.confirm_delete {
                    s.logs.confirm_delete = false;
                    s.bus.send(Cmd::GuideDelete);
                } else {
                    s.logs.confirm_delete = true;
                }
            }));
    }
    let mut body = section("Guide").child(chips).child(tools);
    if s.logs.renaming && v.guide.is_some() {
        body = body.child(row().w_full().gap(6.0).center_y().child(field(&s.logs.name_edit, "guide-name", "Name of the guide", |s| &mut s.logs.name_edit, rename, None)).child(theme::button("Save", Btn::Normal).key("guide-name-save").on_press(rename)));
    }
    if !v.rewards.is_empty() {
        let mut filters = row().w_full().gap(4.0).center_y().flex_wrap().child(theme::caption("Rewards").pr(4.0));
        for (i, (id, label, shown)) in v.rewards.iter().cloned().enumerate() {
            filters = filters.child(theme::chip(&label, shown.then_some(true)).key(format!("guide-reward-{i}")).help("Shown in the guide and on its HUD card. Quest items and books of skill are always shown.").on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideRewards { kind: id.clone(), shown: !shown })));
        }
        body = body.child(filters);
    }
    body
}

fn rename(s: &mut PanelState) {
    s.logs.renaming = false;
    s.bus.send(Cmd::GuideRename(s.logs.name_edit.text.trim().to_owned()));
}

fn save_note(s: &mut PanelState) {
    if let Some(key) = s.logs.guide.edit.as_ref().map(|e| e.key.clone()) {
        s.bus.send(Cmd::GuideNote { key, text: s.logs.note_edit.text.clone() });
    }
}

/// Typing in the editor: keep it on its step, so entering the next zone meanwhile neither
/// replaces the note being written nor adds the objective to another area.
fn pin_step(s: &mut PanelState) {
    if let Some(e) = s.logs.guide.edit.as_ref().filter(|e| e.current) {
        s.bus.send(Cmd::GuidePin(e.key.clone()));
    }
}

fn add_row(s: &mut PanelState) {
    let text = s.logs.row_edit.text.trim().to_owned();
    if let (Some(key), false) = (s.logs.guide.edit.as_ref().map(|e| e.key.clone()), text.is_empty()) {
        s.logs.row_edit = TextEdit::new("");
        s.bus.send(Cmd::GuideRow { key, op: RowOp::Add(text) });
    }
}

/// The editor: one visit of an area in the guide shown.
fn guide_editor(s: &PanelState, e: &GuideEditView) -> El {
    let p = pal();
    let mut card = col().w_full().padding(11.0).gap(8.0).radius(theme::R).fill(p.surface).border(1.0, p.accent.alpha(0.45));
    let mut head = row().w_full().gap(6.0).center_y().flex_wrap()
        .child(col().grow(1.0).shrink().min_w(0.0).child(text(format!("Editing {}", e.zone)).font(theme::BODY_STRONG).color(p.text).wrap()).child(text(e.place.clone()).font(theme::SMALL).color(p.faint)));
    if !e.current {
        head = head.child(theme::button("Back to my step", Btn::Ghost).key("guide-browse-current").help("Edit the step you are on").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideBrowse(None))));
    }
    if e.edited {
        let key = e.key.clone();
        head = head.child(theme::button("Restore area", Btn::Ghost).key("guide-restore").help("Reset this area's notes and objectives to default").on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideRestoreArea(key.clone()))));
    }
    card = card.child(head);
    if s.logs.guide.guide.is_none() {
        card = card.child(note("The built-in route stays unchanged; your first edit creates a custom guide."));
    }
    card = card.child(row().w_full().gap(6.0).center_y().child(field(&s.logs.note_edit, "guide-note", "A note for this area", |s| &mut s.logs.note_edit, save_note, Some(pin_step))).child(theme::button("Save note", Btn::Normal).key("guide-note-save").on_press(save_note)));
    let mut list = list_box();
    let last = e.rows.len().saturating_sub(1);
    for (i, r) in e.rows.iter().enumerate() {
        let key = e.key.clone();
        let send = move |op: RowOp| {
            let key = key.clone();
            move |s: &mut PanelState| s.bus.send(Cmd::GuideRow { key: key.clone(), op: op.clone() })
        };
        let color = if r.hidden { p.faint } else if r.optional { p.muted } else { p.text };
        let mut line = row().key(format!("guide-edit-row-{i}")).w_full().min_h(30.0).px(8.0).py(4.0).gap(6.0).center_y().fill(stripe(i))
            .child(text(r.text.clone()).font(theme::BODY).color(color).wrap().grow(1.0).shrink().min_w(0.0));
        if r.custom {
            line = line.child(theme::tag(&Tag::new("Custom", Tone::Info)));
        } else if r.hidden {
            line = line.child(theme::tag(&Tag::new("Hidden", Tone::Neutral)));
        }
        if i > 0 {
            line = line.child(theme::button("Up", Btn::Ghost).key(format!("guide-edit-up-{i}")).on_press(send(RowOp::Up(i))));
        }
        if i < last {
            line = line.child(theme::button("Down", Btn::Ghost).key(format!("guide-edit-down-{i}")).on_press(send(RowOp::Down(i))));
        }
        line = if r.custom {
            line.child(theme::button("Remove", Btn::Ghost).key(format!("guide-edit-remove-{i}")).on_press(send(RowOp::Remove(i))))
        } else if r.hidden {
            line.child(theme::button("Show", Btn::Ghost).key(format!("guide-edit-show-{i}")).on_press(send(RowOp::Show(i))))
        } else {
            line.child(theme::button("Hide", Btn::Ghost).key(format!("guide-edit-hide-{i}")).help("Leave this objective out of the guide and its HUD card").on_press(send(RowOp::Hide(i))))
        };
        list = list.child(line);
    }
    card = card.child(list);
    card = card.child(row().w_full().gap(6.0).center_y().child(field(&s.logs.row_edit, "guide-row-add", "Add a custom objective", |s| &mut s.logs.row_edit, add_row, Some(pin_step))).child(theme::button("Add", Btn::Normal).key("guide-row-add-btn").on_press(add_row)));
    if e.missing > 0 {
        let one = e.missing == 1;
        card = card.child(note(&format!("{} objective{} of this edit {} no longer in the route and {} left out.", e.missing, if one { "" } else { "s" }, if one { "is" } else { "are" }, if one { "is" } else { "are" })));
    }
    card
}

fn current_step(v: &GuidePanelView) -> El {
    let p = pal();
    let mut card = col().w_full().padding(11.0).gap(8.0).radius(theme::R).fill(p.surface).border(1.0, p.border_strong);
    let mut head = row().w_full().gap(6.0).center_y().flex_wrap().child(text(v.zone.clone()).font(theme::TITLE).color(p.text).wrap().shrink().min_w(0.0));
    for t in &v.tags {
        head = head.child(theme::tag(t));
    }
    card = card.child(head).child(theme::rule());
    if !v.objective.is_empty() {
        card = card.child(text(v.objective.clone()).font(theme::BODY).color(p.text).wrap());
    }
    if !v.note.is_empty() {
        card = card.child(text(v.note.clone()).font(theme::SMALL_STRONG).color(theme::tone_color(Tone::Info)).wrap());
    }
    if !v.level.is_empty() {
        card = card.child(text(v.level.clone()).font(theme::SMALL_STRONG).color(if v.level_tone == Tone::Neutral { p.muted } else { theme::tone_color(v.level_tone) }).wrap());
    }
    if !v.side_zones.is_empty() {
        card = card.child(text(format!("Side zones: {}", v.side_zones.join(", "))).font(theme::SMALL).color(p.muted).wrap());
    }
    if !v.tasks.is_empty() {
        card = card.child(task_list(&v.tasks));
    }
    for q in &v.quests {
        let mut block = col().w_full().gap(3.0).child(
            row().w_full().gap(6.0).center_y().child(theme::tag(&Tag::new("Reward", Tone::Good))).child(text(format!("{} · {}", q.quest, q.npc)).font(theme::SMALL_STRONG).color(p.text).wrap().shrink().min_w(0.0)),
        );
        if q.choose.is_empty() && q.vendor.is_empty() && q.hidden == 0 {
            block = block.child(note(if v.class.is_empty() { "Nothing is offered here." } else { "Nothing is offered to your class here." }));
        }
        if q.hidden > 0 {
            block = block.child(note(&format!("{} more left out by the reward filter.", q.hidden)));
        }
        if !q.choose.is_empty() {
            let mut line = row().w_full().gap(4.0).flex_wrap().child(text("Choose").font(theme::CAPTION).color(p.faint));
            for (name, gem) in &q.choose {
                line = line.child(text(name.clone()).font(theme::SMALL).color(if *gem { theme::rarity_color(Rarity::Gem) } else { p.text }).px(5.0));
            }
            block = block.child(line);
        }
        if !q.vendor.is_empty() {
            block = block.child(text(format!("Vendors then sell: {}", q.vendor.join(", "))).font(theme::SMALL).color(p.muted).wrap());
        }
        card = card.child(block);
    }
    if !v.quests.is_empty() {
        card = card.child(note(&if v.class.is_empty() { "Rewards for every class are listed: the log has not shown your class yet.".to_owned() } else { format!("Showing rewards offered to {}.", v.class) }));
    }
    for r in &v.recipes {
        card = card.child(row().w_full().gap(6.0).items_start().child(theme::tag(&Tag::new("Recipe", Tone::Info))).child(text(r.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink().min_w(0.0)));
    }
    if !v.build_gems.is_empty() {
        let mut gems = col().w_full().gap(1.0).child(theme::caption("Build gems to pick up"));
        for g in &v.build_gems {
            gems = gems.child(text(g.clone()).font(theme::SMALL).color(theme::rarity_color(Rarity::Gem)).wrap());
        }
        card = card.child(gems);
    }
    for key in &v.images {
        if let Some(picture) = layout(key) {
            card = card.child(picture);
        }
    }
    if !v.images_note.is_empty() {
        card = card.child(note(&format!("Layout pictures: {}", v.images_note)));
    }
    card
}

pub fn guide_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.guide;
    let mut body = col().w_full().gap(12.0);
    if v.steps.is_empty() && v.acts.is_empty() {
        return body.child(empty_hint(&["Loading route…", "The guide will appear as soon as the game log is read."]));
    }
    // Whose guide, and how far.
    let ink = if v.finished { p.good } else { theme::lettering() };
    body = body.child(
        col().w_full().gap(6.0)
            .child(row().w_full().gap(8.0).center_y()
                .child(text(v.character.clone()).font(theme::BODY_STRONG).color(p.text).grow(1.0).shrink().wrap())
                .child(text(v.progress.clone()).font(theme::SMALL_STRONG).color(ink)))
            .child(el().w_full().h(7.0).padding(1.0).fill(p.bg).border(1.0, p.border_strong)
                .child(el().h(5.0).w_frac(v.fraction.clamp(0.0, 1.0)).gradient(ink, ink.brightness(0.55)))),
    );
    // Acts.
    let mut acts = row().w_full().gap(4.0).center_y().flex_wrap().child(theme::caption("Act").pr(4.0));
    for (number, title, shown) in v.acts.iter().cloned() {
        acts = acts.child(
            theme::chip(&number.to_string(), shown.then_some(true)).w(32.0).grow(1.0).label(format!("Act {number}")).checked(shown).key(format!("guide-act-{number}")).help(if title.is_empty() { format!("Start at Act {number}") } else { format!("{title}: start at its first step") })
                .on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideAct(number))),
        );
    }
    body = body.child(acts);
    // The route variant.
    let (bandit, league_start, auto) = (v.bandit, v.league_start, v.auto_resync);
    let mut route = row().w_full().gap(6.0).center_y().flex_wrap();
    if let Some(current) = bandit {
        route = route.child(segments("guide-bandit", &crate::engine::BANDIT_LABELS, current, |s, i| {
            let league_start = s.logs.guide.league_start;
            s.bus.send(Cmd::GuideOptions { bandit: i, league_start });
        }));
    }
    route = route
        .child(
            theme::chip("League start", league_start.then_some(true)).key("guide-league-start").help("On: every waypoint, trial and quest reward. Off: a rerun with twink gear that skips what it does not need.").on_press(move |s: &mut PanelState| {
                s.bus.send(Cmd::GuideOptions { bandit: s.logs.guide.bandit.unwrap_or(0), league_start: !league_start });
            }),
        )
        .child(
            theme::chip("Follow me", auto.then_some(true)).key("guide-auto").help("Jump to the step of an area you enter out of order. Off: only move forward one step at a time.").on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideAutoResync(!auto))),
        );
    route = route.child(spacer()).child(theme::button("Start over", Btn::Ghost).key("guide-reset").help("Back to the first step of Act 1").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideReset)));
    body = body.child(section("Route").child(route));
    // Moving by hand.
    let mut nav = row().w_full().gap(6.0).center_y().flex_wrap()
        .child(theme::button("Previous", Btn::Normal).key("guide-panel-prev").on_press(|s: &mut PanelState| s.bus.send(Cmd::Guide(-1))))
        .child(theme::button("Next", Btn::Primary).key("guide-panel-next").on_press(|s: &mut PanelState| s.bus.send(Cmd::Guide(1))));
    if !v.here.is_empty() {
        nav = nav.child(theme::button(&format!("Jump to {}", v.here), Btn::Normal).key("guide-here").help("Make the area you are standing in the current step").on_press(|s: &mut PanelState| s.bus.send(Cmd::GuideHere)));
    }
    body = body.child(nav);
    body = body.child(guide_picker(s));
    if s.logs.editing
        && let Some(e) = &v.edit
    {
        body = body.child(guide_editor(s, e));
    }

    if v.finished {
        body = body.child(banner("The campaign is complete. Pick an act to walk the route again, or start over for a new character.", Tone::Good));
    } else if !v.zone.is_empty() {
        body = body.child(current_step(v));
    }
    if let Some((skill, support)) = &v.start_gems {
        body = body.child(note(&format!("{} starts with {skill} and finds {support} in the first chest.", if v.class.is_empty() { "This class" } else { v.class.as_str() })));
    }

    // The act's steps.
    // The act shown may hold no current step (browsing another act, or the campaign done):
    // then the short list centres on the step browsed to, or on the last one done.
    let current = v.steps.iter().position(|r| r.state == 1);
    let done = v.steps.iter().all(|r| r.state == 0);
    let centre = current.or_else(|| v.steps.iter().position(|r| r.browsed)).unwrap_or(if done { v.steps.len().saturating_sub(1) } else { 0 });
    let all = s.logs.whole_act || v.steps.len() <= NEARBY + 3;
    let (from, to) = if all { (0, v.steps.len()) } else { (centre.saturating_sub(2), (centre + NEARBY - 2).min(v.steps.len())) };
    let mut list = list_box();
    for (i, r) in v.steps[from..to].iter().enumerate() {
        let pos = r.pos;
        let color = match r.state {
            0 => p.faint,
            1 => p.text,
            _ => p.muted,
        };
        let marker = match r.state {
            0 => el().size(7.0, 7.0).radius(3.5).fill(p.good.alpha(0.6)),
            1 => el().size(7.0, 7.0).radius(3.5).fill(p.accent),
            _ => el().size(7.0, 7.0).radius(3.5).border(1.0, p.border_strong),
        };
        let mut meta = row().gap(4.0).flex_wrap();
        if r.optional {
            meta = meta.child(theme::tag(&Tag::new("Optional", Tone::Neutral)));
        }
        if r.edited {
            meta = meta.child(theme::tag(&Tag::new("Edited", Tone::Info)));
        }
        for t in &r.tags {
            meta = meta.child(theme::tag(t));
        }
        list = list.child(
            row().key(format!("guide-row-{pos}")).w_full().min_h(32.0).px(8.0).py(5.0).gap(8.0).items_start()
                .fill(if r.browsed { p.surface } else if r.state == 1 { p.accent_dim } else { stripe(i) })
                .border(if r.browsed { 1.0 } else { 0.0 }, p.accent.alpha(0.45))
                .hover_fill(p.surface)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(if s.logs.editing { format!("Edit {}", r.zone) } else { format!("Go to {}", r.zone) })
                // While editing, a row opens in the editor; the character stays where it is.
                .on_press(move |s: &mut PanelState| s.bus.send(if s.logs.editing { Cmd::GuideBrowse(Some(pos)) } else { Cmd::GuideJump(pos) }))
                .child(marker.mt(5.0))
                .child(
                    col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                        .child(text(r.zone.clone()).font(if r.state == 1 { theme::BODY_STRONG } else { theme::BODY }).color(color).truncate())
                        .child(text(r.objective.clone()).font(theme::SMALL).color(if r.state == 0 { p.faint } else { p.muted }).wrap().max_lines(2))
                        .child(meta),
                )
                .child(text(r.level.clone()).font(theme::NUM).color(p.faint).help("Area level")),
        );
    }
    let count = match current {
        Some(c) => format!("{} of {}", c + 1, v.steps.len()),
        None if done && !v.steps.is_empty() => format!("all {} done", v.steps.len()),
        None => format!("{} step{}", v.steps.len(), if v.steps.len() == 1 { "" } else { "s" }),
    };
    let mut steps = section(&format!("Steps of this act · {count}")).child(list);
    if v.steps.len() > NEARBY + 3 {
        let whole = s.logs.whole_act;
        steps = steps.child(row().w_full().child(theme::button(if whole { "Show nearby steps" } else { "Show the whole act" }, Btn::Ghost).key("guide-whole-act").on_press(|s: &mut PanelState| s.logs.whole_act = !s.logs.whole_act)));
    }
    body = body.child(steps);
    body = body.child(gem_lookup(s));

    if !v.saved.is_empty() {
        let mut list = list_box();
        for (i, (name, place)) in v.saved.iter().cloned().enumerate() {
            let shown = if name.is_empty() { "(unnamed character)".to_owned() } else { name.clone() };
            let pin = name.clone();
            let mut line = row().key(format!("guide-saved-{i}")).w_full().min_h(30.0).px(8.0).py(4.0).gap(8.0).center_y().fill(stripe(i))
                .child(col().grow(1.0).shrink().min_w(0.0).child(text(shown).font(theme::BODY).color(p.text).truncate()).child(text(place).font(theme::SMALL).color(p.faint).truncate()));
            if !name.is_empty() {
                line = line.child(theme::button("Follow", Btn::Ghost).key(format!("guide-saved-{i}-play")).help("Follow this character and load its guide position").on_press(move |s: &mut PanelState| s.bus.send(Cmd::SetCharacter(Some(pin.clone())))));
            }
            line = line.child(theme::button("Forget", Btn::Ghost).key(format!("guide-saved-{i}-forget")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::GuideForget(name.clone()))));
            list = list.child(line);
        }
        body = body.child(section("Other characters").child(list).child(note("Each character keeps its own place in the route. The guide switches when the log shows another of them playing.")));
    }
    body
}

// ------------------------------------------------------------------ session

const SESSION_TABS: [&str; 4] = ["Overview", "Maps", "Levels", "Log"];

fn session_overview(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.session;
    let mut body = col().w_full().gap(12.0);
    // Who.
    let mut who = col().w_full().gap(5.0).child(text(v.character.clone()).font(theme::BODY_STRONG).color(p.text).wrap()).child(note(&v.character_note));
    if !v.candidates.is_empty() || v.pinned {
        let mut chips = row().w_full().gap(4.0).flex_wrap();
        for (i, (name, detail, followed)) in v.candidates.iter().cloned().enumerate() {
            let pin = name.clone();
            chips = chips.child(
                theme::chip(&name, followed.then_some(true)).key(format!("session-char-{i}")).help(if detail.is_empty() { "Follow this character".to_owned() } else { format!("{detail}: follow this character") })
                    .on_press(move |s: &mut PanelState| s.bus.send(Cmd::SetCharacter(Some(pin.clone())))),
            );
        }
        if v.pinned {
            chips = chips.child(theme::button("Follow the log instead", Btn::Ghost).key("session-char-auto").help("Forget the pinned character and follow whoever the log shows playing").on_press(|s: &mut PanelState| s.bus.send(Cmd::SetCharacter(None))));
        }
        who = who.child(chips);
    }
    body = body.child(section("Character").child(who));
    // Clock.
    let paused = v.paused;
    let mut clock = row().w_full().gap(6.0).center_y().flex_wrap();
    if paused {
        clock = clock.child(theme::tag(&Tag::new("Paused", Tone::Warn)));
    }
    clock = clock
        .child(text(if v.area.is_empty() { "No area yet".to_owned() } else { v.area.clone() }).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink().min_w(0.0))
        .child(theme::button(if paused { "Resume" } else { "Pause" }, Btn::Normal).key("session-pause").help(if paused { "Resume counting session time" } else { "Stop counting time until you resume or start the game again" }).on_press(move |s: &mut PanelState| s.bus.send(Cmd::SessionPause(!paused))))
        .child(theme::button("New session", Btn::Ghost).key("session-reset").help("Totals, map history and the session log start over. Levels and the guide stay.").on_press(|s: &mut PanelState| s.bus.send(Cmd::SessionReset)));
    body = body.child(clock);
    if !v.totals.is_empty() {
        let mut totals = section("This session").child(facts(&v.totals));
        if !v.summary.is_empty() {
            let copy = super::panel_tools::copy_button("session-copy".into(), v.summary.clone(), "Copy summary").help("Copy the session as one line to paste into chat");
            totals = totals.child(row().w_full().child(spacer()).child(copy));
        }
        body = body.child(totals);
    }
    if !v.by_kind.is_empty() {
        let mut bars = col().w_full().gap(5.0);
        for (label, time, share) in &v.by_kind {
            bars = bars.child(
                row().w_full().gap(8.0).center_y()
                    .child(text(label.clone()).font(theme::SMALL).color(p.muted).w(110.0).truncate())
                    .child(el().grow(1.0).h(5.0).radius(2.5).fill(p.surface).child(el().h(5.0).w_frac(share.clamp(0.01, 1.0)).radius(2.5).fill(p.accent)))
                    .child(text(time.clone()).font(theme::NUM).color(p.text).w(70.0)),
            );
        }
        body = body.child(section("Where the time went").child(bars));
    }
    if !v.earlier.is_empty() {
        let mut list = list_box();
        for (i, (when, line)) in v.earlier.iter().enumerate() {
            // The line starts "Session 2h 5m · …": the time is what the row leads with.
            let shown = line.strip_prefix("Session ").unwrap_or(line);
            list = list.child(
                row().key(format!("earlier-{i}")).w_full().min_h(28.0).px(8.0).py(3.0).gap(8.0).center_y().fill(stripe(i))
                    .child(text(when.clone()).font(theme::SMALL).color(p.faint).w(84.0))
                    .child(text(shown.to_owned()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink().min_w(0.0))
                    .child(super::panel_tools::copy_button(format!("earlier-{i}-copy"), line.clone(), "Copy").help("Copy this session as one line")),
            );
        }
        body = body.child(
            section("Earlier sessions").child(list).child(
                row().w_full().child(spacer()).child(theme::button("Clear", Btn::Ghost).key("earlier-clear").help("Forget the earlier sessions of this game").on_press(|s: &mut PanelState| s.bus.send(Cmd::EarlierSessionsClear))),
            ),
        );
    }
    if !v.splits.is_empty() {
        let mut list = list_box();
        for (i, (act, at, took)) in v.splits.iter().enumerate() {
            list = list.child(
                row().w_full().min_h(26.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                    .child(text(act.clone()).font(theme::SMALL).color(p.text).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(text(format!("at {at}")).font(theme::SMALL).color(p.faint))
                    .child(text(took.clone()).font(theme::NUM).color(p.text).w(64.0)),
            );
        }
        body = body.child(
            section("Campaign splits").child(list).child(
                row().w_full().gap(8.0).center_y().child(text(v.splits_total.clone()).font(theme::SMALL).color(p.muted).grow(1.0)).child(theme::button("Clear", Btn::Ghost).key("splits-reset").help("Forget the act times; they start again with the next campaign area").on_press(|s: &mut PanelState| s.bus.send(Cmd::SplitsReset))),
            ),
        );
    }
    if !v.log_warning.is_empty() {
        body = body.child(banner(&v.log_warning, Tone::Warn));
    }
    body.child(section("Game log").child(facts_with_path(&v.log, &v.log_path)))
}

fn session_maps(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.session;
    if v.maps.is_empty() {
        return empty_hint(&["No maps yet", "Every map instance of the session is listed here with its time, side areas, deaths and kills (type /kills before and after a map to have them counted)."]);
    }
    let mut list = list_box();
    for (i, m) in v.maps.iter().enumerate() {
        let mut notes = row().gap(4.0).flex_wrap();
        for t in &m.notes {
            notes = notes.child(theme::tag(t));
        }
        list = list.child(
            row().key(format!("session-map-{i}")).w_full().min_h(34.0).px(8.0).py(5.0).gap(8.0).items_start().fill(stripe(i))
                .child(text(m.tier.clone()).font(theme::SMALL_STRONG).color(p.accent).w(30.0))
                .child(
                    col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                        .child(text(m.name.clone()).font(theme::BODY).color(p.text).truncate())
                        .child(notes)
                        .child(text(m.detail.clone()).font(theme::SMALL).color(p.faint).wrap().max_lines(2)),
                )
                .child(col().items_end().child(text(m.duration.clone()).font(theme::NUM).color(p.text)).child(text(m.started.clone()).font(theme::SMALL).color(p.faint))),
        );
    }
    col().w_full().gap(8.0)
        .child(row().w_full().gap(8.0).center_y().child(text(format!("{} map{} this session, newest first", v.maps.len(), if v.maps.len() == 1 { "" } else { "s" })).font(theme::SMALL).color(p.muted).grow(1.0)).child(copy_button("session-maps-csv".into(), v.maps_csv.clone(), "Copy as CSV")))
        .child(list)
}

fn session_levels(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.session;
    let mut body = col().w_full().gap(12.0);
    if v.level.is_empty() && v.levels.is_empty() {
        return empty_hint(&["No level yet", "The log names your level when you level up or type /whois with your own name."]);
    }
    if !v.level.is_empty() {
        body = body.child(facts(&v.level));
    }
    if !v.xp_note.is_empty() {
        body = body.child(text(v.xp_note.clone()).font(theme::SMALL_STRONG).color(if v.xp_penalty { p.warn } else { p.muted }).wrap());
    }
    if !v.levels.is_empty() {
        let mut list = list_box();
        for (i, (level, when, took)) in v.levels.iter().enumerate() {
            list = list.child(
                row().w_full().min_h(26.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                    .child(text(level.clone()).font(theme::BODY_STRONG).color(p.text).w(120.0).truncate())
                    .child(text(when.clone()).font(theme::SMALL).color(p.muted).truncate().grow(1.0).shrink().min_w(0.0))
                    .child(text(took.clone()).font(theme::SMALL).color(p.faint)),
            );
        }
        body = body.child(section("Levels gained this session").child(list));
    }
    body
}

fn session_feed(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.session;
    let all = s.logs.log_chatter;
    let lines = if all { &v.feed_all } else { &v.feed };
    let toggle = theme::chip(&format!("Chat and server lines · {}", v.chatter), all.then_some(true))
        .key("session-feed-chatter")
        .help("Also list public chat, whispers and connections to instance servers from the game log")
        .on_press(|s: &mut PanelState| s.logs.log_chatter = !s.logs.log_chatter);
    let plain: String = lines.iter().rev().map(|(t, l, _)| format!("{t} {l}\n")).collect();
    let mut head = row().key("session-feed-head").w_full().gap(8.0).center_y().child(text("Newest first").font(theme::SMALL).color(p.muted)).child(toggle).child(spacer());
    if !lines.is_empty() {
        head = head.child(copy_button("session-feed-copy".into(), plain, "Copy"));
    }
    let body = col().w_full().gap(8.0).child(head);
    if lines.is_empty() {
        return body.child(empty_hint(&["Nothing yet", "Areas, level-ups, deaths, trades, NPC lines, passives and the answers to /played, /age, /deaths, /kills, /remaining and /whois are listed here as the game writes them."]));
    }
    let mut list = list_box();
    for (i, (time, line, tone)) in lines.iter().enumerate() {
        list = list.child(
            row().w_full().min_h(24.0).px(8.0).py(3.0).gap(8.0).items_start().fill(stripe(i))
                .child(text(time.clone()).font(theme::NUM).color(p.faint).w(40.0))
                .child(text(line.clone()).font(theme::SMALL).color(if *tone == Tone::Neutral { p.text } else { theme::tone_color(*tone) }).wrap().grow(1.0).shrink().min_w(0.0).selectable(true)),
        );
    }
    body.child(list)
}

pub fn session_section(s: &PanelState) -> El {
    let body = col().w_full().gap(12.0).child(segments("session-tab", &SESSION_TABS, s.logs.session_tab, |s, i| s.logs.session_tab = i));
    body.child(match s.logs.session_tab {
        0 => session_overview(s),
        1 => session_maps(s),
        2 => session_levels(s),
        _ => session_feed(s),
    })
}

// ------------------------------------------------------------------ trades

pub fn trades_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.logs.trades;
    let mut body = col().w_full().gap(12.0);
    for (line, tone) in &v.away {
        body = body.child(banner(line, *tone));
    }
    // Open requests.
    if v.open.is_empty() {
        body = body.child(section("Open requests").child(note("None. Trade whispers you receive or send appear as cards and are listed here until they are done or dismissed; they survive a restart of Sextant.")));
    } else {
        let mut list = list_box();
        for (i, [dir, player, item, price, state]) in v.open.iter().enumerate() {
            let c = if dir == "SELL" { p.good } else { p.info };
            list = list.child(
                row().w_full().min_h(34.0).px(8.0).py(4.0).gap(8.0).items_start().fill(stripe(i))
                    .child(el().px(5.0).h(16.0).center().radius(theme::R).fill(c.alpha(0.16)).child(text(dir.clone()).font(theme::CAPTION).color(c)))
                    .child(
                        col().grow(1.0).shrink().min_w(0.0)
                            .child(text(format!("{player} · {item}")).font(theme::BODY).color(p.text).truncate())
                            .child(text(state.clone()).font(theme::SMALL).color(p.faint).truncate()),
                    )
                    .child(text(price.clone()).font(theme::NUM).color(p.text)),
            );
        }
        body = body.child(section(&format!("Open requests · {}", v.open.len())).child(list));
    }
    body = body.child(section("Your hideout").child(text(v.hideout.clone()).font(theme::SMALL).color(p.muted).wrap()));
    // Ignore list.
    let mut ignore = section(&format!("Ignored players · {}", v.ignored.len()));
    if v.ignored.is_empty() {
        ignore = ignore.child(note("Nobody. The Ignore button on a card drops that player's requests from then on; the list is also in Settings → Trade."));
    } else {
        let mut chips = row().w_full().gap(4.0).flex_wrap();
        for (i, name) in v.ignored.iter().cloned().enumerate() {
            let label = name.clone();
            chips = chips.child(
                row().key(format!("ignored-{i}")).h(24.0).pl(9.0).pr(3.0).gap(4.0).center_y().radius(theme::R + 1.0).border(1.0, p.border)
                    .child(text(label).font(theme::SMALL_STRONG).color(p.text))
                    .child(theme::icon_button(&rune_kit::glyphs::CLOSE, "Stop ignoring").key(format!("ignored-{i}-remove")).size(18.0, 18.0).on_press(move |s: &mut PanelState| s.bus.send(Cmd::Unignore(name.clone())))),
            );
        }
        ignore = ignore.child(chips);
    }
    if v.ignored_whispers > 0 {
        ignore = ignore.child(note(&format!("{} trade whisper{} dropped so far; each one is in the session log.", v.ignored_whispers, if v.ignored_whispers == 1 { "" } else { "s" })));
    }
    body = body.child(ignore);
    // History.
    let mut history = section(&format!("Completed trades · {}", v.history_total));
    if v.history.is_empty() {
        history = history.child(note("None yet. A trade is recorded when the game says it was accepted, or when you press Thanks on its card."));
    } else {
        let mut stats = row().w_full().gap(14.0).flex_wrap();
        for (k, val) in &v.history_stats {
            stats = stats.child(col().gap(1.0).child(theme::caption(k)).child(text(val.clone()).font(theme::NUM).color(p.text)));
        }
        let mut list = list_box();
        for (i, [when, dir, player, item, price, took]) in v.history.iter().enumerate() {
            list = list.child(
                row().w_full().min_h(34.0).px(8.0).py(4.0).gap(8.0).items_start().fill(stripe(i))
                    .child(
                        col().grow(1.0).shrink().min_w(0.0)
                            .child(text(item.clone()).font(theme::BODY).color(p.text).truncate())
                            .child(text(format!("{dir} · {player} · {when} · took {took}")).font(theme::SMALL).color(p.faint).wrap()),
                    )
                    .child(text(price.clone()).font(theme::NUM).color(if dir == "Sold" { p.good } else { p.text })),
            );
        }
        history = history.child(row().w_full().gap(8.0).items_end().child(stats.grow(1.0).shrink().min_w(0.0)).child(copy_button("trade-history-csv".into(), v.csv.clone(), "Copy as CSV"))).child(list);
        if v.history_total > v.history.len() {
            history = history.child(note(&format!("The newest {} are listed; the CSV has all {}.", v.history.len(), v.history_total)));
        }
    }
    body.child(history)
}
