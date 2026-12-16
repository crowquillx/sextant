//! The Build, Tools and Sales tabs, and what Inspect shows beyond the item itself: the map check
//! and the modifier reference.

use rune::{El, TextEdit, Tx, col, el, row, spacer, text, text_input};

use super::icons;
use super::model::*;
use super::panel::{PanelState, Tab, empty_hint};
use super::theme::{self, Framed, Btn, pal};
use crate::bus::Cmd;

/// A row of mutually exclusive choices inside a tab.
pub fn segments(key: &'static str, labels: &[&str], current: usize, pick: fn(&mut PanelState, usize)) -> El {
    let mut seg = theme::segments_track();
    for (i, label) in labels.iter().enumerate() {
        let on = i == current;
        seg = seg.child(
            el().key(format!("{key}-{i}"))
                .h(24.0)
                .px(10.0)
                .center()
                .segment(on)
                .cursor(rune::Cursor::Pointer)
                .role("radio")
                .label(*label)
                .checked(on)
                .on_press(move |s: &mut PanelState| pick(s, i))
                .child(theme::segment_text(label, on)),
        );
    }
    seg
}

pub(super) fn field(edit: &TextEdit, key: &'static str, placeholder: &'static str, access: fn(&mut PanelState) -> &mut TextEdit, submit: fn(&mut PanelState), change: Option<fn(&mut PanelState)>) -> El {
    let p = pal();
    let mut input = text_input(edit, theme::BODY)
        .key(key)
        .label(placeholder)
        .single_line()
        .w_full()
        .color(p.text)
        .placeholder(placeholder, p.faint)
        .on_edit(access)
        .on_focus_change(|s: &mut PanelState, on, _| {
            if on {
                s.take_keys();
            }
        })
        .on_submit(move |s: &mut PanelState, _| submit(s));
    if let Some(change) = change {
        input = input.on_input_change(move |s: &mut PanelState, _| change(s));
    }
    el().h(28.0).px(9.0).well().center_y().grow(1.0).shrink().min_w(0.0).child(input)
}

pub(super) fn copy_button(key: String, what: String, label: &'static str) -> El {
    theme::button(label, Btn::Ghost).key(key).help("Copy to clipboard").on_press_tx(move |s: &mut PanelState, tx: &mut Tx| {
        tx.copy(what.clone());
        s.bus.send(Cmd::Copied);
    })
}

pub(super) fn list_box() -> El {
    let p = pal();
    col().w_full().radius(theme::R).border(1.0, p.border).clip_rounded(theme::R)
}

pub(super) fn stripe(i: usize) -> rune::Color {
    if i % 2 == 1 { pal().surface.alpha(0.5) } else { rune::Color::TRANSPARENT }
}

// ------------------------------------------------------------------ build

pub const BUILD_LIBRARY: usize = 5;
const BUILD_SECTIONS: [&str; 6] = ["Skills", "Gear", "Tree", "Stats", "Notes", "Library"];
/// Rows of a tree list shown in the Build tab before "show all".
const TREE_ROWS: usize = 12;

/// What of a library row is being edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildEdit {
    Name,
    Folder,
}

/// Build tab state that never leaves the panel.
#[derive(Clone, Default)]
pub struct BuildUi {
    /// The library row being renamed or filed, and the text so far.
    pub edit: Option<(u64, BuildEdit, TextEdit)>,
    /// Stands in for the edit field once the edit is over.
    scratch: TextEdit,
    /// The library row whose tools are open.
    pub row: Option<u64>,
    /// Only builds of this folder are listed.
    pub folder: Option<String>,
    /// Gem and item ids, variants and the source's other attributes are shown.
    pub details: bool,
    /// Which of the tree lists is open in the Tree section, and whether all its rows show.
    pub tree_list: usize,
    pub tree_all: bool,
    /// "Everything else in the file" is open.
    pub other: bool,
}

fn import_build(s: &mut PanelState) {
    let input = s.build_import.text.trim().to_owned();
    if input.is_empty() {
        return;
    }
    s.build_import = TextEdit::new("");
    s.build.progress = "Importing…".into();
    s.build.error.clear();
    s.bus.send(Cmd::BuildImport(input));
}

fn build_cmd(s: &mut PanelState, cmd: crate::bus::BuildCmd) {
    s.bus.send(Cmd::Build(cmd));
}

fn find_on_market(s: &mut PanelState, what: String) {
    s.tab = Tab::Market;
    s.market_query = TextEdit::new(what.clone());
    s.market.status = SearchStatus::Loading;
    s.bus.send(Cmd::MarketSearch { text: what });
}

fn import_row(s: &PanelState) -> El {
    let p = pal();
    let v = &s.build;
    let mut c = col().w_full().gap(6.0)
        .child(theme::caption("Import a build"))
        .child(
            row().w_full().gap(8.0)
                .child(field(&s.build_import, "build-import", "Paste a link, a Path of Building code or a file path", |s| &mut s.build_import, import_build, None))
                .child(theme::button("Import", Btn::Primary).key("build-import-go").on_press(import_build)),
        )
        .child(text(if v.import_hint.is_empty() { "Path of Building codes and links to supported build sites.".to_owned() } else { v.import_hint.clone() }).font(theme::SMALL).color(p.faint).wrap());
    // The account's own characters, straight from pathofexile.com.
    let mut own = row().w_full().gap(8.0).center_y();
    own = if v.can_characters {
        own.child(theme::button(if v.characters.is_some() { "Hide my characters" } else { "Import one of my characters" }, Btn::Normal).key("build-characters").help("List your account's characters on pathofexile.com; the one you pick is imported with its gear, gems, passives and jewels").on_press(|s: &mut PanelState| {
            let open = s.build.characters.is_some();
            build_cmd(s, if open { crate::bus::BuildCmd::CharactersClose } else { crate::bus::BuildCmd::Characters });
        }))
    } else {
        own.child(text("Sign in to import your own characters from pathofexile.com.").font(theme::SMALL).color(p.faint).wrap().grow(1.0).shrink())
            .child(theme::button("Account settings", Btn::Ghost).key("build-signin").on_press(|s: &mut PanelState| s.bus.send(Cmd::ShowTab("account".into()))))
    };
    c = c.child(own);
    if let Some(ch) = &v.characters {
        if ch.loading {
            c = c.child(text("Loading your characters…").font(theme::SMALL).color(p.muted));
        }
        if !ch.error.is_empty() {
            c = c.child(text(ch.error.clone()).font(theme::SMALL).color(p.bad).wrap());
        }
        if !ch.rows.is_empty() {
            let mut list = list_box();
            for (i, (name, detail)) in ch.rows.iter().cloned().enumerate() {
                let pick = name.clone();
                list = list.child(
                    row().key(format!("character-{i}")).w_full().min_h(32.0).px(8.0).py(4.0).gap(8.0).center_y().fill(stripe(i)).hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(format!("Import {name}"))
                        .on_press(move |s: &mut PanelState| {
                            s.build.progress = "Importing…".into();
                            build_cmd(s, crate::bus::BuildCmd::ImportCharacter(pick.clone()));
                        })
                        .child(text(name).font(theme::BODY).color(p.text).truncate().grow(1.0).shrink())
                        .child(text(detail).font(theme::SMALL).color(p.faint).truncate()),
                );
            }
            c = c.child(list);
        }
    }
    c
}

/// The name or folder editor of a library row.
fn edit_row(s: &PanelState, id: u64, what: BuildEdit) -> El {
    let p = pal();
    let edit = match &s.build_ui.edit {
        Some((_, _, e)) => e,
        None => &s.build_ui.scratch,
    };
    fn access(s: &mut PanelState) -> &mut TextEdit {
        match &mut s.build_ui.edit {
            Some((_, _, e)) => e,
            None => &mut s.build_ui.scratch,
        }
    }
    fn submit(s: &mut PanelState) {
        let Some((id, what, edit)) = s.build_ui.edit.take() else { return };
        let text = edit.text.trim().to_owned();
        build_cmd(s, match what {
            BuildEdit::Name => crate::bus::BuildCmd::Rename { id, name: text },
            BuildEdit::Folder => crate::bus::BuildCmd::Folder { id, folder: text },
        });
    }
    let mut c = col().key(format!("build-{id}-edit")).w_full().px(8.0).py(6.0).gap(6.0).fill(p.surface).child(
        row().w_full().gap(6.0).center_y()
            .child(field(edit, "build-edit", if what == BuildEdit::Name { "Name (leave empty for default)" } else { "Folder (leave empty for none)" }, access, submit, None))
            .child(theme::button("Save", Btn::Primary).key("build-edit-save").on_press(submit))
            .child(theme::button("Cancel", Btn::Ghost).key("build-edit-cancel").on_press(|s: &mut PanelState| s.build_ui.edit = None)),
    );
    // Folders already in use are one click away.
    if what == BuildEdit::Folder && !s.build.folders.is_empty() {
        let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
        for (i, f) in s.build.folders.iter().cloned().enumerate() {
            chips = chips.child(theme::chip(&f, None).key(format!("build-edit-folder-{i}")).on_press(move |s: &mut PanelState| {
                s.build_ui.edit = None;
                build_cmd(s, crate::bus::BuildCmd::Folder { id, folder: f.clone() });
            }));
        }
        c = c.child(chips);
    }
    c
}

fn library(s: &PanelState) -> El {
    let p = pal();
    let v = &s.build;
    let ui = &s.build_ui;
    let mut body = col().w_full().gap(12.0).child(import_row(s));
    if let Some(name) = &v.undo {
        body = body.child(
            row().key("build-undo").w_full().min_h(30.0).px(10.0).gap(8.0).center_y().well()
                .child(text(format!("Removed “{name}”")).font(theme::SMALL).color(p.muted).truncate().grow(1.0).shrink())
                .child(theme::button("Undo", Btn::Normal).key("build-undo-go").help("Restore the build where it was").on_press(|s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::Restore))),
        );
    }
    if !v.library.is_empty() {
        let mut section = col().w_full().gap(6.0).child(theme::caption("Your builds"));
        if !v.folders.is_empty() {
            let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0).child(theme::chip("All", ui.folder.is_none().then_some(true)).key("build-folder-all").on_press(|s: &mut PanelState| s.build_ui.folder = None));
            for (i, f) in v.folders.iter().cloned().enumerate() {
                let on = ui.folder.as_deref() == Some(f.as_str());
                chips = chips.child(theme::chip(&f, on.then_some(true)).key(format!("build-folder-{i}")).on_press(move |s: &mut PanelState| s.build_ui.folder = Some(f.clone())));
            }
            section = section.child(chips);
        }
        let mut list = list_box();
        let mut shown = 0;
        for r in v.library.iter().filter(|r| ui.folder.as_ref().is_none_or(|f| *f == r.folder)) {
            let id = r.id;
            let open = ui.row == Some(id);
            let mut detail = r.detail.clone();
            if !r.folder.is_empty() && ui.folder.is_none() {
                detail = if detail.is_empty() { r.folder.clone() } else { format!("{detail} · in {}", r.folder) };
            }
            let mut names = col().grow(1.0).shrink().min_w(0.0).child(text(r.name.clone()).font(theme::BODY).color(if r.active { p.accent } else { p.text }).truncate()).child(text(detail).font(theme::SMALL).color(p.faint).truncate());
            if !r.refresh_note.is_empty() {
                names = names.child(text(r.refresh_note.clone()).font(theme::SMALL).color(if r.refresh_failed { p.bad } else { p.good }).wrap());
            }
            list = list.child(
                row().key(format!("build-{id}"))
                    .w_full()
                    .min_h(34.0)
                    .px(8.0)
                    .py(3.0)
                    .gap(8.0)
                    .center_y()
                    .fill(if r.active { p.accent_dim } else { stripe(shown) })
                    .hover_fill(p.surface)
                    .cursor(rune::Cursor::Pointer)
                    .role("button")
                    .label(format!("Use {}", r.name))
                    .on_press(move |s: &mut PanelState| {
                        s.build_section = 0;
                        s.bus.send(Cmd::BuildSelect(id));
                    })
                    .child(names)
                    .child(theme::button(if open { "Done" } else { "Manage" }, Btn::Ghost).key(format!("build-{id}-more")).help("Rename, file in a folder, move, check for an update or remove").on_press(move |s: &mut PanelState| {
                        s.build_ui.row = if s.build_ui.row == Some(id) { None } else { Some(id) };
                        s.build_ui.edit = None;
                    })),
            );
            if open {
                let (name, folder) = (r.name.clone(), r.folder.clone());
                let mut tools = row().key(format!("build-{id}-tools")).w_full().px(8.0).py(5.0).gaps(5.0, 5.0).flex_wrap().center_y().fill(p.surface)
                    .child(theme::button("Rename", Btn::Normal).key(format!("build-{id}-rename")).on_press(move |s: &mut PanelState| s.build_ui.edit = Some((id, BuildEdit::Name, TextEdit::new(name.clone())))))
                    .child(theme::button("Folder", Btn::Normal).key(format!("build-{id}-folder")).on_press(move |s: &mut PanelState| s.build_ui.edit = Some((id, BuildEdit::Folder, TextEdit::new(folder.clone())))))
                    .child(theme::button("▲", Btn::Normal).key(format!("build-{id}-up")).label("Move up").on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::Move { id, by: -1, in_folder: s.build_ui.folder.is_some() })))
                    .child(theme::button("▼", Btn::Normal).key(format!("build-{id}-down")).label("Move down").on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::Move { id, by: 1, in_folder: s.build_ui.folder.is_some() })));
                if r.can_refresh {
                    tools = tools.child(theme::button("Check for update", Btn::Normal).key(format!("build-{id}-refresh")).help("Download the build again from its source link").on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::Refresh(id))));
                }
                tools = tools.child(theme::button("Remove", Btn::Ghost).key(format!("build-{id}-del")).help("Remove this build (can be restored with Undo)").on_press(move |s: &mut PanelState| {
                    s.build_ui.row = None;
                    s.bus.send(Cmd::BuildDelete(id));
                }));
                list = list.child(tools);
                if let Some((_, what, _)) = ui.edit.as_ref().filter(|(e, _, _)| *e == id) {
                    list = list.child(edit_row(s, id, *what));
                }
            }
            shown += 1;
        }
        section = section.child(if shown == 0 { text("No builds in this folder.").font(theme::SMALL).color(p.muted) } else { list });
        body = body.child(section);
    }
    if s.poe2 {
        let pl = &v.planner;
        let mut section = col().w_full().gap(6.0).child(
            row().w_full().gap(8.0).center_y().child(theme::caption("Builds in the game's folder")).child(spacer())
                .child(theme::button(if pl.loading { "Scanning…" } else { "Scan again" }, Btn::Ghost).key("planner-scan").on_press(|s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::PlannerScan))),
        );
        if pl.dirs.is_empty() && !pl.loading {
            let location = if cfg!(windows) {
                "Documents\\My Games\\Path of Exile 2\\BuildPlanner"
            } else {
                "Documents/My Games/Path of Exile 2/BuildPlanner inside the game's Wine or Proton prefix"
            };
            section = section.child(text(format!("Sextant found no BuildPlanner folder ({location}). Start the game once, or set the folder under Settings → Widgets → Builds.")).font(theme::SMALL).color(p.muted).wrap());
        }
        for (origin, path, exists) in &pl.dirs {
            section = section.child(text(format!("{origin}: {path}{}", if *exists { "" } else { " (not created yet)" })).font(theme::SMALL).color(p.faint).wrap().selectable(true));
        }
        if !pl.files.is_empty() {
            let mut list = list_box();
            for (i, f) in pl.files.iter().enumerate() {
                let path = f.path.clone();
                let mut names = col().grow(1.0).shrink().min_w(0.0).child(text(f.name.clone()).font(theme::BODY).color(if f.error.is_empty() { p.text } else { p.muted }).truncate()).child(text(f.detail.clone()).font(theme::SMALL).color(p.faint).truncate());
                if !f.error.is_empty() {
                    names = names.child(text(format!("Could not read: {}", f.error)).font(theme::SMALL).color(p.bad).wrap());
                }
                let mut line = row().key(format!("planner-{i}")).w_full().min_h(34.0).px(8.0).py(3.0).gap(8.0).center_y().fill(stripe(i)).child(names);
                if f.in_library {
                    line = line.child(text("In library").font(theme::SMALL).color(p.good));
                } else if f.error.is_empty() {
                    line = line.child(theme::button("Import", Btn::Normal).key(format!("planner-{i}-go")).on_press(move |s: &mut PanelState| {
                        s.build.progress = "Importing…".into();
                        s.bus.send(Cmd::BuildImport(path.clone()));
                    }));
                }
                list = list.child(line);
            }
            section = section.child(list);
        } else if !pl.dirs.is_empty() {
            section = section.child(text("No .build files there yet.").font(theme::SMALL).color(p.muted));
        }
        body = body.child(section);
    }
    if !v.meta.is_empty() {
        let mut list = list_box();
        for (i, m) in v.meta.iter().enumerate() {
            let url = m.url.clone();
            let (arrow, color) = match m.trend {
                1 => ("▲", p.good),
                -1 => ("▼", p.bad),
                _ => ("", p.faint),
            };
            list = list.child(
                row().key(format!("meta-{i}"))
                    .w_full()
                    .h(28.0)
                    .px(8.0)
                    .gap(8.0)
                    .center_y()
                    .fill(stripe(i))
                    .hover_fill(p.surface)
                    .cursor(rune::Cursor::Pointer)
                    .role("link")
                    .label(format!("{} {} on poe.ninja", m.skill, m.class))
                    .help("Open on poe.ninja in your browser")
                    .on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(url.clone())))
                    .child(text(m.skill.clone()).font(theme::BODY).color(p.text).truncate().grow(1.0).shrink())
                    .child(text(m.class.clone()).font(theme::SMALL).color(p.muted).truncate())
                    .child(text(arrow).font(theme::SMALL).color(color).w(10.0))
                    .child(text(format!("{:.1}%", m.share)).font(theme::NUM).color(p.text).w(44.0).align(rune::Align::End)),
            );
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("Most played")).child(list));
    }
    if !v.meta_note.is_empty() {
        body = body.child(text(v.meta_note.clone()).font(theme::SMALL).color(p.faint).wrap());
    }
    body
}

fn rarity_item(r: Rarity) -> rune::Color {
    theme::rarity_color(r)
}

/// An import that equals a saved build: the user says what happens to the saved one.
fn duplicate_card(d: &DuplicateView) -> El {
    let p = pal();
    use crate::bus::{BuildCmd, DuplicateChoice};
    col().key("build-duplicate").w_full().padding(12.0).gap(8.0).radius(theme::R).fill(p.surface).border(1.0, p.warn.alpha(0.6))
        .child(text(format!("“{}” is already in your builds", if d.existing.is_empty() { d.name.as_str() } else { d.existing.as_str() })).font(theme::BODY_STRONG).color(p.text).wrap())
        .child(text(format!("What you just imported ({}) is the same build, or comes from the same link or character. Update the saved one, or keep this as a second copy?", d.name)).font(theme::SMALL).color(p.muted).wrap())
        .child(
            row().w_full().gaps(6.0, 6.0).flex_wrap()
                .child(theme::button("Update existing", Btn::Primary).key("build-dup-update").help("Replaces the saved build; its name, folder and place in the list stay").on_press(|s: &mut PanelState| build_cmd(s, BuildCmd::Duplicate(DuplicateChoice::Update))))
                .child(theme::button("Keep both", Btn::Normal).key("build-dup-both").on_press(|s: &mut PanelState| build_cmd(s, BuildCmd::Duplicate(DuplicateChoice::KeepBoth))))
                .child(theme::button("Cancel", Btn::Ghost).key("build-dup-cancel").on_press(|s: &mut PanelState| build_cmd(s, BuildCmd::Duplicate(DuplicateChoice::Cancel)))),
        )
}

/// What an export wrote, assumed and left out.
fn export_card(x: &ExportView) -> El {
    let p = pal();
    let mut c = col().key("build-export-report").w_full().padding(10.0).gap(6.0).radius(theme::R).border(1.0, if x.ok { p.good.alpha(0.5) } else { p.bad.alpha(0.6) })
        .child(text(x.headline.clone()).font(theme::SMALL_STRONG).color(if x.ok { p.text } else { p.bad }).wrap().selectable(true));
    if !x.counts.is_empty() {
        let mut grid = row().w_full().gaps(4.0, 14.0).flex_wrap();
        for (k, val) in &x.counts {
            grid = grid.child(col().gap(1.0).child(theme::caption(k)).child(text(val.clone()).font(theme::NUM).color(p.text)));
        }
        c = c.child(grid);
    }
    for (title, lines, color) in [("Assumed, not confirmed by the game", &x.assumed, p.warn), ("Left out", &x.omitted, p.muted)] {
        if lines.is_empty() {
            continue;
        }
        c = c.child(theme::caption(title));
        for l in lines {
            c = c.child(text(format!("• {l}")).font(theme::SMALL).color(color).wrap());
        }
    }
    c
}

fn gear_card(it: &BuildItemView, key: String, details: bool) -> El {
    let p = pal();
    let mut c = col().key(key.clone()).w_full().padding(10.0).gap(3.0).radius(theme::R).border(1.0, p.border)
        .child(row().w_full().gap(6.0).child(text(if it.name.is_empty() { it.base.clone() } else { it.name.clone() }).font(theme::BODY_STRONG).color(rarity_item(it.rarity)).truncate().grow(1.0).shrink()).child(text(it.slot.clone()).font(theme::SMALL).color(p.faint)));
    if !it.base.is_empty() && it.base != it.name && !it.name.is_empty() {
        c = c.child(text(it.base.clone()).font(theme::SMALL).color(p.muted).truncate());
    }
    if !it.tags.is_empty() {
        c = c.child(text(it.tags.join(" · ")).font(theme::SMALL).color(p.faint).wrap());
    }
    // Every modifier the build lists: nothing is cut off.
    for (n, m) in it.mods.iter().enumerate() {
        // Implicits are set apart from the rolled modifiers, as on the item itself.
        if n == it.implicits && n > 0 {
            c = c.child(el().w_full().h(1.0).my(2.0).fill(p.border));
        }
        c = c.child(text(m.clone()).font(theme::SMALL).color(if n < it.implicits { p.info } else { p.text.alpha(0.85) }).wrap());
    }
    if details {
        for d in &it.details {
            c = c.child(text(d.clone()).font(theme::SMALL).color(p.faint).wrap());
        }
    }
    if !it.market.is_empty() || !it.raw.is_empty() {
        let mut actions = row().w_full().gap(6.0).pt(3.0);
        if !it.market.is_empty() {
            let what = it.market.clone();
            actions = actions.child(theme::button("Find on the market", Btn::Normal).key(format!("{key}-market")).help("Searches the trade site for this unique in the Market tab").on_press(move |s: &mut PanelState| find_on_market(s, what.clone())));
        }
        if !it.raw.is_empty() {
            actions = actions.child(copy_button(format!("{key}-copy"), it.raw.clone(), "Copy item").help("Copies the item as Path of Building wrote it; Path of Building and the trade site's item import read it"));
        }
        c = c.child(actions);
    }
    c
}

fn pair_list(key: &str, rows: &[(String, String)]) -> El {
    let p = pal();
    let mut list = list_box();
    for (i, (label, value)) in rows.iter().enumerate() {
        list = list.child(
            row().key(format!("{key}-{i}")).w_full().px(8.0).py(4.0).gap(8.0).items_start().fill(stripe(i))
                .child(text(label.clone()).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink().min_w(0.0))
                .child(text(value.clone()).font(theme::NUM).color(p.text).wrap().max_w(190.0).selectable(true)),
        );
    }
    list
}

/// The lists of the tree stage on screen: next passives, keystones, notables, jewels and so on.
/// A row opens the tree viewer on its passive.
fn tree_lists(s: &PanelState) -> El {
    let p = pal();
    let v = &s.build;
    let mut c = col().w_full().gap(8.0);
    for n in &v.tree_notes {
        c = c.child(text(n.clone()).font(theme::SMALL).color(p.warn).wrap());
    }
    if v.tree_lists.is_empty() {
        return c;
    }
    let current = s.build_ui.tree_list.min(v.tree_lists.len() - 1);
    let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
    for (i, l) in v.tree_lists.iter().enumerate() {
        chips = chips.child(theme::chip(&format!("{} {}", l.title, l.rows.len()), (i == current).then_some(true)).key(format!("build-tree-list-{i}")).on_press(move |s: &mut PanelState| {
            s.build_ui.tree_list = i;
            s.build_ui.tree_all = false;
        }));
    }
    c = c.child(chips);
    let l = &v.tree_lists[current];
    if !l.note.is_empty() {
        c = c.child(text(l.note.clone()).font(theme::SMALL).color(p.muted).wrap());
    }
    let limit = if s.build_ui.tree_all { usize::MAX } else { TREE_ROWS };
    let mut list = list_box();
    for (i, r) in l.rows.iter().take(limit).enumerate() {
        let color = match r.tone {
            Tone::Neutral => p.text,
            tone => theme::tone_color(tone),
        };
        let mut names = col().grow(1.0).shrink().min_w(0.0).child(text(r.name.clone()).font(theme::BODY).color(color).wrap().max_lines(2));
        if !r.detail.is_empty() {
            names = names.child(text(r.detail.clone()).font(theme::SMALL).color(p.faint).wrap().max_lines(3));
        }
        let mut line = row().key(format!("build-tree-row-{current}-{i}")).w_full().min_h(28.0).px(8.0).py(4.0).gap(8.0).center_y().fill(stripe(i));
        if l.title == "Next passives" {
            line = line.child(text(format!("{}", i + 1)).font(theme::NUM).color(p.faint).w(20.0));
        }
        line = line.child(names);
        if r.pos.is_some() && r.id != 0 {
            let id = r.id;
            line = line.hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(format!("Show {} on the tree", r.name)).help("Opens the tree on this passive").on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::TreeFocus(id)));
        }
        list = list.child(line);
    }
    c = c.child(list);
    if l.rows.len() > TREE_ROWS {
        c = c.child(row().w_full().child(theme::button(&if s.build_ui.tree_all { "Show fewer".to_owned() } else { format!("Show all {}", l.rows.len()) }, Btn::Ghost).key("build-tree-all").on_press(|s: &mut PanelState| s.build_ui.tree_all = !s.build_ui.tree_all)));
    }
    c
}

pub fn build_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.build;
    let details = s.build_ui.details;
    let mut body = col().padding(14.0).gap(12.0);
    if !v.progress.is_empty() {
        body = body.child(text(v.progress.clone()).font(theme::SMALL).color(p.muted));
    }
    if !v.error.is_empty() {
        // Whatever the importer explains is shown as it wrote it.
        body = body.child(text(v.error.clone()).font(theme::SMALL).color(p.bad).wrap().selectable(true));
    }
    if !v.notice.is_empty() {
        body = body.child(text(v.notice.clone()).font(theme::SMALL).color(p.muted).wrap());
    }
    if let Some(d) = &v.duplicate {
        body = body.child(duplicate_card(d));
    }
    if v.name.is_empty() {
        return body.child(empty_hint(&["No build yet", "Import one to see its skills, gear and passive tree here, and to have the guide remind you which gems to pick up."])).child(library(s));
    }
    let mut head = col().w_full().gap(3.0).child(text(v.name.clone()).font(theme::TITLE).color(p.accent).wrap().max_lines(2)).child(text(v.subtitle.clone()).font(theme::SMALL).color(p.muted).wrap());
    if !v.author.is_empty() {
        head = head.child(text(format!("by {}", v.author)).font(theme::SMALL).color(p.faint).truncate());
    }
    let mut card = theme::card().w_full().padding(12.0).gap(10.0).child(head);
    if !v.summary.is_empty() {
        let mut grid = row().w_full().gaps(6.0, 14.0).flex_wrap();
        for (k, val) in &v.summary {
            grid = grid.child(col().gap(1.0).child(theme::caption(k)).child(text(val.clone()).font(theme::NUM).color(p.text)));
        }
        card = card.child(grid);
    }
    if !v.level_note.is_empty() {
        let mut line = row().w_full().gap(8.0).center_y().child(text(v.level_note.clone()).font(theme::SMALL).color(p.info).wrap().grow(1.0).shrink());
        if v.level_note.starts_with("Showing the sets you picked") {
            line = line.child(theme::button("Follow my level", Btn::Ghost).key("build-follow").help("Goes back to the skill set, gear set and tree stage meant for your character's level").on_press(|s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::FollowLevel)));
        }
        card = card.child(line);
    }
    let mut actions = row().w_full().gaps(6.0, 6.0).flex_wrap().center_y();
    if !v.link.is_empty() {
        let link = v.link.clone();
        actions = actions.child(theme::button("Open source", Btn::Normal).key("build-link").help("Open the build's page in your browser").on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(link.clone()))));
    }
    if v.can_refresh {
        let id = v.id;
        actions = actions.child(theme::button("Check for update", Btn::Normal).key("build-refresh").help("Download the build again from its source link and check for changes").on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::Refresh(id))));
    }
    if !v.pob_code.is_empty() {
        actions = actions.child(copy_button("build-copy-code".into(), v.pob_code.clone(), "Copy PoB code").help("Copy the build as a Path of Building code, exactly as imported"));
    }
    if v.can_export {
        actions = actions.child(theme::button("Send to the in-game planner", Btn::Normal).key("build-export").help("Write a .build file with the active sets into the game's BuildPlanner folder").on_press(|s: &mut PanelState| s.bus.send(Cmd::BuildExport)));
    }
    card = card.child(actions);
    if let Some(r) = v.library.iter().find(|r| r.id == v.id).filter(|r| !r.refresh_note.is_empty()) {
        card = card.child(text(r.refresh_note.clone()).font(theme::SMALL).color(if r.refresh_failed { p.bad } else { p.good }).wrap());
    }
    if let Some(x) = &v.export {
        card = card.child(export_card(x));
    }
    if !v.export_note.is_empty() {
        card = card.child(text(v.export_note.clone()).font(theme::SMALL).color(p.muted).wrap());
    }
    body = body.child(card).child(segments("build-sec", &BUILD_SECTIONS, s.build_section, |s, i| s.build_section = i));
    let details_toggle = || theme::button(if details { "Hide details" } else { "Details" }, Btn::Ghost).key("build-details").help("Show IDs, variants and extra source details").on_press(|s: &mut PanelState| s.build_ui.details = !s.build_ui.details);
    match s.build_section {
        0 => {
            if v.skill_sets.len() > 1 {
                // Every skill set of the build, with the levels its title names.
                let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
                for (i, (name, detail)) in v.skill_sets.iter().enumerate() {
                    chips = chips.child(theme::chip(name, (i == v.skill_set).then_some(true)).key(format!("skill-set-{i}")).help(detail.clone()).on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::SkillSet(i))));
                }
                body = body.child(chips);
                if let Some((_, detail)) = v.skill_sets.get(v.skill_set).filter(|(_, d)| !d.is_empty()) {
                    body = body.child(text(detail.clone()).font(theme::SMALL).color(p.faint).wrap());
                }
            }
            if !v.upcoming.is_empty() {
                body = body.child(col().key("build-upcoming").w_full().padding(10.0).gap(3.0).radius(theme::R).fill(p.surface).border(1.0, p.info.alpha(0.4))
                    .child(theme::caption(&match v.level {
                        Some(l) => format!("Gems to pick up around level {l}"),
                        None => "Gems to pick up".to_owned(),
                    }))
                    .child(text(v.upcoming.join(" · ")).font(theme::BODY).color(p.text).wrap()));
            }
            body = body.child(row().w_full().child(spacer()).child(details_toggle()));
            if v.skills.is_empty() {
                body = body.child(text("This build lists no skills.").font(theme::SMALL).color(p.muted));
            }
            for (i, sk) in v.skills.iter().enumerate() {
                let mut c = col().key(format!("skill-{i}")).w_full().padding(10.0).gap(4.0).radius(theme::R).border(1.0, if sk.main { p.accent.alpha(0.5) } else { p.border }).opacity(if sk.disabled { 0.6 } else { 1.0 });
                let mut title = row().w_full().gaps(3.0, 6.0).flex_wrap().center_y().child(text(sk.label.clone()).font(theme::BODY_STRONG).color(p.text).truncate().grow(1.0).shrink());
                if sk.main {
                    title = title.child(theme::tag(&Tag::new("Main", Tone::Accent)));
                }
                for t in &sk.tags {
                    title = title.child(theme::tag(&Tag::new(t.clone(), if t == "switched off" { Tone::Warn } else { Tone::Info })));
                }
                if !sk.detail.is_empty() {
                    title = title.child(text(sk.detail.clone()).font(theme::SMALL).color(p.faint));
                }
                c = c.child(title);
                for (g, (name, detail, support)) in sk.gems.iter().enumerate() {
                    let mut line = row().w_full().gap(6.0).center_y().pl(if *support { 12.0 } else { 0.0 })
                        .child(el().size(6.0, 6.0).radius(3.0).fill(if *support { p.info.alpha(0.7) } else { theme::rarity_color(Rarity::Gem) }))
                        .child(text(name.clone()).font(theme::BODY).color(if *support { p.muted } else { p.text }).truncate().grow(1.0).shrink())
                        .child(text(detail.clone()).font(theme::SMALL).color(p.faint));
                    if details {
                        // The market knows a gem by its plain name.
                        let what = name.split(" ×").next().unwrap_or(name).trim_start_matches("Anomalous ").trim_start_matches("Divergent ").trim_start_matches("Phantasmal ").to_owned();
                        line = line.child(theme::button("Market", Btn::Ghost).key(format!("skill-{i}-gem-{g}-market")).help("Search the trade site for this gem in the Market tab").on_press(move |s: &mut PanelState| find_on_market(s, what.clone())));
                    }
                    c = c.child(line);
                    if details {
                        for d in sk.gem_details.get(g).into_iter().flatten() {
                            c = c.child(text(d.clone()).font(theme::SMALL).color(p.faint).wrap().pl(if *support { 24.0 } else { 12.0 }));
                        }
                    }
                }
                for n in &sk.notes {
                    c = c.child(text(n.clone()).font(theme::SMALL).color(p.muted).wrap());
                }
                if details {
                    for d in &sk.details {
                        c = c.child(text(d.clone()).font(theme::SMALL).color(p.faint).wrap());
                    }
                }
                body = body.child(c);
            }
        }
        1 => {
            if v.sets.len() > 1 {
                let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
                for (i, name) in v.sets.iter().enumerate() {
                    chips = chips.child(theme::chip(name, (i == v.set).then_some(true)).key(format!("set-{i}")).help(v.set_details.get(i).cloned().unwrap_or_default()).on_press(move |s: &mut PanelState| s.bus.send(Cmd::BuildSet(i))));
                }
                body = body.child(chips);
            }
            // The level range and weapon set of the gear set shown, also when it is the only one.
            if let Some(d) = v.set_details.get(v.set).filter(|d| !d.is_empty()) {
                body = body.child(text(d.clone()).font(theme::SMALL).color(p.faint).wrap());
            }
            body = body.child(row().w_full().child(spacer()).child(details_toggle()));
            if v.items.is_empty() {
                body = body.child(text("This build lists no gear.").font(theme::SMALL).color(p.muted));
            }
            for (i, it) in v.items.iter().enumerate() {
                body = body.child(gear_card(it, format!("gear-{i}"), details));
            }
            if !v.spare.is_empty() {
                body = body.child(col().w_full().gap(2.0).child(theme::caption(&format!("Unequipped · {}", v.spare.len()))).child(text("Items in the build's item list that no slot or tree socket uses: swaps and alternatives the author kept.").font(theme::SMALL).color(p.faint).wrap()));
                for (i, it) in v.spare.iter().enumerate() {
                    body = body.child(gear_card(it, format!("spare-{i}"), details));
                }
            }
        }
        2 => {
            if v.trees.is_empty() {
                body = body.child(text("This build has no passive tree.").font(theme::SMALL).color(p.muted));
            }
            for (i, (title, detail, notes)) in v.trees.iter().enumerate() {
                let on = i == v.spec;
                let mut c = col().key(format!("tree-{i}")).w_full().padding(10.0).gap(3.0).radius(theme::R).border(1.0, if on && v.trees.len() > 1 { p.accent.alpha(0.5) } else { p.border }).hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(format!("Open the tree at {title}"))
                    .on_press(move |s: &mut PanelState| {
                        s.bus.send(Cmd::TreeSpec(i));
                        s.bus.send(Cmd::TreeOpen);
                    })
                    .child(row().w_full().gap(6.0).child(text(title.clone()).font(theme::BODY_STRONG).color(if on && v.trees.len() > 1 { p.accent } else { p.text }).truncate().grow(1.0).shrink()).child(text(detail.clone()).font(theme::SMALL).color(p.faint)));
                if !notes.is_empty() {
                    c = c.child(text(notes.clone()).font(theme::SMALL).color(p.muted).wrap());
                }
                body = body.child(c);
            }
            if !v.trees.is_empty() {
                body = body.child(row().w_full().gap(8.0).center_y()
                    .child(theme::button("Open the passive tree", Btn::Primary).key("tree-open").help("Open the full-screen passive tree viewer").on_press(|s: &mut PanelState| s.bus.send(Cmd::TreeOpen)))
                    .child(text("Drag to pan, scroll to zoom, hover over a passive to read it. The lists below are beside the tree too.").font(theme::SMALL).color(p.faint).wrap().grow(1.0).shrink()));
                body = body.child(tree_lists(s));
            }
        }
        3 => {
            if v.stats.is_empty() && v.config_sets.is_empty() {
                body = body.child(text("This build carries no calculated numbers. Path of Building and Solved Exile builds do; the game's .build files do not.").font(theme::SMALL).color(p.muted).wrap());
            }
            for (g, (title, rows)) in v.stats.iter().enumerate() {
                body = body.child(col().w_full().gap(6.0).child(theme::caption(title)).child(pair_list(&format!("stat-{g}"), rows)));
            }
            if !v.config_sets.is_empty() {
                let mut c = col().w_full().gap(6.0).child(theme::caption("Assumed in the numbers"));
                if v.config_sets.len() > 1 {
                    let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
                    for (i, set) in v.config_sets.iter().enumerate() {
                        chips = chips.child(theme::chip(&set.title, (i == v.config_set).then_some(true)).key(format!("config-set-{i}")).help(if set.active { "The set the saved numbers were calculated with" } else { "Another configuration the author kept" }).on_press(move |s: &mut PanelState| build_cmd(s, crate::bus::BuildCmd::ConfigSet(i))));
                    }
                    c = c.child(chips);
                }
                if let Some(set) = v.config_sets.get(v.config_set) {
                    if v.config_sets.len() > 1 {
                        c = c.child(text(if set.active { "The saved numbers were calculated with this set." } else { "The saved numbers were not calculated with this set." }).font(theme::SMALL).color(p.faint).wrap());
                    }
                    if set.inputs.is_empty() && set.placeholders.is_empty() && set.custom_mods.is_empty() {
                        c = c.child(text("This set changes nothing from Path of Building's defaults.").font(theme::SMALL).color(p.muted));
                    }
                    if !set.inputs.is_empty() {
                        c = c.child(pair_list("config", &set.inputs));
                    }
                    if !set.placeholders.is_empty() {
                        c = c.child(theme::caption("Filled in by Path of Building where the author entered nothing")).child(pair_list("config-ph", &set.placeholders));
                    }
                    if !set.custom_mods.is_empty() {
                        c = c.child(theme::caption("Modifiers the author added by hand"));
                        for m in &set.custom_mods {
                            c = c.child(text(m.clone()).font(theme::SMALL).color(p.text.alpha(0.85)).wrap());
                        }
                    }
                }
                body = body.child(c);
            }
        }
        4 => {
            body = body.child(if v.notes.trim().is_empty() {
                text("The author left no notes.").font(theme::SMALL).color(p.muted)
            } else {
                text(v.notes.clone()).font(theme::BODY).color(p.text).wrap().selectable(true)
            });
            if !v.source.is_empty() {
                body = body.child(col().w_full().gap(6.0).child(theme::caption("Where it came from")).child(pair_list("source", &v.source)));
            }
            if !v.other.is_empty() {
                // Nothing of the source document is dropped; what has no place of its own is here.
                let open = s.build_ui.other;
                let mut c = col().w_full().gap(6.0).child(
                    row().w_full().gap(8.0).center_y().child(theme::caption(&format!("Everything else in the file · {}", v.other.len()))).child(spacer())
                        .child(theme::button(if open { "Hide" } else { "Show" }, Btn::Ghost).key("build-other").on_press(|s: &mut PanelState| s.build_ui.other = !s.build_ui.other)),
                );
                if open {
                    c = c.child(pair_list("other", &v.other));
                }
                body = body.child(c);
            }
        }
        _ => body = body.child(library(s)),
    }
    body
}

// ------------------------------------------------------------------ tools

/// The sections that need no game log. `Map check` came later and has the number after the
/// log sections, so those keep theirs.
const TOOL_SECTIONS: [&str; 3] = ["Map regex", "Search strings", "Sheets"];
const OWN_SECTIONS: [&str; 4] = ["Map regex", "Search strings", "Sheets", "Map check"];
/// The sections fed by the game log; they follow the three above in `tools_section`.
const LOG_SECTIONS: [&str; 3] = ["Guide", "Session", "Trades"];
/// `tools_section` of the map check and the build's map profile.
pub const MAP_CHECK_SECTION: usize = TOOL_SECTIONS.len() + LOG_SECTIONS.len();

fn regex_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.tools.regex;
    let mut body = col().w_full().gap(10.0);
    if v.mods.is_empty() {
        let why = if v.note.is_empty() { "Loading the game's map modifiers…" } else { v.note.as_str() };
        return body.child(empty_hint(&["No modifier list yet", why]));
    }
    let over = v.len > v.limit;
    let mut out = col().w_full().padding(10.0).gap(6.0).radius(theme::R).fill(p.surface).border(1.0, if over { p.bad.alpha(0.6) } else { p.border });
    out = out.child(if v.result.is_empty() {
        text("Click a modifier once to avoid it, twice to require it.").font(theme::SMALL).color(p.muted).wrap()
    } else {
        text(v.result.clone()).font(theme::NUM).color(p.text).wrap().selectable(true)
    });
    let (rated_bad, rated_good) = (v.mods.iter().filter(|m| m.dangerous).count(), v.mods.iter().filter(|m| m.wanted).count());
    // The buttons go under the count when the panel is too narrow for both.
    let mut foot = row().w_full().flex_wrap().gaps(6.0, 6.0).center_y().child(text(format!("{} / {} characters", v.len, v.limit)).font(theme::SMALL).color(if over { p.bad } else { p.faint })).child(spacer());
    if !v.result.is_empty() {
        let buttons = row().grow(1.0).justify_end().gap(6.0).center_y()
            .child(theme::button("Clear", Btn::Ghost).key("regex-clear").on_press(|s: &mut PanelState| s.bus.send(Cmd::RegexReset(false))))
            .child(theme::button("Save", Btn::Normal).key("regex-save").help("Keeps it under Search strings, to use again without marking the modifiers").on_press(|s: &mut PanelState| s.bus.send(Cmd::RegexSave)))
            .child(copy_button("regex-copy".into(), v.result.clone(), "Copy"))
            .child(theme::button("Search in game", Btn::Primary).key("regex-paste").help("Types it into the stash or map device search box under the cursor").on_press(|s: &mut PanelState| s.bus.send(Cmd::PasteSearch(s.tools.regex.result.clone()))));
        foot = foot.child(buttons);
    } else {
        foot = foot.child(
            theme::button("Start from my map check", Btn::Normal)
                .key("regex-danger")
                .help("Avoid every modifier the map check rates as warning or deadly, using your settings and the active build's map profile. Click a modifier rated good twice to require it")
                .on_press(|s: &mut PanelState| s.bus.send(Cmd::RegexReset(true))),
        );
    }
    out = out.child(foot);
    body = body.child(out);
    if !v.note.is_empty() {
        body = body.child(text(v.note.clone()).font(theme::SMALL).color(p.warn).wrap());
    }
    if !v.numbers.is_empty() {
        let mut mins = row().w_full().flex_wrap().gaps(6.0, 12.0).center_y().child(text("At least").font(theme::SMALL).color(p.faint));
        for (i, n) in v.numbers.iter().enumerate() {
            let id = n.id.clone();
            let input = text_input(s.regex_mins.get(i).unwrap_or(&s.saved_scratch), theme::NUM)
                .key(format!("regex-min-{}", n.id))
                .label(format!("{}: at least, in percent", n.line))
                .single_line()
                .w_full()
                .color(p.text)
                .placeholder("–", p.faint)
                .max_len(4)
                // The view can be a step behind the field list; a missing field edits a scratch.
                .on_edit(move |s: &mut PanelState| if i < s.regex_mins.len() { &mut s.regex_mins[i] } else { &mut s.saved_scratch })
                .on_focus_change(|s: &mut PanelState, on, _| {
                    if on {
                        s.take_keys();
                    }
                })
                .on_input_change(move |s: &mut PanelState, _| {
                    let typed = s.regex_mins.get(i).map(|e| e.text.trim().to_owned()).unwrap_or_default();
                    // Only a number counts; anything else asks no minimum until it is corrected.
                    let min = super::panel::parse_count(&typed).unwrap_or(0);
                    s.bus.send(Cmd::RegexMinimum { id: id.clone(), min });
                })
                .on_submit(|s: &mut PanelState, tx| s.give_keys_back(tx));
            mins = mins.child(
                row().gap(4.0).center_y()
                    .child(text(n.label.clone()).font(theme::SMALL).color(if n.min > 0 { p.text } else { p.muted }))
                    .child(el().h(22.0).w(44.0).px(6.0).well().center_y().child(input))
                    .child(text("%").font(theme::SMALL).color(p.faint))
                    .help(match n.old {
                        false => format!("Only maps whose {} is at least this many percent", n.line),
                        true => format!("Only maps whose {} is at least this many percent. Maps of the current version no longer show this line, so a minimum here leaves only old ones", n.line),
                    }),
            );
        }
        body = body.child(mins);
    }
    body = body.child(
        row().w_full().gap(10.0).center_y()
            .child(row().gap(5.0).center_y().child(el().size(6.0, 6.0).radius(3.0).fill(p.warn)).child(text(format!("{rated_bad} rated dangerous")).font(theme::SMALL).color(p.faint)))
            .child(row().gap(5.0).center_y().child(el().size(6.0, 6.0).radius(3.0).fill(p.good)).child(text(format!("{rated_good} rated good")).font(theme::SMALL).color(p.faint)))
            .child(spacer())
            .child(theme::button("Ratings…", Btn::Ghost).key("regex-ratings").help("The map check's ratings and the build's map profile").on_press(|s: &mut PanelState| {
                s.tools_section = MAP_CHECK_SECTION;
                s.bus.send(Cmd::ToolsOpen);
            })),
    );
    body = body.child(row().w_full().child(field(&s.regex_filter, "regex-filter", "Filter modifiers", |s| &mut s.regex_filter, |_| {}, None)));
    let needle = s.regex_filter.text.trim().to_lowercase();
    let mut list = list_box();
    let mut shown = 0;
    for m in v.mods.iter().filter(|m| needle.is_empty() || m.text.to_lowercase().contains(&needle)) {
        let id = m.id;
        let (mark, color, fill) = match m.state {
            1 => ("avoid", p.bad, p.bad.alpha(0.10)),
            2 => ("want", p.good, p.good.alpha(0.10)),
            _ => ("", p.faint, stripe(shown)),
        };
        let mut line = row().key(format!("regex-mod-{id}"))
            .w_full()
            .min_h(26.0)
            .px(8.0)
            .py(3.0)
            .gap(8.0)
            .center_y()
            .fill(fill)
            .hover_fill(p.surface)
            .cursor(rune::Cursor::Pointer)
            .role("button")
            .label(m.text.clone())
            .on_press(move |s: &mut PanelState| s.bus.send(Cmd::RegexToggle(id)))
            .child(text(m.text.clone()).font(theme::SMALL).color(if m.state == 0 { p.text.alpha(0.85) } else { p.text }).wrap().grow(1.0).shrink());
        // The map check's opinion, where the builder does not already follow it.
        if m.dangerous && m.state != 1 {
            line = line.child(el().size(6.0, 6.0).radius(3.0).fill(p.warn).help("Rated a warning or deadly by your map check"));
        }
        if m.wanted && m.state != 2 {
            line = line.child(el().size(6.0, 6.0).radius(3.0).fill(p.good).help("Rated good by your map check or the build's map profile"));
        }
        if !mark.is_empty() {
            line = line.child(text(mark).font(theme::SMALL_STRONG).color(color));
        }
        list = list.child(line);
        shown += 1;
    }
    if shown == 0 {
        body.child(text("No modifier matches that filter.").font(theme::SMALL).color(p.muted))
    } else {
        body.child(list)
    }
}

fn strings_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.tools;
    let mut body = col().w_full().gap(10.0);
    if v.strings.is_empty() {
        return body.child(empty_hint(&["No search strings saved", "Add stash and vendor search strings under Settings → Widgets; they appear here to copy or type into the game."]));
    }
    let mut list = list_box();
    for (i, (label, string)) in v.strings.iter().cloned().enumerate() {
        let paste = string.clone();
        list = list.child(
            row().key(format!("string-{i}")).w_full().min_h(38.0).px(8.0).py(4.0).gap(8.0).center_y().fill(stripe(i))
                .child(col().grow(1.0).shrink().min_w(0.0).child(text(label).font(theme::BODY).color(p.text).truncate()).child(text(string.clone()).font(theme::SMALL).color(p.faint).truncate()))
                .child(copy_button(format!("string-{i}-copy"), string, "Copy"))
                .child(theme::button("Search", Btn::Normal).key(format!("string-{i}-go")).help("Types it into the search box of the open stash or vendor window").on_press(move |s: &mut PanelState| s.bus.send(Cmd::PasteSearch(paste.clone())))),
        );
    }
    body = body.child(list);
    body.child(text("Open the stash or a vendor first: Search types the string into its search box.").font(theme::SMALL).color(p.faint).wrap())
}

fn search_sheets(s: &mut PanelState) {
    s.bus.send(Cmd::SheetSearch(s.local.sheet_search.text.trim().to_owned()));
}

/// Colour and word of a row's emphasis mark.
fn sheet_mark(tone: u8) -> Option<rune::Color> {
    let p = pal();
    match tone {
        1 => Some(p.good),
        2 => Some(p.warn),
        3 => Some(p.muted),
        _ => None,
    }
}

fn sheets_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.tools;
    let mut body = col().w_full().gap(10.0);
    if !v.sheets.is_empty() {
        body = body.child(row().w_full().child(field(&s.local.sheet_search, "sheet-search", "Search every sheet", |s| &mut s.local.sheet_search, search_sheets, Some(search_sheets))));
        if !v.sheet_query.trim().is_empty() {
            let (listed, query) = (v.sheet_hits.len(), v.sheet_query.trim());
            let mut hits = col().key("sheet-hits").w_full().gap(6.0).child(theme::caption(&match v.sheet_found {
                0 => format!("Nothing found for “{query}”"),
                n if n > listed => format!("{n} found for “{query}”, the first {listed} are listed"),
                n => format!("{n} found for “{query}”"),
            }));
            if !v.sheet_hits.is_empty() {
                let mut list = list_box();
                for (i, h) in v.sheet_hits.iter().enumerate() {
                    let (poe2, id, at) = (h.poe2, h.sheet_id.clone(), h.row);
                    let mut where_ = h.sheet.clone();
                    if h.other_game {
                        where_.push_str(if h.poe2 { " · Path of Exile 2" } else { " · Path of Exile" });
                    }
                    if h.row.is_some() && !h.column.is_empty() {
                        where_.push_str(&format!(" · {}", h.column));
                    }
                    list = list.child(
                        row().key(format!("sheet-hit-{i}"))
                            .w_full()
                            .min_h(34.0)
                            .px(8.0)
                            .py(4.0)
                            .gap(8.0)
                            .center_y()
                            .fill(stripe(i))
                            .hover_fill(p.surface)
                            .cursor(rune::Cursor::Pointer)
                            .role("button")
                            .label(format!("{}: {}", h.sheet, h.label))
                            .on_press(move |s: &mut PanelState| s.bus.send(Cmd::SheetJump { poe2, sheet: id.clone(), row: at }))
                            .child(
                                col().grow(1.0).shrink().min_w(0.0)
                                    .child(row().w_full().gap(8.0).child(text(h.label.clone()).font(theme::SMALL_STRONG).color(p.text).truncate().shrink().min_w(0.0)).child(text(where_).font(theme::SMALL).color(p.faint).truncate().shrink().min_w(0.0)))
                                    .child(text(h.snippet.clone()).font(theme::SMALL).color(p.muted).truncate()),
                            ),
                    );
                }
                hits = hits.child(list);
            }
            body = body.child(hits);
        }
        // Sheets by category.
        let mut groups = col().w_full().gap(6.0);
        for (category, sheets) in &v.sheet_groups {
            let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0).center_y().child(text(category.to_uppercase()).font(theme::CAPTION).color(p.faint).w(96.0).wrap());
            for (i, name) in sheets {
                let i = *i;
                chips = chips.child(theme::chip(name, (i == v.sheet).then_some(true)).key(format!("sheet-{i}")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::Sheet(i))));
            }
            groups = groups.child(chips);
        }
        if v.sheet_groups.is_empty() {
            let mut chips = row().w_full().flex_wrap().gaps(5.0, 5.0);
            for (i, name) in v.sheets.iter().enumerate() {
                chips = chips.child(theme::chip(name, (i == v.sheet).then_some(true)).key(format!("sheet-{i}")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::Sheet(i))));
            }
            groups = groups.child(chips);
        }
        body = body.child(groups);

        let sh = &v.current;
        let mut title = row().key("sheet-title").w_full().gap(8.0).center_y().child(text(sh.title.clone()).font(theme::BODY_STRONG).color(p.text).wrap().shrink().min_w(0.0));
        if !sh.category.is_empty() {
            title = title.child(text(sh.category.clone()).font(theme::SMALL).color(p.faint));
        }
        if sh.other_game {
            title = title.child(text("Other game").font(theme::SMALL_STRONG).color(p.warn));
        }
        body = body.child(title);
        let marked = !sh.marks.is_empty();
        let mut table = list_box();
        if !sh.columns.is_empty() {
            let mut head = row().w_full().px(8.0).py(5.0).gap(8.0).fill(p.surface).child(el().w(if marked { 110.0 } else { 96.0 }));
            for c in &sh.columns {
                // A long heading is cut rather than run into its neighbour; hovering shows all of it.
                head = head.child(text(c.clone()).font(theme::SMALL_STRONG).color(p.faint).truncate().grow(1.0).shrink().w(0.0).min_w(0.0).help_when_truncated(c.clone()));
            }
            table = table.child(head);
        }
        for (i, (label, cells)) in sh.rows.iter().enumerate() {
            let (tone, tag) = sh.marks.get(i).cloned().unwrap_or_default();
            let mark = sheet_mark(tone);
            let found = sh.highlight == Some(i);
            let mut name = col().w(if marked { 110.0 } else { 96.0 }).gap(2.0).child(text(label.clone()).font(theme::SMALL_STRONG).color(mark.filter(|_| tone != 3).unwrap_or(p.text)).wrap());
            if !tag.is_empty() {
                name = name.child(text(tag).font(theme::CAPTION).color(mark.unwrap_or(p.faint)).wrap());
            }
            let mut line = row().key(format!("sheet-row-{i}")).w_full().px(8.0).py(5.0).gap(8.0).items_start().fill(if found { p.accent_dim } else { stripe(i) });
            // Emphasis is a bar on the row's edge and a tag under its label, never colour alone.
            line = match (found, mark) {
                (true, _) => line.border_sides([0.0, 0.0, 0.0, 3.0], p.accent),
                (false, Some(c)) => line.border_sides([0.0, 0.0, 0.0, 3.0], c),
                (false, None) => line,
            };
            line = line.child(name);
            for c in cells {
                line = line.child(text(c.clone()).font(theme::SMALL).color(if found { p.text } else { p.muted }).wrap().grow(1.0).shrink().w(0.0));
            }
            table = table.child(line);
        }
        body = body.child(table);
        for n in &sh.notes {
            body = body.child(text(n.clone()).font(theme::SMALL).color(p.muted).wrap());
        }
        // Where the sheet comes from and under which licence: always at its foot.
        if !sh.attribution.is_empty() || !sh.source.is_empty() {
            let mut foot = row().key("sheet-attribution").w_full().gap(8.0).center_y().child(text(format!("Source: {}", if sh.source.is_empty() { sh.attribution.clone() } else { sh.source.clone() })).font(theme::SMALL).color(p.faint).wrap().grow(1.0).shrink().min_w(0.0));
            if !sh.source_url.is_empty() {
                let url = sh.source_url.clone();
                foot = foot.child(theme::button("Open source", Btn::Ghost).key("sheet-source").help("Open the sheet's source in your browser").on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(url.clone()))));
            }
            body = body.child(foot);
        }
    }
    if !v.links.is_empty() {
        let mut links = row().w_full().flex_wrap().gaps(6.0, 6.0);
        for (i, (label, url)) in v.links.iter().cloned().enumerate() {
            links = links.child(theme::button(&label, Btn::Normal).key(format!("ref-link-{i}")).help("Open in your browser").on_press(move |s: &mut PanelState| s.bus.send(Cmd::OpenUrl(url.clone()))));
        }
        body = body.child(col().w_full().gap(6.0).child(theme::caption("External links")).child(links));
    }
    if v.sheets.is_empty() && v.links.is_empty() {
        body = body.child(empty_hint(&["No sheets for this game yet"]));
    }
    body
}

const PROFILE_STATES: [(u8, &str); 6] = [(0, "Built-in"), (5, "Cannot run"), (4, "Warning"), (3, "Info"), (2, "Wanted"), (1, "Ignore")];

fn state_color(state: u8) -> rune::Color {
    let p = pal();
    match state {
        5 => p.bad,
        4 => p.warn,
        3 => p.info,
        2 => p.good,
        1 => p.faint,
        _ => p.muted,
    }
}

fn add_profile_rule(s: &mut PanelState) {
    let pattern = s.local.rule_pattern.text.trim().to_owned();
    if pattern.is_empty() {
        return;
    }
    let severity = super::panel_stash::RULE_SEVERITIES[s.local.rule_severity.min(3)].to_owned();
    s.bus.send(Cmd::ProfileAddRule { pattern, severity, label: s.local.rule_label.text.trim().to_owned() });
    s.local.rule_pattern = TextEdit::new("");
    s.local.rule_label = TextEdit::new("");
}

/// The map check's ratings: the active build's map profile, rule by rule.
fn map_check_section(s: &PanelState) -> El {
    let p = pal();
    let v = &s.tools.profile;
    let mut body = col().w_full().gap(10.0);
    let mut head = col().w_full().gap(3.0);
    if v.build.is_empty() {
        head = head
            .child(text("No build is active").font(theme::BODY_STRONG).color(p.text))
            .child(text("Maps are rated by the built-in list and your rules in Settings → Widgets → Map check. Make a build active on the Build tab to rate modifiers for that build alone; the list below shows the built-in ratings.").font(theme::SMALL).color(p.muted).wrap());
    } else {
        head = head
            .child(row().w_full().gap(8.0).center_y().child(text(format!("Map profile for {}", v.build)).font(theme::BODY_STRONG).color(p.text).wrap().grow(1.0).shrink().min_w(0.0)).child(if v.exists {
                theme::button("Remove profile", Btn::Ghost).key("profile-reset").help("Rates this build's maps by the general settings again").on_press(|s: &mut PanelState| s.bus.send(Cmd::ProfileReset))
            } else {
                el()
            }))
            .child(
                text(if v.exists {
                    if v.summary.is_empty() { "The profile changes nothing yet: every modifier has its built-in rating.".to_owned() } else { v.summary.clone() }
                } else {
                    "This build has no profile yet, so its maps are rated by the general settings. Changing a rating below, or applying a suggestion, starts one.".to_owned()
                })
                .font(theme::SMALL)
                .color(p.muted)
                .wrap(),
            );
    }
    body = body.child(theme::card().w_full().padding(12.0).child(head));
    for (i, e) in v.settings_errors.iter().enumerate() {
        body = body.child(text(format!("Settings: {e}")).key(format!("profile-settings-error-{i}")).font(theme::SMALL).color(p.warn).wrap());
    }
    for (i, e) in v.errors.iter().enumerate() {
        body = body.child(text(format!("Profile: {e}")).key(format!("profile-error-{i}")).font(theme::SMALL).color(p.bad).wrap());
    }

    // What the build suggests, with reasons; nothing changes until it is applied.
    if !v.suggestion.is_empty() || !v.suggestion_note.is_empty() {
        let mut block = col().key("profile-suggestion").w_full().padding(10.0).gap(6.0).well();
        let mut title = row().w_full().gap(8.0).center_y().child(theme::caption("Suggested by the build")).child(spacer());
        if !v.suggestion.is_empty() {
            title = title.child(theme::button(&format!("Apply {}", v.suggestion.len()), Btn::Primary).key("profile-apply").help("Takes these ratings into the profile; everything else in it stays").on_press(|s: &mut PanelState| s.bus.send(Cmd::ProfileApplySuggestion)));
        }
        block = block.child(title);
        for (i, (label, rating, reason)) in v.suggestion.iter().enumerate() {
            let state = PROFILE_STATES.iter().find(|(_, word)| word.eq_ignore_ascii_case(rating)).map(|(n, _)| *n).unwrap_or(0);
            block = block.child(
                row().key(format!("profile-suggestion-{i}")).w_full().gap(8.0).items_start()
                    .child(text(rating.clone()).font(theme::SMALL_STRONG).color(state_color(state)).w(72.0))
                    .child(col().grow(1.0).shrink().min_w(0.0).child(text(label.clone()).font(theme::SMALL_STRONG).color(p.text).wrap()).child(text(reason.clone()).font(theme::SMALL).color(p.muted).wrap())),
            );
        }
        if !v.suggestion_note.is_empty() {
            block = block.child(text(v.suggestion_note.clone()).font(theme::SMALL).color(p.faint).wrap());
        }
        body = body.child(block);
    }

    // The profile's own rules.
    if !v.build.is_empty() {
        let mut block = col().w_full().gap(6.0).child(theme::caption("This build's own rules"));
        if v.own.is_empty() {
            block = block.child(text("None. A rule here is checked before the built-in list, for this build only.").font(theme::SMALL).color(p.muted).wrap());
        } else {
            let mut list = list_box();
            for (i, (pattern, severity, label, problem)) in v.own.iter().enumerate() {
                let state = match severity.as_str() {
                    "deadly" => 5,
                    "warning" => 4,
                    "info" => 3,
                    _ => 2,
                };
                let mut what = col().grow(1.0).shrink().min_w(0.0).child(text(pattern.clone()).font(theme::SMALL_STRONG).color(p.text).wrap());
                if !label.is_empty() && label != pattern {
                    what = what.child(text(label.clone()).font(theme::SMALL).color(p.muted).wrap());
                }
                if !problem.is_empty() {
                    what = what.child(text(format!("Left out: {problem}")).font(theme::SMALL).color(p.bad).wrap());
                }
                list = list.child(
                    row().key(format!("profile-own-{i}")).w_full().min_h(28.0).px(8.0).py(3.0).gap(8.0).center_y().fill(stripe(i))
                        .child(text(severity.clone()).font(theme::SMALL_STRONG).color(state_color(state)).w(60.0))
                        .child(what)
                        .child(theme::button("Remove", Btn::Ghost).key(format!("profile-own-{i}-remove")).on_press(move |s: &mut PanelState| s.bus.send(Cmd::ProfileRemoveRule(i)))),
                );
            }
            block = block.child(list);
        }
        block = block
            .child(
                row().w_full().gap(6.0)
                    .child(field(&s.local.rule_pattern, "profile-rule-pattern", "Text in the modifier, or /regex/", |s| &mut s.local.rule_pattern, add_profile_rule, None))
                    .child(field(&s.local.rule_label, "profile-rule-label", "Note shown beside it", |s| &mut s.local.rule_label, add_profile_rule, None)),
            )
            .child(
                row().w_full().gap(8.0).center_y()
                    .child(segments("profile-rule-severity", &["Deadly", "Warning", "Info", "Good"], s.local.rule_severity, |s, i| s.local.rule_severity = i))
                    .child(spacer())
                    .child(theme::button("Add rule", Btn::Normal).key("profile-rule-add").on_press(add_profile_rule)),
            );
        body = body.child(block);
    }

    // Every built-in rule with the profile's rating.
    let needle = s.local.profile_filter.text.trim().to_lowercase();
    let changed_only = s.local.profile_changed_only;
    let editable = !v.build.is_empty();
    body = body.child(
        row().w_full().gap(8.0).center_y()
            .child(field(&s.local.profile_filter, "profile-filter", "Filter the built-in rules", |s| &mut s.local.profile_filter, |_| {}, None))
            .child(theme::chip("Changed only", changed_only.then_some(true)).key("profile-changed-only").on_press(|s: &mut PanelState| s.local.profile_changed_only = !s.local.profile_changed_only)),
    );
    let mut list = list_box();
    let mut shown = 0;
    let mut group = String::new();
    for r in v.rules.iter().filter(|r| (!changed_only || r.state != 0) && (needle.is_empty() || [&r.label, &r.id, &r.group, &r.example, &r.note].iter().any(|t| t.to_lowercase().contains(&needle)))) {
        if r.group != group {
            group = r.group.clone();
            list = list.child(row().w_full().px(8.0).py(4.0).fill(p.surface).child(text(group.to_uppercase()).font(theme::CAPTION).color(p.faint)));
        }
        let mut what = col().grow(1.0).shrink().min_w(0.0).gap(1.0)
            .child(row().w_full().gap(6.0).center_y().child(text(r.label.clone()).font(theme::SMALL_STRONG).color(p.text).wrap().shrink().min_w(0.0)).child(text(r.id.clone()).font(theme::CAPTION).color(p.faint)));
        if !r.example.is_empty() {
            what = what.child(text(r.example.clone()).font(theme::SMALL).color(p.muted).wrap());
        }
        if !r.note.is_empty() {
            what = what.child(text(r.note.clone()).font(theme::SMALL).color(p.faint).wrap());
        }
        if r.hidden {
            what = what.child(text("Hidden under Settings → Widgets → Map check, so it is not reported whatever the profile says.").font(theme::SMALL).color(p.warn).wrap());
        }
        let mut line = col().key(format!("profile-rule-{}", r.id)).w_full().px(8.0).py(5.0).gap(4.0).fill(stripe(shown)).child(what);
        let mut picks = row().w_full().flex_wrap().gaps(4.0, 4.0).center_y();
        for (state, word) in PROFILE_STATES {
            let on = r.state == state;
            let label = if state == 0 { format!("Built-in: {}", r.default) } else { word.to_owned() };
            let c = state_color(state);
            let mut pick = el().key(format!("profile-rule-{}-{state}", r.id)).h(20.0).px(7.0).center().radius(theme::R).fill(if on { c.alpha(0.16) } else { rune::Color::TRANSPARENT }).border(1.0, if on { c.alpha(0.7) } else { p.border }).role("radio").label(label.clone()).checked(on).child(text(label).font(theme::CAPTION).color(if on { c } else { p.faint }).a11y_hidden());
            if editable {
                let id = r.id.clone();
                pick = pick.hover_border(p.border_strong).cursor(rune::Cursor::Pointer).on_press(move |s: &mut PanelState| s.bus.send(Cmd::ProfileRule { id: id.clone(), state }));
            }
            picks = picks.child(pick);
        }
        line = line.child(picks);
        list = list.child(line);
        shown += 1;
    }
    if shown == 0 {
        body.child(text(if changed_only { "The profile rates every modifier as the built-in list does." } else { "No built-in rule matches that filter." }).font(theme::SMALL).color(p.muted))
    } else {
        body.child(list)
    }
}

/// The whole map check of the inspected item: every modifier in one of four lists, so a
/// modifier nothing knows is seen to be unchecked rather than taken for safe.
pub fn map_check(item: &ItemView) -> Option<El> {
    let p = pal();
    let m = item.map.as_ref()?;
    let c = theme::tone_color(m.tone);
    let mut body = col().key("map-check").w_full().gap(6.0).child(theme::caption("Map check"));
    body = body.child(
        col().w_full().px(10.0).py(8.0).gap(2.0).radius(theme::R).fill(c.alpha(0.1)).border(1.0, c.alpha(0.5))
            .child(text(m.headline.clone()).key("map-check-headline").font(theme::BODY_STRONG).color(if m.tone == Tone::Neutral { p.text } else { c }).wrap())
            .child(if m.profile.is_empty() { el() } else { text(m.profile.clone()).font(theme::SMALL).color(p.faint).wrap() }),
    );
    let lines = |list: &[MapLineView], key: &str| {
        let mut out = col().w_full().gap(4.0);
        for (i, w) in list.iter().enumerate() {
            let c = theme::tone_color(w.tone);
            let mut line = col().key(format!("map-{key}-{i}")).w_full().px(10.0).py(7.0).gap(2.0).radius(theme::R).fill(c.alpha(0.1)).border_sides([0.0, 0.0, 0.0, 3.0], c)
                .child(text(w.text.clone()).font(theme::BODY_STRONG).color(p.text).wrap());
            let under = if w.note.is_empty() { w.label.clone() } else { format!("{} · {}", w.label, w.note) };
            if !under.is_empty() {
                line = line.child(text(under).font(theme::SMALL).color(c).wrap());
            }
            out = out.child(line);
        }
        out
    };
    if !m.dangers.is_empty() {
        body = body.child(lines(&m.dangers, "danger"));
    }
    if !m.good.is_empty() {
        body = body.child(theme::caption("Wanted")).child(lines(&m.good, "good"));
    }
    if !m.unknown.is_empty() {
        let unknown_note = if m.unknown.len() == 1 {
            "Sextant does not recognise this modifier, so it cannot say whether it is safe. Read it yourself."
        } else {
            "Sextant does not recognise these modifiers, so it cannot say whether they are safe. Read them yourself."
        };
        let mut block = col().key("map-unknown").w_full().px(10.0).py(7.0).gap(3.0).radius(theme::R).border(1.0, p.border_strong)
            .child(text(format!("Not checked · {}", m.unknown.len())).font(theme::SMALL_STRONG).color(p.text))
            .child(text(unknown_note).font(theme::SMALL).color(p.muted).wrap());
        for t in &m.unknown {
            block = block.child(text(t.clone()).font(theme::SMALL).color(p.text).wrap());
        }
        body = body.child(block);
    }
    if !m.recognised.is_empty() {
        let mut block = col().key("map-recognised").w_full().gap(2.0).child(theme::caption(&format!("Known and not reported · {}", m.recognised.len())));
        for t in &m.recognised {
            block = block.child(text(t.clone()).font(theme::SMALL).color(p.muted).wrap());
        }
        body = body.child(block);
    }
    for (i, e) in m.broken_rules.iter().enumerate() {
        body = body.child(text(format!("A rule was left out: {e}")).key(format!("map-broken-{i}")).font(theme::SMALL).color(p.warn).wrap());
    }
    Some(body)
}

pub fn tools_tab(s: &PanelState) -> El {
    // Guide, Session and Trades sit between Sheets and Map check in `tools_section`; while one
    // of them is open nothing in the first row is lit.
    let own = if s.tools_section == MAP_CHECK_SECTION { 3 } else if s.tools_section < TOOL_SECTIONS.len() { s.tools_section } else { usize::MAX };
    let pickers = row().w_full().gap(8.0).flex_wrap()
        .child(segments("tools-sec", &OWN_SECTIONS, own, |s, i| {
            s.tools_section = if i == 3 { MAP_CHECK_SECTION } else { i };
            s.bus.send(Cmd::ToolsOpen);
        }))
        .child(segments("tools-log-sec", &LOG_SECTIONS, s.tools_section.wrapping_sub(TOOL_SECTIONS.len()), |s, i| {
            s.tools_section = TOOL_SECTIONS.len() + i;
            s.bus.send(Cmd::LogPanel(true));
        }));
    let body = col().padding(14.0).gap(12.0).child(pickers);
    body.child(match s.tools_section {
        0 => regex_section(s),
        1 => strings_section(s),
        3 => super::panel_log::guide_section(s),
        4 => super::panel_log::session_section(s),
        5 => super::panel_log::trades_section(s),
        MAP_CHECK_SECTION => map_check_section(s),
        _ => sheets_section(s),
    })
}

// ------------------------------------------------------------------ sales

const SALE_WINDOWS: [&str; 4] = ["Today", "7 days", "30 days", "All"];

/// The range the Sales tab shows, as an index into its choices: 7 days at first.
pub(super) fn sale_window(s: &PanelState) -> usize {
    SALE_WINDOWS.iter().position(|w| *w == s.sales.window).unwrap_or(1)
}

fn sales_query(s: &mut PanelState) {
    s.local.sale_open = None;
    s.bus.send(Cmd::Sales { window: sale_window(s), filter: s.sales_filter.text.trim().to_owned() });
}

fn export_sales(s: &mut PanelState) {
    s.bus.send(Cmd::SalesExport(s.local.export_name.text.trim().to_owned()));
}

/// Income per day as a small bar table: the bar for the eye, the figures for the facts.
fn income_chart(v: &SalesView) -> El {
    let p = pal();
    let top = v.days.iter().map(|d| d.1).fold(0.0f32, f32::max).max(f32::EPSILON);
    let mut list = list_box();
    // Newest day first, like the sales under it.
    for (i, (date, amount, sales)) in v.days.iter().rev().enumerate() {
        let share = (amount / top).clamp(0.0, 1.0);
        list = list.child(
            row().key(format!("sales-day-{date}")).w_full().min_h(22.0).px(8.0).gap(8.0).center_y().fill(stripe(i))
                .child(text(date.clone()).font(theme::NUM).color(p.muted).w(78.0))
                .child(row().grow(1.0).shrink().min_w(0.0).h(8.0).radius(2.0).fill(p.surface).child(el().h(8.0).w_frac(share).min_w(if *amount > 0.0 { 2.0 } else { 0.0 }).radius(2.0).fill(p.accent)))
                .child(text(fmt_amount(f64::from(*amount))).font(theme::NUM).color(p.text).w(58.0))
                .child(text(format!("{sales} sold")).font(theme::SMALL).color(p.faint).w(50.0)),
        );
    }
    let mut title = format!("Income per day · {}", v.days_currency);
    if !v.days_note.is_empty() {
        title = format!("{title} · {}", v.days_note);
    }
    col().key("sales-days").w_full().gap(6.0).child(theme::caption(&title)).child(list)
}

pub fn sales_tab(s: &PanelState) -> El {
    let p = pal();
    let v = &s.sales;
    let mut body = col().padding(14.0).gap(12.0);
    if !v.signed_in && v.rows.is_empty() {
        return body
            .child(empty_hint(&["Sign in to keep your sales history", "The trade site only shows your most recent merchant sales. Sextant reads them when you ask, or on a timer while you play, and keeps them on this computer, so the history goes back as far as you have been using it."]))
            .child(row().w_full().justify_center().child(theme::button("Open account settings", Btn::Primary).key("sales-signin").on_press(|s: &mut PanelState| s.bus.send(Cmd::ShowTab("account".into())))));
    }
    if v.expired {
        body = body.child(super::panel_stash::expired_card("sales-expired"));
    }
    let busy = !v.progress.is_empty();
    let window = SALE_WINDOWS.iter().position(|w| *w == v.window).unwrap_or(1);
    let window_label = if v.window == "All" { "all time".to_owned() } else { v.window.to_lowercase() };
    let mut earned = col().gap(3.0).grow(1.0).shrink().min_w(0.0).child(theme::caption(&format!("Earned · {window_label}")));
    if v.totals.is_empty() {
        earned = earned.child(text("Nothing sold").font(theme::BODY).color(p.muted));
    } else {
        let mut line = row().gaps(4.0, 12.0).flex_wrap().items_end();
        for (i, m) in v.totals.iter().enumerate() {
            line = line.child(theme::money(m, i == 0));
        }
        earned = earned.child(line);
        let sales_count = if v.count == 1 { "1 sale".to_owned() } else { format!("{} sales", v.count) };
        let mut sub = row().gap(6.0).center_y().child(text(sales_count).font(theme::SMALL).color(p.muted));
        if let Some(m) = &v.converted {
            sub = sub.child(text("· total ≈").font(theme::SMALL).color(p.muted)).child(theme::money(m, false));
        }
        earned = earned.child(sub);
    }
    body = body.child(
        theme::card().w_full().padding(12.0).child(
            row().w_full().gap(10.0).items_end().child(earned).child(theme::button(if busy { "Refreshing…" } else { "Refresh" }, Btn::Primary).key("sales-refresh").on_press(|s: &mut PanelState| {
                if s.sales.progress.is_empty() {
                    s.bus.send(Cmd::SalesRefresh);
                }
            })),
        ),
    );
    if !v.converted_note.is_empty() {
        body = body.child(text(v.converted_note.clone()).key("sales-converted-note").font(theme::SMALL).color(p.muted).wrap());
    }
    if !v.error.is_empty() {
        body = body.child(text(v.error.clone()).key("sales-error").font(theme::SMALL).color(p.bad).wrap());
    }
    body = body
        .child(segments("sales-window", &SALE_WINDOWS, window, |s, i| {
            s.local.sale_open = None;
            s.bus.send(Cmd::Sales { window: i, filter: s.sales_filter.text.trim().to_owned() });
        }))
        .child(row().w_full().child(field(&s.sales_filter, "sales-filter", "Search your sales: item, modifier, currency, note", |s| &mut s.sales_filter, |_| {}, Some(sales_query))));
    if v.days.len() > 1 {
        body = body.child(income_chart(v));
    }
    if v.rows.is_empty() {
        body = body.child(text("No sales match.").font(theme::SMALL).color(p.muted));
    } else {
        let mut list = list_box();
        for (i, r) in v.rows.iter().enumerate() {
            let open = s.local.sale_open.as_deref() == Some(r.id.as_str());
            let id = r.id.clone();
            let mut line = row().key(format!("sale-{i}"))
                .w_full()
                .min_h(32.0)
                .px(8.0)
                .py(4.0)
                .gap(8.0)
                .center_y()
                .fill(if open { p.surface } else { stripe(i) })
                .hover_fill(p.surface)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(format!("{}: details", r.item))
                .on_press(move |s: &mut PanelState| s.local.sale_open = if open { None } else { Some(id.clone()) })
                .child(icons::icon(&r.icon, 22.0).unwrap_or_else(|| el().size(22.0, 22.0)))
                .child(col().grow(1.0).shrink().min_w(0.0).child(text(r.item.clone()).font(theme::BODY).color(theme::rarity_color(r.rarity)).truncate()).child(text(if r.detail.is_empty() { r.when.clone() } else { format!("{} · {}", r.when, r.detail) }).font(theme::SMALL).color(p.faint).truncate()));
            if let Some(m) = &r.price {
                line = line.child(theme::money(m, false));
            }
            list = list.child(line);
            if open {
                let mut detail = col().key(format!("sale-{i}-detail")).w_full().px(8.0).pl(38.0).py(6.0).gap(2.0).fill(p.surface);
                for (k, val) in &r.facts {
                    detail = detail.child(row().w_full().gap(8.0).items_start().child(text(k.clone()).font(theme::SMALL).color(p.faint).w(84.0).wrap()).child(text(val.clone()).font(theme::SMALL).color(p.text).wrap().selectable(true).grow(1.0).shrink().w(0.0)));
                }
                if !r.mods.is_empty() {
                    detail = detail.child(el().h(4.0));
                    for m in &r.mods {
                        detail = detail.child(text(m.clone()).font(theme::SMALL).color(p.muted).wrap());
                    }
                }
                list = list.child(detail);
            }
        }
        body = body.child(list);
        if v.more > 0 {
            let more_msg = if v.more == 1 {
                "1 more sale matches and is included in the totals; search or pick a shorter window to see it, or export everything below.".to_owned()
            } else {
                format!("{} more sales match and are included in the totals; search or pick a shorter window to see them, or export everything below.", v.more)
            };
            body = body.child(text(more_msg).font(theme::SMALL).color(p.faint).wrap());
        }
    }
    // Export.
    let mut export = col().key("sales-export").w_full().gap(6.0).child(theme::caption("Export to CSV")).child(
        row().w_full().gap(8.0)
            .child(field(&s.local.export_name, "sales-export-name", "File name (optional)", |s| &mut s.local.export_name, export_sales, None))
            .child(theme::button("Export CSV", Btn::Normal).key("sales-export-go").help("Write every saved sale for this league, with modifiers, to a CSV file in Sextant's data folder").on_press(export_sales)),
    );
    if !v.export_note.is_empty() {
        export = export.child(text(v.export_note.clone()).key("sales-export-note").font(theme::SMALL).color(if v.export_failed { p.bad } else { p.good }).wrap().selectable(true));
    }
    body = body.child(export);
    let mut foot = col().w_full().gap(2.0);
    if !v.updated.is_empty() {
        foot = foot.child(text(v.updated.clone()).font(theme::SMALL).color(p.faint));
    }
    if !v.poll.is_empty() {
        foot = foot.child(text(v.poll.clone()).key("sales-poll").font(theme::SMALL).color(p.faint).wrap());
    }
    body.child(foot)
}

// ------------------------------------------------------------------ modifier reference

fn family(f: &ModFamily, key: String, open: bool) -> El {
    let p = pal();
    // The text is the best tier this item level can roll; its item level goes with it.
    let best = f.tiers.iter().find(|t| t.3).or(f.tiers.first());
    let reachable = f.tiers.iter().any(|t| t.3);
    let mut head = row().w_full().min_h(24.0).px(8.0).py(3.0).gap(8.0).center_y()
        .child(el().size(6.0, 6.0).radius(3.0).fill(if f.have { p.good } else { rune::Color::TRANSPARENT }).border(1.0, if f.have { p.good } else { p.border_strong }))
        .child(text(f.text.clone()).font(theme::SMALL).color(if !reachable { p.faint } else if f.have { p.text } else { p.text.alpha(0.85) }).wrap().grow(1.0).shrink());
    if let Some(t) = best {
        let mut facts = Vec::new();
        if let Some((from, to)) = f.have_tiers.and_then(|(from, to)| Some((f.tiers.get(from)?, f.tiers.get(to)?))) {
            facts.push(match f.have_tiers {
                Some((a, b)) if a == b => format!("has {}", from.0),
                Some((a, b)) if b == a + 1 => format!("has {} or {}", from.0, to.0),
                _ => format!("has one of {} to {}", from.0, to.0),
            });
        }
        facts.push(format!("{} tier{}", f.tiers.len(), if f.tiers.len() == 1 { "" } else { "s" }));
        facts.push(format!("ilvl {}", t.1));
        if !f.chance.is_empty() {
            facts.push(f.chance.clone());
        }
        head = head.child(text(facts.join(" · ")).font(theme::SMALL).color(if f.have { p.good } else { p.faint }));
    }
    let mut c = col().key(key).w_full().child(head);
    if open {
        for (n, (tier, ilvl, line, ok)) in f.tiers.iter().enumerate() {
            let mine = f.have_tiers.is_some_and(|(from, to)| (from..=to).contains(&n));
            c = c.child(
                row().w_full().px(8.0).pl(22.0).py(2.0).gap(8.0).fill(if mine { p.good.alpha(0.10) } else { rune::Color::TRANSPARENT })
                    .child(text(tier.clone()).font(theme::SMALL_STRONG).color(if mine { p.good } else if *ok { p.accent } else { p.faint }).w(26.0))
                    .child(text(line.clone()).font(theme::SMALL).color(if *ok { p.muted } else { p.faint }).wrap().grow(1.0).shrink())
                    .child(text(format!("ilvl {ilvl}")).font(theme::SMALL).color(p.faint)),
            );
        }
    }
    c
}

/// "What can roll here": every prefix and suffix family of the inspected item's base.
pub fn modref(s: &PanelState) -> Option<El> {
    let p = pal();
    let v = &s.modref;
    if v.prefixes.is_empty() && v.suffixes.is_empty() && v.note.is_empty() {
        return None;
    }
    let mut body = col().w_full().gap(8.0).child(
        row().w_full().gap(8.0).center_y().child(theme::caption("What can roll here")).child(spacer()).child(
            theme::button(if s.modref_open { "Hide tiers" } else { "Show tiers" }, Btn::Ghost).key("modref-tiers").on_press(|s: &mut PanelState| s.modref_open = !s.modref_open),
        ),
    );
    for (title, list, have, prefix) in [("Prefixes", &v.prefixes, v.have.0, true), ("Suffixes", &v.suffixes, v.have.1, false)] {
        if list.is_empty() {
            continue;
        }
        let mut b = list_box().child(row().w_full().px(8.0).py(4.0).fill(p.surface).child(text(format!("{title} · {have} on this item")).font(theme::SMALL_STRONG).color(p.muted)));
        for (i, f) in list.iter().enumerate() {
            b = b.child(family(f, format!("modref-{}-{i}", if prefix { "p" } else { "s" }), s.modref_open));
        }
        body = body.child(b);
    }
    if !v.others.is_empty() {
        let mut b = list_box().child(row().w_full().px(8.0).py(4.0).fill(p.surface).child(text("Also on this item, but not rolled by its base").font(theme::SMALL_STRONG).color(p.muted)));
        for (line, what) in &v.others {
            b = b.child(
                row().w_full().min_h(24.0).px(8.0).py(3.0).gap(8.0).center_y()
                    .child(el().size(6.0, 6.0).radius(3.0).fill(p.good).border(1.0, p.good))
                    .child(text(line.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink())
                    .child(text(what.clone()).font(theme::SMALL).color(p.good)),
            );
        }
        body = body.child(b);
    }
    if !v.note.is_empty() {
        body = body.child(text(v.note.clone()).font(theme::SMALL).color(p.faint).wrap());
    }
    Some(body)
}

/// Whether a tab exists for the game: the stash tracker is Path of Exile's (Path of Exile 2 has
/// no stash API); merchant sales are both games'.
pub fn tab_exists(tab: Tab, poe2: bool) -> bool {
    match tab {
        Tab::Stash => !poe2,
        _ => true,
    }
}
