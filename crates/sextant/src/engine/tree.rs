//! The passive tree viewer's data: the tree of the build's game version, downloaded once and
//! cached, laid out with the build's passives marked; the lists beside it (keystones, jewels,
//! cluster jewels, what changed, what to take next); and the icon art, fetched at run time.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sextant_core::Game;
use sextant_core::build::{Build, BuildSource, TreeSpec, ascendancy_name};
use sextant_core::tree::{Allocation, DrawNode, NodeKind as TreeKind, PassiveTree, SummaryEntry, TreeLayout};
use sextant_net::treedata::{MAX_TREE_ART_BYTES, TreeClient};

#[cfg(test)]
use super::build::Shown;
use super::build::{points_at, tree_spec};
use super::price::{Done, spawn};
use super::{Engine, Msg};
use crate::config::Config;
use crate::ui::model::{NodeKind, Tone, TreeList, TreeListRow, TreeNodeView, TreeView};

/// Curved connections are flattened to this many segments.
const ARC_SEGMENTS: usize = 10;
/// Path of Exile 2 icon arrays are repacked into a grid of square cells this many pixels wide,
/// this many to a row. The viewer computes icon positions from the same two numbers.
pub const ATLAS_CELL: u32 = 64;
pub const ATLAS_COLS: u32 = 32;
/// The largest decoded icon sheet accepted, per side.
const MAX_ART_SIDE: u32 = 8192;
/// The most a compressed texture array may unpack to.
const MAX_TEXTURE_BYTES: u64 = 192 * 1024 * 1024;

enum ArtState {
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, PartialEq)]
struct ViewKey {
    game: Game,
    build: u64,
    revision: u64,
    loaded: bool,
    failed: bool,
    art: bool,
    level: Option<u32>,
}

#[derive(Default)]
pub struct TreeState {
    /// Parsed trees by game and the version a build asked for.
    trees: HashMap<(Game, String), (Arc<PassiveTree>, String)>,
    loading: HashSet<(Game, String)>,
    failed: HashMap<(Game, String), String>,
    /// The Build tab or the viewer has been opened: the tree data is worth downloading.
    wanted: bool,
    /// What the viewer was last drawn for; nothing is laid out again until it changes.
    shown: Option<ViewKey>,
    /// The lists and notes of the view last drawn, per game, for the Build tab.
    lists: [Option<(Vec<TreeList>, Vec<String>)>; 2],
    /// Icon sheets by registry key.
    art: HashMap<String, ArtState>,
}

fn kind(k: TreeKind) -> NodeKind {
    match k {
        TreeKind::Normal | TreeKind::AscendancyNormal => NodeKind::Small,
        TreeKind::Notable | TreeKind::AscendancyNotable => NodeKind::Notable,
        TreeKind::Keystone => NodeKind::Keystone,
        TreeKind::Mastery => NodeKind::Mastery,
        TreeKind::JewelSocket => NodeKind::Socket,
        TreeKind::ClassStart | TreeKind::AscendancyStart => NodeKind::Start,
    }
}

fn kind_word(k: TreeKind) -> &'static str {
    match k {
        TreeKind::Normal => "passive",
        TreeKind::Notable => "notable",
        TreeKind::Keystone => "keystone",
        TreeKind::Mastery => "mastery",
        TreeKind::JewelSocket => "jewel socket",
        TreeKind::ClassStart | TreeKind::AscendancyStart => "start",
        TreeKind::AscendancyNormal => "ascendancy passive",
        TreeKind::AscendancyNotable => "ascendancy notable",
    }
}

/// How much a stage has allocated, as far as the build alone says. Its list holds the start
/// passives and the ascendancy too, so this is more than the points spent in the main tree.
pub fn nodes_allocated(stage: &TreeSpec) -> String {
    match stage.node_count.max(stage.nodes.len()) {
        1 => "1 passive".to_owned(),
        n => format!("{n} passives with the ascendancy"),
    }
}

/// `3_30_ruthless` as people write it: `3.30 Ruthless`.
fn version_name(version: &str) -> String {
    let mut out = String::new();
    for part in version.split('_') {
        if part.starts_with(|c: char| c.is_ascii_digit()) {
            out.push_str(if out.is_empty() { "" } else { "." });
            out.push_str(part);
        } else if let Some(first) = part.chars().next() {
            out.push_str(if out.is_empty() { "" } else { " " });
            out.extend(first.to_uppercase());
            out.push_str(&part[first.len_utf8()..]);
        }
    }
    out
}

/// The stage of the build's tree to show, as an index into `build.trees`.
#[cfg(test)]
fn stage(build: &Build, chosen: Option<usize>) -> usize {
    tree_spec(build, &Shown { spec: chosen, ..Shown::default() }).0
}

/// What the tree viewer shows of a build.
#[derive(Clone, Copy, Debug, Default)]
pub struct TreeShown {
    pub spec: usize,
    /// Another stage to compare with.
    pub compare: Option<usize>,
    /// The character's level, when known.
    pub level: Option<u32>,
    /// Point the passives at their icon art.
    pub art: bool,
}

fn spec_title(build: &Build, i: usize) -> String {
    match build.trees.get(i) {
        Some(t) if !t.title.trim().is_empty() => t.title.clone(),
        _ => format!("Tree {}", i + 1),
    }
}

/// What stage `spec` has allocated. The game's `.build` files are one list of passives with a
/// level interval each, so a stage of such a file is everything held when the stage begins.
pub fn stage_allocation(build: &Build, spec: usize, tree: &PassiveTree) -> Allocation {
    if build.source == BuildSource::BuildFile {
        let at = build.trees.get(spec).and_then(|t| t.level_range).map(|r| r.0);
        build.planner_allocation(at, Some(tree))
    } else {
        build.allocation_in(spec, tree)
    }
}

/// The registry key of one of Path of Building 2's texture arrays: version and file. A sprite
/// sheet's key is its address.
fn texture_key(label: &str, file: &str) -> String {
    format!("poe2|{label}|{file}")
}

/// Where a node's icon is: sheet key and rectangle.
fn node_art(tree: &PassiveTree, label: &str, n: &DrawNode) -> Option<(String, [u32; 4])> {
    let source = tree.node(n.id);
    if !tree.sprite_sheets().is_empty() {
        // Masteries have one icon while idle and another once taken.
        let icon = match (n.kind, n.allocated) {
            (TreeKind::Mastery, true) => source.and_then(|s| s.active_icon.as_deref()).or(n.icon.as_deref()),
            (TreeKind::Mastery, false) => source.and_then(|s| s.inactive_icon.as_deref()).or(n.icon.as_deref()),
            _ => n.icon.as_deref(),
        }?;
        let sprite = tree.node_sprite(icon, n.kind, n.allocated)?;
        return Some((sprite.sheet.url(), sprite.rect));
    }
    let icon = n.icon.as_deref()?;
    let (array, layer) = tree.texture(icon, !n.allocated)?;
    let i = layer.checked_sub(1)?;
    Some((texture_key(label, &array.file), [(i % ATLAS_COLS) * ATLAS_CELL, (i / ATLAS_COLS) * ATLAS_CELL, ATLAS_CELL, ATLAS_CELL]))
}

fn entry_row(e: &SummaryEntry, tone: Tone) -> TreeListRow {
    TreeListRow { name: e.name.clone(), detail: e.stats.join(" · "), pos: Some([e.x, e.y]), id: e.id, tone }
}

fn list(title: &str, entries: &[SummaryEntry], note: &str) -> Option<TreeList> {
    (!entries.is_empty()).then(|| TreeList { title: title.to_owned(), rows: entries.iter().map(|e| entry_row(e, Tone::Neutral)).collect(), note: note.to_owned() })
}

/// The stage a Path of Building stage builds on: the one whose levels end where this one's
/// begin, else the stage listed before it when that one is smaller.
fn previous_stage(build: &Build, spec: usize) -> Option<usize> {
    let from = build.trees.get(spec)?.level_range.map(|r| r.0);
    let by_level = from.and_then(|from| build.trees.iter().enumerate().filter(|(i, t)| *i != spec && t.level_range.is_some_and(|r| r.1 < from)).max_by_key(|(_, t)| t.level_range.map(|r| r.1)).map(|(i, _)| i));
    by_level.or_else(|| spec.checked_sub(1).filter(|p| build.trees[*p].nodes.len() < build.trees[spec].nodes.len()))
}

/// "What to take next": the levelling order of the stage, starting where a character of this
/// level stands.
pub fn next_passives(build: &Build, spec: usize, level: Option<u32>, tree: &PassiveTree) -> Option<TreeList> {
    let row = |s: &sextant_core::tree::LevellingStep| {
        let mut detail = vec![kind_word(s.kind).to_owned()];
        if s.ascendancy && !matches!(s.kind, TreeKind::AscendancyNormal | TreeKind::AscendancyNotable) {
            detail.push("ascendancy".into());
        }
        if let Some(set) = s.weapon_set {
            detail.push(format!("weapon set {set}"));
        }
        if s.free {
            detail.push("costs no point".into());
        }
        if !s.choice.is_empty() {
            detail.push(format!("choose {}", s.choice.join("; ")));
        }
        TreeListRow {
            name: if s.refund { format!("Refund {}", s.name) } else { s.name.clone() },
            detail: detail.join(" · "),
            pos: tree.node(s.id).map(|n| [n.x, n.y]),
            id: s.id,
            tone: if s.refund { Tone::Bad } else if s.ascendancy { Tone::Info } else { Tone::Neutral },
        }
    };
    if build.source == BuildSource::BuildFile {
        // The file lists its passives in the order to take them, each with the levels it is held.
        let (steps, note) = match level {
            Some(level) => {
                // What is still held or comes later; passives whose levels have passed are gone.
                let target = build.planner_allocation_from(level, Some(tree));
                let have = build.planner_allocation(Some(level), Some(tree));
                (tree.levelling_order(Some(&have), &target), format!("In the order the .build file lists them, after what it has taken by level {level}."))
            }
            None => (tree.levelling_order(None, &build.planner_allocation(None, Some(tree))), "The whole order of the .build file. Your character's level is not known yet: it is read from the game log when you log in or level up.".to_owned()),
        };
        return (!steps.is_empty()).then(|| TreeList { title: "Next passives".into(), rows: steps.iter().map(row).collect(), note });
    }
    let alloc = build.allocation_in(spec, tree);
    let previous = previous_stage(build, spec).map(|p| (p, build.allocation_in(p, tree)));
    let steps = tree.levelling_order(previous.as_ref().map(|(_, a)| a), &alloc);
    if steps.is_empty() {
        return None;
    }
    let mut note = if build.source == BuildSource::Mobalytics {
        "In the order this stage's build file from Mobalytics lists them.".to_owned()
    } else {
        "Path of Building saves no order, so this is a route Sextant worked out: every step connects to one before it, a branch is finished before the next begins, and ascendancy passives come last. The author may have meant another route.".to_owned()
    };
    if let Some((p, _)) = &previous {
        note.push_str(&format!(" It starts from the stage “{}”.", spec_title(build, *p)));
    }
    let mut skip = 0usize;
    if let Some(level) = level {
        let budget = points_at(build.game, level, build.extras.bandit.as_deref());
        // Steps count as done while the points they bring the total to are there. (A PoE2 passive
        // of the weapon set with fewer passives brings it no further.)
        let mut spent = previous.as_ref().map(|(_, a)| tree.main_points(a)).unwrap_or_default();
        let paid: Vec<_> = steps.iter().filter(|s| !s.refund && !s.ascendancy && !s.free).collect();
        for s in &paid {
            spent.add(s.weapon_set);
            if spent.total() > budget {
                break;
            }
            skip += 1;
        }
        let paid = paid.len();
        let pts = if budget == 1 { "1 passive point".to_owned() } else { format!("{budget} passive points") };
        let skipped = match skip {
            0 => "none of this stage's steps are skipped".to_owned(),
            1 => "the first step is taken as done".to_owned(),
            n => format!("the first {n} steps are taken as done"),
        };
        note.push_str(&format!(" A level {level} character has about {pts} (levels plus the quest rewards usual by then), so {skipped}."));
        if skip == paid && paid > 0 {
            note.push_str(" That covers every main-tree passive of this stage.");
        }
    } else {
        note.push_str(" Your character's level is not known yet, so the route is shown from its start.");
    }
    // Skip the main-tree steps the character's points already cover; refunds and ascendancy stay.
    let mut left = skip;
    let rows: Vec<TreeListRow> = steps
        .iter()
        .filter(|s| {
            if left > 0 && !s.refund && !s.ascendancy {
                if !s.free {
                    left -= 1;
                }
                return false;
            }
            true
        })
        .map(row)
        .collect();
    Some(TreeList { title: "Next passives".into(), rows, note })
}

/// Lays the build's passives out on `tree`, showing what its author left active.
pub fn tree_view(build: &Build, spec: usize, tree: &PassiveTree, label: &str) -> TreeView {
    tree_view_with(build, &TreeShown { spec, ..TreeShown::default() }, tree, label)
}

/// Lays the build's passives out on `tree`.
pub fn tree_view_with(build: &Build, shown: &TreeShown, tree: &PassiveTree, label: &str) -> TreeView {
    let spec = shown.spec;
    let Some(stage) = build.trees.get(spec) else { return TreeView::default() };
    let alloc = stage_allocation(build, spec, tree);
    let layout = TreeLayout::new(tree, &alloc);
    let version = version_name(label);

    // Against another stage: what this one adds and drops.
    let compare = shown.compare.filter(|c| *c != spec && *c < build.trees.len());
    let diff = compare.map(|c| tree.diff(&stage_allocation(build, c, tree), &alloc));
    let (added, removed): (HashSet<u32>, HashSet<u32>) = match &diff {
        Some(d) => (d.added.iter().map(|e| e.id).collect(), d.removed.iter().map(|e| e.id).collect()),
        None => Default::default(),
    };

    let mut sheets: Vec<String> = Vec::new();
    let nodes: Vec<TreeNodeView> = layout
        .nodes
        .iter()
        .map(|n| {
            let tint = match n.attribute.as_deref() {
                Some("Strength") => 1,
                Some("Dexterity") => 2,
                Some("Intelligence") => 3,
                _ => 0,
            };
            let mut tag = Vec::new();
            if n.mastery_chosen {
                tag.push("The effect this build chose".to_owned());
            } else if n.allocated && n.kind == TreeKind::Mastery {
                tag.push("The build does not say which effect it chose".to_owned());
            }
            if let Some(w) = n.weapon_set {
                tag.push(format!("Weapon set {w} only"));
            }
            let (mut name, mut stats) = (n.name.clone(), n.stats.clone());
            // A tattoo, a runegraft or a jewel replaces the passive; the layout already shows the new one.
            if let Some(by) = &n.changed_by {
                let original = tree.node(n.id).map(|t| t.name.as_str()).filter(|o| !o.is_empty() && *o != name);
                tag.push(match original {
                    Some(o) => format!("Changed by {by} · was {o}"),
                    None => format!("Changed by {by}"),
                });
            }
            if n.generated {
                let from = layout.clusters.iter().find(|c| c.nodes.contains(&n.id)).map(|c| c.jewel.as_str()).unwrap_or("a cluster jewel");
                tag.push(format!("Added by {from}"));
            }
            if let Some((_, jewel)) = stage.jewels.iter().find(|(id, _)| *id == n.id) {
                tag.push(if jewel.base.is_empty() || jewel.base == jewel.name { "Jewel socketed here".to_owned() } else { format!("{} socketed here", jewel.base) });
                name = jewel.name.clone();
                stats = jewel.facts.iter().map(|(l, v)| format!("{l}: {v}")).chain(jewel.mods.iter().cloned()).collect();
            } else if let Some(jewel) = alloc.jewels.iter().find(|j| j.socket == n.id) {
                tag.push(if jewel.base.is_empty() || jewel.base == jewel.name { "Jewel socketed here".to_owned() } else { format!("{} socketed here", jewel.base) });
                name = jewel.name.clone();
                stats = jewel.lines.clone();
            }
            if let Some((_, note)) = stage.node_notes.iter().find(|(id, _)| *id == n.id) {
                stats.push(format!("Author's note: {note}"));
            }
            let diff = if added.contains(&n.id) { 1 } else if removed.contains(&n.id) { -1 } else { 0 };
            let art = shown.art.then(|| node_art(tree, label, n)).flatten().and_then(|(key, rect)| {
                let i = sheets.iter().position(|k| *k == key).unwrap_or_else(|| {
                    sheets.push(key);
                    sheets.len() - 1
                });
                u16::try_from(i).ok().map(|i| (i, rect))
            });
            TreeNodeView {
                pos: [n.x, n.y],
                kind: kind(n.kind),
                taken: n.allocated,
                ascendancy: n.ascendancy,
                name,
                stats,
                tint,
                tag: tag.join(" · "),
                id: n.id,
                reminder: n.reminder.clone(),
                flavour: n.flavour.clone().unwrap_or_default(),
                diff,
                art,
            }
        })
        .collect();
    let edges = layout
        .edges
        .iter()
        .map(|e| {
            let points = match &e.arc {
                Some(arc) => arc.points(ARC_SEGMENTS),
                None => vec![e.from, e.to],
            };
            (points, e.allocated)
        })
        .collect();

    let b = &layout.bounds;
    let total = layout.total_points;
    let spent = layout.main_points.total();
    let mut points = vec![match total.filter(|t| t.total > 0) {
        Some(t) => format!("{spent} of {} points", t.total),
        None => format!("{spent} {}", if spent == 1 { "point" } else { "points" }),
    }];
    points.extend(layout.main_points.weapon_sets.iter().map(|(set, n)| format!("weapon set {set}: {n}")));
    // A bloodline is paid for with ascendancy points: there is one pool for both.
    let ascended = layout.ascendancy_points + layout.bloodline_points;
    if ascended > 0 {
        let mut line = match total.filter(|t| t.ascendancy > 0) {
            Some(t) => format!("{ascended} of {} ascendancy", t.ascendancy),
            None => format!("{ascended} ascendancy"),
        };
        if layout.bloodline_points > 0 {
            line.push_str(&format!(" ({} in the bloodline)", layout.bloodline_points));
        }
        points.push(line);
    }
    if let Some(a) = alloc.ascendancy.as_deref().and_then(|a| tree.ascendancy(alloc.class.as_deref(), a)).map(|a| a.name.clone()).or_else(|| build.ascendancy.as_deref().map(|a| ascendancy_name(a).unwrap_or(a).to_owned())).filter(|a| !a.is_empty()) {
        points.push(a);
    }
    points.push(format!("tree {version}"));

    // Everything the drawing cannot show, said once each. Missing passives lead.
    let mut notes = Vec::new();
    if !layout.unknown_ids.is_empty() {
        notes.push(if layout.unknown_ids.len() == 1 {
            format!("1 of this build's passives is not in tree {version} and is not drawn.")
        } else {
            format!("{} of this build's passives are not in tree {version} and are not drawn.", layout.unknown_ids.len())
        });
    }
    // Files of the Ruthless tree exist from 3.24 on.
    if stage.version.contains("ruthless") && !label.contains("ruthless") {
        notes.push(format!("This stage is on the Ruthless tree of its version, which Grinding Gear Games do not offer as a file. The normal tree {version} is shown instead: the texts of some passives differ."));
    }
    for (_, jewel) in stage.jewels.iter().filter(|(_, j)| j.base.contains("Timeless Jewel")) {
        let changed = layout.nodes.iter().filter(|n| n.changed_by.as_deref() == Some(jewel.name.as_str())).count();
        notes.push(if changed == 1 {
            format!("{}: the 1 passive it changes is shown as the build recorded it.", jewel.name)
        } else if changed > 0 {
            format!("{}: the {changed} passives it changes are shown as the build recorded them.", jewel.name)
        } else {
            format!("{} is a timeless jewel. It is shown on its socket only: its passive transformations are not drawn because this build does not record them and Sextant has no lookup tables for timeless jewels.", jewel.name)
        });
    }
    for c in layout.clusters.iter() {
        if let Some(problem) = &c.problem {
            notes.push(format!("{}: its passives are not drawn ({problem}).", c.jewel));
        }
    }

    let s = &layout.summary;
    let mut lists: Vec<TreeList> = Vec::new();
    if let Some(d) = &diff {
        let from = compare.map(|c| spec_title(build, c)).unwrap_or_default();
        let mut rows: Vec<TreeListRow> = d.added.iter().map(|e| TreeListRow { name: format!("+ {}", e.name), ..entry_row(e, Tone::Good) }).collect();
        rows.extend(d.removed.iter().map(|e| TreeListRow { name: format!("− {}", e.name), ..entry_row(e, Tone::Bad) }));
        rows.extend(d.masteries_changed.iter().map(|e| TreeListRow { name: format!("↻ {}", e.name), ..entry_row(e, Tone::Info) }));
        let take_p = if d.added.len() == 1 { "passive" } else { "passives" };
        let add_pts = if d.added_points == 1 { "point" } else { "points" };
        let rem_pts = if d.removed_points == 1 { "point" } else { "points" };
        let mut note = format!("Against “{from}”: {} {take_p} to take ({} {add_pts}), {} to refund ({} {rem_pts}), {} in both.", d.added.len(), d.added_points, d.removed.len(), d.removed_points, d.unchanged);
        if let Some(other) = compare.map(|c| build.trees[c].version.as_str()).filter(|v| *v != stage.version) {
            note.push_str(&format!(" They are on different versions of the tree ({} and {}): what the game changed in between is listed too.", version_name(other), version_name(&stage.version)));
        }
        if !d.masteries_changed.is_empty() {
            note.push_str(" ↻ marks a passive both have with another choice on it: what is written there is this stage's.");
        }
        lists.push(TreeList { title: "Changes".into(), rows, note });
    }
    lists.extend(next_passives(build, spec, shown.level, tree));
    lists.extend(list("Keystones", &s.keystones, ""));
    lists.extend(list("Notables", &s.notables, ""));
    lists.extend(list("Ascendancy", &s.ascendancy_notables, ""));
    lists.extend(list("Masteries", &s.masteries, "Each with the effect the build chose; no text where the build does not say."));
    lists.extend(list("Cluster notables", &s.cluster_notables, "Granted by the cluster jewels below."));
    if !layout.clusters.is_empty() {
        let rows = layout
            .clusters
            .iter()
            .map(|c| {
                let mut detail = Vec::new();
                if let Some(p) = &c.problem {
                    detail.push(format!("Not drawn: {p}"));
                }
                if let Some(k) = &c.keystone {
                    detail.push(format!("Keystone: {k}"));
                }
                if !c.notables.is_empty() {
                    detail.push(format!("Notables: {}", c.notables.join(", ")));
                }
                if let Some(small) = &c.small_passive {
                    detail.push(format!("Small passives: {small}"));
                }
                if c.problem.is_none() {
                    detail.push(format!("{} {} drawn", c.nodes.len(), if c.nodes.len() == 1 { "passive" } else { "passives" }));
                }
                let pos = layout.nodes.iter().find(|n| n.id == c.socket).map(|n| [n.x, n.y]);
                TreeListRow { name: c.jewel.clone(), detail: detail.join(" · "), pos, id: c.socket, tone: if c.problem.is_some() { Tone::Warn } else { Tone::Neutral } }
            })
            .collect();
        lists.push(TreeList { title: "Cluster jewels".into(), rows, note: String::new() });
    }
    lists.extend(list("Jewels", &s.jewels, "Jewels in allocated sockets."));
    lists.extend(list("Changed passives", &s.changed, "Passives a tattoo, a runegraft or a jewel turned into something else."));
    if !layout.unknown_ids.is_empty() {
        let rows = layout.unknown_ids.iter().map(|id| TreeListRow { name: id.clone(), detail: "not in this tree".into(), pos: None, id: 0, tone: Tone::Warn }).collect();
        lists.push(TreeList { title: "Not in this tree".into(), rows, note: format!("Passive IDs the build lists that tree {version} does not have: the build was made for another game version, or they belong to a jewel Sextant could not place.") });
    }

    let ascendancy = {
        let mut out: Option<[f32; 4]> = None;
        for n in layout.nodes.iter().filter(|n| n.ascendancy) {
            let b = out.get_or_insert([n.x, n.y, n.x, n.y]);
            *b = [b[0].min(n.x), b[1].min(n.y), b[2].max(n.x), b[3].max(n.y)];
        }
        out
    };
    TreeView {
        build: if build.name.trim().is_empty() { build.class.clone() } else { build.name.clone() },
        nodes,
        edges,
        bounds: [b.min[0], b.min[1], b.max[0], b.max[1]],
        // The ascendancy sits far from the main tree; the first look frames the main tree.
        focus: layout.allocated_main_bounds.as_ref().or(layout.allocated_bounds.as_ref()).map(|b| [b.min[0], b.min[1], b.max[0], b.max[1]]),
        specs: (0..build.trees.len()).map(|i| spec_title(build, i)).collect(),
        spec,
        points: points.join(" · "),
        note: notes.first().cloned().unwrap_or_default(),
        poe2: build.game == Game::Poe2,
        spec_details: build
            .trees
            .iter()
            .enumerate()
            .map(|(i, t)| {
                // A stage of another tree version cannot be counted on this one.
                let mut d = vec![if t.version == stage.version {
                    let points = tree.main_points(&stage_allocation(build, i, tree)).total();
                    format!("{points} {}", if points == 1 { "point" } else { "points" })
                } else {
                    nodes_allocated(t)
                }];
                if let Some((a, b)) = t.level_range {
                    d.push(if b >= 100 { format!("from level {a}") } else if a == b || b == 0 { format!("level {a}") } else { format!("levels {a}–{b}") });
                }
                if t.active {
                    d.push("the author's choice".into());
                }
                d.join(" · ")
            })
            .collect(),
        compare,
        lists,
        notes,
        sheets,
        ascendancy,
    }
}

// ------------------------------------------------------------------ icon art

/// Decodes a sprite sheet (JPEG, PNG or WebP, as the official tree data names them) to RGBA.
pub fn decode_sheet(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("the sheet is not an image Sextant can read: {e}"))?;
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 || w > MAX_ART_SIDE || h > MAX_ART_SIDE {
        return Err(format!("the sheet is {w}×{h} pixels, outside what is accepted"));
    }
    Ok((w, h, image.into_rgba8().into_raw()))
}

fn rgb565(c: u16) -> [u8; 3] {
    let (r, g, b) = (u32::from(c >> 11) & 31, u32::from(c >> 5) & 63, u32::from(c) & 31);
    [((r * 255 + 15) / 31) as u8, ((g * 255 + 31) / 63) as u8, ((b * 255 + 15) / 31) as u8]
}

/// Decodes one BC1 (DXT1) image of `w`×`h` pixels into `out` (RGBA, `w * h * 4` bytes).
fn decode_bc1(data: &[u8], w: usize, h: usize, out: &mut [u8]) {
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    for by in 0..bh {
        for bx in 0..bw {
            let Some(block) = data.get((by * bw + bx) * 8..(by * bw + bx) * 8 + 8) else { return };
            let (c0, c1) = (u16::from_le_bytes([block[0], block[1]]), u16::from_le_bytes([block[2], block[3]]));
            let (a, b) = (rgb565(c0), rgb565(c1));
            let mix = |x: u8, y: u8, wx: u32, wy: u32| ((u32::from(x) * wx + u32::from(y) * wy) / (wx + wy)) as u8;
            let palette: [[u8; 4]; 4] = if c0 > c1 {
                [[a[0], a[1], a[2], 255], [b[0], b[1], b[2], 255], [mix(a[0], b[0], 2, 1), mix(a[1], b[1], 2, 1), mix(a[2], b[2], 2, 1), 255], [mix(a[0], b[0], 1, 2), mix(a[1], b[1], 1, 2), mix(a[2], b[2], 1, 2), 255]]
            } else {
                [[a[0], a[1], a[2], 255], [b[0], b[1], b[2], 255], [mix(a[0], b[0], 1, 1), mix(a[1], b[1], 1, 1), mix(a[2], b[2], 1, 1), 255], [0, 0, 0, 0]]
            };
            let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
            for py in 0..4 {
                for px in 0..4 {
                    let (x, y) = (bx * 4 + px, by * 4 + py);
                    if x < w && y < h {
                        let at = (y * w + x) * 4;
                        out[at..at + 4].copy_from_slice(&palette[((bits >> ((py * 4 + px) * 2)) & 3) as usize]);
                    }
                }
            }
        }
    }
}

/// Shrinks or stretches a square RGBA image to `ATLAS_CELL` pixels a side (box filter when
/// shrinking by a whole factor, nearest otherwise).
fn fit_cell(src: &[u8], side: usize) -> Vec<u8> {
    let cell = ATLAS_CELL as usize;
    let mut out = vec![0u8; cell * cell * 4];
    if side == cell {
        out.copy_from_slice(&src[..cell * cell * 4]);
        return out;
    }
    let whole = side > cell && side.is_multiple_of(cell);
    let f = side / cell.max(1);
    for y in 0..cell {
        for x in 0..cell {
            let at = (y * cell + x) * 4;
            if whole {
                let mut sum = [0u32; 4];
                for sy in 0..f {
                    for sx in 0..f {
                        let s = ((y * f + sy) * side + x * f + sx) * 4;
                        for c in 0..4 {
                            sum[c] += u32::from(src[s + c]);
                        }
                    }
                }
                for c in 0..4 {
                    out[at + c] = (sum[c] / (f * f) as u32) as u8;
                }
            } else {
                let s = ((y * side / cell) * side + x * side / cell) * 4;
                out[at..at + 4].copy_from_slice(&src[s..s + 4]);
            }
        }
    }
    out
}

/// Unpacks a Path of Building 2 texture array (a zstd-compressed DDS file holding a stack of
/// BC1 images) into one RGBA sheet: layer `n` (from 0) sits in cell `n` of a grid of
/// [`ATLAS_COLS`] columns of [`ATLAS_CELL`]-pixel squares.
pub fn decode_texture_array(compressed: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    use std::io::Read;
    let mut dds = Vec::new();
    let decoder = ruzstd::decoding::StreamingDecoder::new(compressed).map_err(|e| format!("the texture file is not zstd data: {e}"))?;
    decoder.take(MAX_TEXTURE_BYTES + 1).read_to_end(&mut dds).map_err(|e| format!("the texture file could not be unpacked: {e}"))?;
    if dds.len() as u64 > MAX_TEXTURE_BYTES {
        return Err("the texture file unpacks to more than Sextant accepts".into());
    }
    decode_dds_array(&dds)
}

/// The DDS part of [`decode_texture_array`].
pub fn decode_dds_array(dds: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let word = |at: usize| dds.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if dds.get(..4) != Some(b"DDS ") || word(4) != Some(124) {
        return Err("the texture is not a DDS file".into());
    }
    let (height, width, mips) = (word(12).unwrap_or(0) as usize, word(16).unwrap_or(0) as usize, word(28).unwrap_or(1).max(1) as usize);
    let four_cc = dds.get(84..88).unwrap_or_default();
    let (mut data_at, mut layers) = (128usize, 1usize);
    match four_cc {
        b"DXT1" => {}
        b"DX10" => {
            // DXGI_FORMAT_BC1_TYPELESS, _UNORM, _UNORM_SRGB.
            let format = word(128).unwrap_or(0);
            if !(70..=72).contains(&format) {
                return Err(format!("the texture uses DXGI format {format}; only BC1 is read"));
            }
            layers = word(140).unwrap_or(1).max(1) as usize;
            data_at = 148;
        }
        other => return Err(format!("the texture uses the format {}; only BC1 is read", String::from_utf8_lossy(other))),
    }
    if width == 0 || width != height || width > 1024 || layers > 16384 {
        return Err(format!("the texture holds {layers} images of {width}×{height} pixels, which is not an icon array"));
    }
    // A square of `width` halves down to one pixel in 1 + log2(width) steps; a header claiming
    // more would have the sizes below shift past the word.
    if mips > 1 + width.ilog2() as usize {
        return Err(format!("the texture claims {mips} sizes of a {width}-pixel image"));
    }
    let mip_bytes = |level: usize| (width >> level).max(1).div_ceil(4) * (height >> level).max(1).div_ceil(4) * 8;
    let layer_bytes: usize = (0..mips).map(mip_bytes).sum();
    if dds.len() < data_at + layers * layer_bytes {
        return Err("the texture file is shorter than its header says".into());
    }
    // The smallest stored size that is still at least a cell wide is the one unpacked.
    let level = (0..mips).rev().find(|l| (width >> l) >= ATLAS_CELL as usize).unwrap_or(0);
    let side = (width >> level).max(1);
    let skip: usize = (0..level).map(mip_bytes).sum();
    let (cell, cols) = (ATLAS_CELL as usize, ATLAS_COLS as usize);
    let rows = layers.div_ceil(cols);
    let (w, h) = (cols * cell, rows * cell);
    if h as u32 > MAX_ART_SIDE {
        return Err("the texture holds more icons than fit one sheet".into());
    }
    let mut out = vec![0u8; w * h * 4];
    let mut image = vec![0u8; side * side * 4];
    for layer in 0..layers {
        let at = data_at + layer * layer_bytes + skip;
        decode_bc1(&dds[at..at + mip_bytes(level)], side, side, &mut image);
        let fitted = fit_cell(&image, side);
        let (cx, cy) = ((layer % cols) * cell, (layer / cols) * cell);
        for y in 0..cell {
            let to = ((cy + y) * w + cx) * 4;
            out[to..to + cell * 4].copy_from_slice(&fitted[y * cell * 4..(y + 1) * cell * 4]);
        }
    }
    Ok((w as u32, h as u32, out))
}

/// Reads an icon sheet from the cache directory, downloading it first when it is not there.
fn load_art(cfg: &sextant_net::trade::ClientConfig, tree: &PassiveTree, label: &str, key: &str) -> Result<(u32, u32, Vec<u8>), String> {
    load_art_in(cfg, tree, label, key, &Config::cache_dir().join("tree-art"))
}

fn load_art_in(cfg: &sextant_net::trade::ClientConfig, tree: &PassiveTree, label: &str, key: &str, dir: &std::path::Path) -> Result<(u32, u32, Vec<u8>), String> {
    let client = TreeClient::new(cfg).map_err(|e| e.to_string())?;
    let read = |path: std::path::PathBuf| -> Result<Vec<u8>, String> {
        let size = std::fs::metadata(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?.len();
        if size > MAX_TREE_ART_BYTES {
            return Err(format!("{} is larger than the {} MB accepted for tree art", path.display(), MAX_TREE_ART_BYTES / (1024 * 1024)));
        }
        std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    if let Some(sheet) = tree.sprite_sheets().iter().find(|s| s.url() == key) {
        let path = client.sprite_sheet(sheet, dir).map_err(|e| e.to_string())?;
        return decode_sheet(&read(path)?);
    }
    let array = tree.texture_arrays().iter().find(|t| texture_key(label, &t.file) == key).ok_or("the tree data no longer names this texture")?;
    let path = client.texture_array(label, array, dir).map_err(|e| e.to_string())?;
    decode_texture_array(&read(path)?)
}

impl Engine {
    /// The Build tab or the viewer is open: download the tree data if it is not here.
    pub(super) fn want_tree(&mut self) {
        if !self.tree.wanted {
            self.tree.wanted = true;
            self.tree.shown = None;
        }
    }

    /// A tree that is already in memory; an empty version means the newest one.
    pub(super) fn loaded_tree(&self, game: Game, version: &str) -> Option<Arc<PassiveTree>> {
        self.tree.trees.get(&(game, version.to_owned())).map(|(t, _)| t.clone())
    }

    /// The lists and notes of the active build's tree, for the Build tab.
    pub(super) fn tree_lists(&self, game: Game) -> (Vec<TreeList>, Vec<String>) {
        self.tree.lists[game as usize].clone().unwrap_or_default()
    }

    /// Redraws the tree viewer for the active build, downloading the tree if it is not here yet.
    /// Nothing is laid out again while the build, what is shown of it and the data are the same.
    pub(super) fn refresh_tree(&mut self) {
        let game = self.active;
        let i = game as usize;
        let poe2 = game == Game::Poe2;
        let shown = self.build_shown(game);
        let Some(stored) = self.builds.library.active(game) else {
            self.tree.shown = None;
            self.tree.lists[i] = None;
            return self.ui.update_tree(move |s| s.set(TreeView { poe2, note: "Import a build to see its passive tree.".into(), ..TreeView::default() }));
        };
        let (spec, _) = tree_spec(&stored.build, &shown);
        let name = stored.name();
        let Some(wanted) = stored.build.trees.get(spec) else {
            self.tree.shown = None;
            self.tree.lists[i] = Some((Vec::new(), vec!["This build has no passive tree.".into()]));
            return self.ui.update_tree(move |s| s.set(TreeView { build: name, poe2, note: "This build has no passive tree.".into(), ..TreeView::default() }));
        };
        let key = (game, wanted.version.clone());
        let loaded = self.tree.trees.get(&key).cloned();
        let failed = self.tree.failed.get(&key).cloned();
        let art = self.cfg.builds.tree_art;
        let view_key = ViewKey { game, build: stored.id, revision: self.builds.revision, loaded: loaded.is_some(), failed: failed.is_some(), art, level: shown.level };
        if self.tree.shown.as_ref() == Some(&view_key) {
            return;
        }
        let view = match &loaded {
            Some((tree, label)) => {
                let compare = self.builds.compare[i];
                let mut view = tree_view_with(&stored.build, &TreeShown { spec, compare, level: shown.level, art }, tree, label);
                view.build = name;
                view
            }
            None => {
                let note = match (&failed, self.tree.wanted) {
                    (Some(e), _) => format!("The passive tree could not be downloaded: {e}"),
                    (None, true) => "Downloading the passive tree…".to_owned(),
                    (None, false) => "The passive tree is loaded when the Build tab or the tree viewer is opened.".to_owned(),
                };
                TreeView { build: name, poe2, note: note.clone(), notes: vec![note], ..TreeView::default() }
            }
        };
        self.tree.shown = Some(view_key);
        self.tree.lists[i] = Some((view.lists.clone(), view.notes.clone()));
        if loaded.is_none() && failed.is_none() && self.tree.wanted {
            self.load_tree(key.clone());
        }
        if let Some((tree, label)) = &loaded {
            self.load_tree_art(tree.clone(), label.clone(), &view.sheets);
        }
        // Changing stage keeps the camera, so the difference between two stages can be seen.
        self.ui.update_tree(move |s| {
            let same = s.view.build == view.build && !s.view.nodes.is_empty() && s.view.poe2 == view.poe2 && (s.view.bounds == view.bounds || s.view.nodes.len() == view.nodes.len());
            if same { s.replace(view) } else { s.set(view) }
        });
    }

    /// Fetches and decodes the icon sheets a view points at, once each.
    fn load_tree_art(&mut self, tree: Arc<PassiveTree>, label: String, sheets: &[String]) {
        for key in sheets {
            if self.tree.art.contains_key(key) {
                continue;
            }
            if crate::ui::tree::has_art(key) {
                self.tree.art.insert(key.clone(), ArtState::Ready);
                continue;
            }
            self.tree.art.insert(key.clone(), ArtState::Loading);
            let (cfg, bus, tree, label, key) = (self.net_config(), self.bus.clone(), tree.clone(), label.clone(), key.clone());
            spawn("tree-art", move || {
                let result = load_art(&cfg, &tree, &label, &key);
                bus.post(Msg::Done(Done::TreeArt { key, result }));
            });
        }
    }

    pub(super) fn on_tree_art(&mut self, key: String, result: Result<(u32, u32, Vec<u8>), String>) {
        match result {
            Ok((w, h, rgba)) => {
                crate::ui::tree::put_art(&key, w, h, rgba);
                self.tree.art.insert(key, ArtState::Ready);
                if !self.tree.art.values().any(|s| matches!(s, ArtState::Failed)) {
                    crate::status::clear("tree.art");
                }
                // The view already points at the sheet; it only has to be drawn again.
                self.ui.update_tree(|s| s.art_arrived());
            }
            Err(e) => {
                crate::status::warn("tree.art", "Passive tree icons", format!("An icon sheet could not be loaded: {e}"), "Those passives are drawn as plain shapes. Icons can be turned off under Settings → Widgets → Builds.");
                self.tree.art.insert(key, ArtState::Failed);
            }
        }
    }

    fn load_tree(&mut self, key: (Game, String)) {
        if !self.tree.loading.insert(key.clone()) {
            return;
        }
        let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
        spawn("tree", move || {
            let (game, version) = key.clone();
            let wanted = Some(version.as_str()).filter(|v| !v.trim().is_empty());
            let result = TreeClient::new(&cfg).and_then(|c| c.fetch(game, wanted, &cache)).map(|(tree, label)| (Arc::new(tree), label)).map_err(|e| e.to_string());
            bus.post(Msg::Done(Done::Tree { key, result }));
        });
    }

    pub(super) fn on_tree(&mut self, key: (Game, String), result: Result<(Arc<PassiveTree>, String), String>) {
        self.tree.loading.remove(&key);
        match result {
            Ok(found) => {
                crate::status::clear("tree");
                self.tree.trees.insert(key, found);
            }
            Err(e) => {
                crate::status::warn("tree", "Passive tree data", e.to_string(), "The tree viewer and the Build tab's passive lists need it; it is tried again when the viewer is opened.");
                self.tree.failed.insert(key, e);
            }
        }
        // The Build tab shows the tree's lists, so it follows.
        self.refresh_build_view();
    }

    pub(super) fn tree_open(&mut self) {
        // A failed download is tried again each time the viewer is opened.
        self.tree.failed.clear();
        self.tree.art.retain(|_, s| !matches!(s, ArtState::Failed));
        self.tree.shown = None;
        self.want_tree();
        self.refresh_tree();
        self.ui.set_tree_visible(true);
    }

    pub(super) fn tree_close(&mut self) {
        self.ui.set_tree_visible(false);
    }

    pub(super) fn tree_spec(&mut self, spec: usize) {
        let i = self.active as usize;
        self.builds.spec[i] = Some(spec);
        if self.builds.compare[i] == Some(spec) {
            self.builds.compare[i] = None;
        }
        self.builds.revision += 1;
        // The gear list shows the jewels of the stage on screen.
        self.refresh_build_view();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &str, name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(dir).join(name)).unwrap()
    }

    #[test]
    fn lays_out_a_build_on_its_tree() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let mut build = sextant_core::build::parse_pob_xml(&fixture("builds", "pob_poe1.xml")).unwrap();
        // Take passives that are certainly in the trimmed tree.
        let ids: Vec<String> = tree.nodes().iter().filter(|n| !n.name.is_empty() && !n.is_ascendancy()).take(6).map(|n| n.id.to_string()).collect();
        build.trees[0].nodes = ids.clone();
        let v = tree_view(&build, 0, &tree, "3.30.0");
        assert!(!v.nodes.is_empty() && !v.edges.is_empty());
        assert_eq!(v.nodes.iter().filter(|n| n.taken).count(), ids.len());
        assert!(v.focus.is_some());
        assert!(v.points.contains("tree 3.30.0"));
        assert!(v.note.is_empty());
        assert!(v.edges.iter().all(|(p, _)| p.len() >= 2));
        assert!(v.bounds[2] > v.bounds[0] && v.bounds[3] > v.bounds[1]);
    }

    #[test]
    fn says_when_passives_are_missing_from_the_tree() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let mut build = sextant_core::build::parse_pob_xml(&fixture("builds", "pob_poe1.xml")).unwrap();
        build.trees[0].nodes = vec!["999999991".into(), "999999992".into()];
        let v = tree_view(&build, 0, &tree, "3_30");
        assert!(v.note.starts_with("2 of this build's passives"));
        assert!(v.note.contains("3.30"));
    }

    #[test]
    fn attribute_and_weapon_set_choices_reach_the_drawing() {
        let tree = PassiveTree::from_json(Game::Poe2, &fixture("tree", "poe2_pob_0_5_trimmed.json")).unwrap();
        let any: Vec<u32> = tree.nodes().iter().filter(|n| n.stats.iter().any(|s| s.contains("any Attribute"))).map(|n| n.id).take(2).collect();
        assert_eq!(any.len(), 2, "the fixture has attribute passives");
        let xml = format!(
            r#"<PathOfBuilding2><Build level="40" className="Warrior" ascendClassName="Titan"/><Tree activeSpec="1"><Spec title="T" treeVersion="0_5" nodes="{},{}"><WeaponSet2 nodes="{}"/><Overrides><AttributeOverride strNodes="{}" dexNodes="" intNodes="{}"/></Overrides></Spec></Tree></PathOfBuilding2>"#,
            any[0], any[1], any[1], any[0], any[1]
        );
        let build = sextant_core::build::parse_pob_xml(&xml).unwrap();
        assert_eq!(build.trees[0].attributes.len(), 2);
        assert_eq!(build.trees[0].weapon_sets, vec![(any[1], 2)]);
        let v = tree_view(&build, 0, &tree, "0_5");
        let taken: Vec<&TreeNodeView> = v.nodes.iter().filter(|n| n.taken && n.tint != 0).collect();
        assert_eq!(taken.len(), 2);
        let s = taken.iter().find(|n| n.tint == 1).unwrap();
        assert_eq!(s.name, "Strength");
        assert_eq!(s.stats, vec!["+5 to Strength".to_owned()]);
        let i = taken.iter().find(|n| n.tint == 3).unwrap();
        assert_eq!(i.stats, vec!["+5 to Intelligence".to_owned()]);
        assert_eq!(i.tag, "Weapon set 2 only");
    }

    #[test]
    fn weapon_set_passives_are_counted_once_and_named() {
        let tree = PassiveTree::from_json(Game::Poe2, &fixture("tree", "poe2_1.0.0_trimmed.json")).unwrap();
        let xml = r#"<PathOfBuilding2><Build level="10" className="Warrior" ascendClassName="Titan"/><Tree activeSpec="1"><Spec title="T" treeVersion="1_0" nodes="33556,55473,43164,5710,53443,59767,20645,38323,6015"><WeaponSet1 nodes="53443,59767,20645"/><WeaponSet2 nodes="38323,6015"/></Spec></Tree></PathOfBuilding2>"#;
        let build = sextant_core::build::parse_pob_xml(xml).unwrap();
        let v = tree_view(&build, 0, &tree, "1_0");
        assert!(v.points.starts_with("7 points · weapon set 1: 3 · weapon set 2: 2 · "), "{}", v.points);
        let next = next_passives(&build, 0, None, &tree).unwrap();
        let row = |id: u32| next.rows.iter().find(|r| r.id == id).unwrap().detail.clone();
        assert!(row(59767).ends_with("weapon set 1") && row(6015).ends_with("weapon set 2") && !row(5710).contains("weapon set"), "{} / {} / {}", row(59767), row(6015), row(5710));
        // Enough levels for seven points cover all nine passives.
        let done = (1..=10).find(|l| points_at(Game::Poe2, *l, None) == 7).unwrap();
        assert!(next_passives(&build, 0, Some(done), &tree).unwrap().rows.is_empty());
        assert!(!next_passives(&build, 0, Some(done - 1), &tree).unwrap().rows.is_empty());
    }

    #[test]
    fn mastery_choices_reach_the_drawing() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let (node, effect) = tree.nodes().iter().find_map(|n| n.mastery_effects.first().map(|e| (n.id, e.clone()))).expect("the fixture has a mastery");
        let xml = format!(
            r#"<PathOfBuilding><Build level="90" className="Marauder" ascendClassName="Juggernaut"/><Tree activeSpec="1"><Spec title="T" treeVersion="3_30" nodes="{node}" masteryEffects="{{{node},{}}}"/></Tree></PathOfBuilding>"#,
            effect.effect
        );
        let build = sextant_core::build::parse_pob_xml(&xml).unwrap();
        assert_eq!(build.trees[0].mastery_effects, vec![(node, effect.effect)]);
        let v = tree_view(&build, 0, &tree, "3.30.0");
        let m = v.nodes.iter().find(|n| n.taken && n.kind == NodeKind::Mastery).unwrap();
        assert_eq!(m.stats, effect.stats);
        assert_eq!(m.tag, "The effect this build chose");
    }

    #[test]
    fn stage_prefers_the_choice_then_the_authors() {
        let mut build = sextant_core::build::parse_pob_xml(&fixture("builds", "pob_poe1.xml")).unwrap();
        let one = build.trees[0].clone();
        build.trees = vec![one.clone(), one.clone(), one];
        for (i, t) in build.trees.iter_mut().enumerate() {
            t.active = i == 1;
        }
        assert_eq!(stage(&build, None), 1);
        assert_eq!(stage(&build, Some(2)), 2);
        assert_eq!(stage(&build, Some(7)), 1);
    }

    fn pob(name: &str) -> Build {
        sextant_core::build::parse_pob_xml(&fixture("builds", name)).unwrap()
    }

    fn clusters_tree() -> PassiveTree {
        PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.13.0_clusters_trimmed.json")).unwrap()
    }

    #[test]
    fn cluster_jewels_are_listed_and_drawn_on_real_builds() {
        let tree = clusters_tree();
        for name in ["pob_real_cospri_coc_clusters_3_13.xml", "pob_real_perforate_berserker_clusters_3_13.xml", "pob_real_toxic_rain_clusters_3_13.xml"] {
            let build = pob(name);
            let spec = stage(&build, None);
            let layout = TreeLayout::new(&tree, &build.allocation_in(spec, &tree));
            assert!(!layout.clusters.is_empty(), "{name} sockets cluster jewels");
            let v = tree_view(&build, spec, &tree, "3_13");
            let list = v.lists.iter().find(|l| l.title == "Cluster jewels").unwrap_or_else(|| panic!("{name}: no cluster list"));
            assert_eq!(list.rows.len(), layout.clusters.len(), "{name}");
            for (row, c) in list.rows.iter().zip(&layout.clusters) {
                assert_eq!(row.id, c.socket);
                // A cluster that could not be built says why, in the list and beside the tree.
                match &c.problem {
                    Some(p) => {
                        assert!(row.detail.contains(p.as_str()), "{name}: {}", row.detail);
                        assert!(v.notes.iter().any(|n| n.contains(p.as_str())), "{name}: {:?}", v.notes);
                    }
                    None => {
                        for n in &c.notables {
                            assert!(row.detail.contains(n.as_str()), "{name}: {} lacks {n}", row.detail);
                        }
                        // Its passives are in the drawing, marked as the jewel's.
                        let drawn = v.nodes.iter().filter(|n| c.nodes.contains(&n.id)).count();
                        assert_eq!(drawn, c.nodes.len(), "{name}: {}", c.jewel);
                        let made: Vec<u32> = layout.nodes.iter().filter(|n| n.generated && c.nodes.contains(&n.id)).map(|n| n.id).collect();
                        assert!(v.nodes.iter().filter(|n| made.contains(&n.id)).all(|n| n.tag.contains("Added by")), "{name}");
                    }
                }
            }
            // Every list row that can be clicked points at a passive of the drawing.
            for l in &v.lists {
                for r in l.rows.iter().filter(|r| r.pos.is_some() && r.id != 0) {
                    assert!(v.nodes.iter().any(|n| n.id == r.id), "{name}: {} row {} is not drawn", l.title, r.name);
                }
            }
            // Unknown passives are counted and named, never dropped.
            assert_eq!(v.lists.iter().find(|l| l.title == "Not in this tree").map(|l| l.rows.len()).unwrap_or(0), layout.unknown_ids.len(), "{name}");
        }
    }

    #[test]
    fn a_timeless_jewel_is_said_to_be_shown_on_its_socket_only() {
        let tree = clusters_tree();
        let mut build = pob("pob_real_dual_saviour_3_13.xml");
        let spec = stage(&build, None);
        let timeless: Vec<String> = build.trees[spec].jewels.iter().filter(|(_, j)| j.base.contains("Timeless Jewel")).map(|(_, j)| j.name.clone()).collect();
        if timeless.is_empty() {
            // Socket one, so the note is exercised whatever the fixture holds.
            let socket = tree.jewel_slots().first().copied().expect("the tree has jewel sockets");
            let jewel = sextant_core::build::BuildItem { name: "Lethal Pride".into(), base: "Timeless Jewel".into(), ..Default::default() };
            build.trees[spec].jewels.push((socket, jewel));
        }
        let v = tree_view(&build, spec, &tree, "3_13");
        let note = v.notes.iter().find(|n| n.contains("timeless jewel")).unwrap_or_else(|| panic!("{:?}", v.notes));
        assert!(note.contains("shown on its socket only"), "{note}");
        assert!(note.contains("not drawn"), "{note}");
    }

    #[test]
    fn stages_are_compared() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let mut build = pob("pob_poe1.xml");
        let ids: Vec<String> = tree.nodes().iter().filter(|n| !n.name.is_empty() && !n.is_ascendancy() && n.class_starts.is_empty() && n.kind != TreeKind::Mastery).take(8).map(|n| n.id.to_string()).collect();
        let mut early = build.trees[0].clone();
        early.title = "Level 1-30".into();
        early.level_range = Some((1, 30));
        early.nodes = ids[..5].to_vec();
        let mut late = build.trees[0].clone();
        late.title = "Maps".into();
        late.level_range = Some((31, 100));
        late.nodes = ids[2..].to_vec();
        build.trees = vec![early, late];
        let v = tree_view_with(&build, &TreeShown { spec: 1, compare: Some(0), ..Default::default() }, &tree, "3_30");
        assert_eq!(v.compare, Some(0));
        let changes = &v.lists[0];
        assert_eq!(changes.title, "Changes");
        assert!(changes.note.contains("Level 1-30"), "{}", changes.note);
        let plus = changes.rows.iter().filter(|r| r.name.starts_with("+ ")).count();
        let minus = changes.rows.iter().filter(|r| r.name.starts_with("− ")).count();
        assert_eq!((plus, minus), (3, 2));
        assert_eq!(v.nodes.iter().filter(|n| n.diff == 1).count(), 3);
        // What was dropped is not taken any more, and still marked in the drawing.
        assert_eq!(v.nodes.iter().filter(|n| n.diff == -1 && !n.taken).count(), 2);
        // Comparing a stage with itself, or with one that does not exist, compares nothing.
        for same in [Some(1), Some(9), None] {
            let v = tree_view_with(&build, &TreeShown { spec: 1, compare: same, ..Default::default() }, &tree, "3_30");
            assert_eq!(v.compare, None);
            assert!(v.nodes.iter().all(|n| n.diff == 0));
            assert!(v.lists.iter().all(|l| l.title != "Changes"));
        }
        // Each stage says how big it is and which levels it is for.
        assert_eq!(v.spec_details.len(), 2);
        assert!(v.spec_details[0].contains("levels 1–30"), "{:?}", v.spec_details);
        assert!(v.spec_details[1].contains("from level 31"), "{:?}", v.spec_details);
        assert_eq!(previous_stage(&build, 1), Some(0));
        assert_eq!(previous_stage(&build, 0), None);
    }

    #[test]
    fn stages_on_other_versions_of_the_tree_say_so() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let mut build = pob("pob_poe1.xml");
        let mut now = build.trees[0].clone();
        now.version = "3_30_ruthless".into();
        let mut before = now.clone();
        before.version = "3_25".into();
        build.trees = vec![before, now];
        let v = tree_view_with(&build, &TreeShown { spec: 1, compare: Some(0), ..Default::default() }, &tree, "3_30");
        assert!(v.lists[0].note.contains("different versions of the tree (3.25 and 3.30 Ruthless)"), "{}", v.lists[0].note);
        assert!(v.notes.iter().any(|n| n.contains("Ruthless tree") && n.contains("normal tree 3.30")), "{:?}", v.notes);
        // Points are counted on the tree of the stage; another version's is not at hand.
        assert!(v.spec_details[0].contains("passives with the ascendancy"), "{:?}", v.spec_details);
        assert!(v.spec_details[1].contains("point") && !v.spec_details[1].contains("with the ascendancy"), "{:?}", v.spec_details);
        let same = tree_view_with(&build, &TreeShown { spec: 0, ..Default::default() }, &tree, "3_25");
        assert!(!same.notes.iter().any(|n| n.contains("Ruthless")), "{:?}", same.notes);
    }

    #[test]
    fn next_passives_start_where_the_character_stands() {
        let tree = clusters_tree();
        let build = pob("pob_real_occultist_vortex_3_13.xml");
        let spec = stage(&build, None);
        let alloc = build.allocation_in(spec, &tree);
        let steps = tree.levelling_order(None, &alloc);
        assert!(!steps.is_empty());
        let whole = next_passives(&build, spec, None, &tree).unwrap();
        assert_eq!(whole.title, "Next passives");
        assert_eq!(whole.rows.len(), steps.len());
        assert!(whole.note.contains("level is not known"), "{}", whole.note);
        assert!(whole.note.contains("Path of Building saves no order"), "{}", whole.note);
        // A level-20 character has spent its points on the first steps of the route.
        let paid = steps.iter().filter(|s| !s.refund && !s.ascendancy && !s.free).count();
        let budget = (points_at(Game::Poe1, 20, build.extras.bandit.as_deref()) as usize).min(paid);
        let at20 = next_passives(&build, spec, Some(20), &tree).unwrap();
        assert!(at20.rows.len() < whole.rows.len());
        assert!(at20.rows.len() >= steps.len() - budget - steps.iter().filter(|s| s.free).count(), "{} rows", at20.rows.len());
        assert!(at20.note.contains("level 20"), "{}", at20.note);
        // What is left is the tail of the same route, in the same order.
        let tail: Vec<u32> = whole.rows.iter().map(|r| r.id).collect();
        let ids: Vec<u32> = at20.rows.iter().filter(|r| r.tone == Tone::Neutral).map(|r| r.id).collect();
        let mut from = 0;
        for id in &ids {
            let at = tail[from..].iter().position(|t| t == id).unwrap_or_else(|| panic!("{id} is out of order"));
            from += at + 1;
        }
        // The viewer carries the list, first.
        let v = tree_view_with(&build, &TreeShown { spec, level: Some(20), ..Default::default() }, &tree, "3_13");
        assert_eq!(v.lists[0].title, "Next passives");
        assert_eq!(v.lists[0].rows.len(), at20.rows.len());
    }

    #[test]
    fn a_build_file_lists_its_passives_in_its_own_order() {
        let tree = PassiveTree::from_json(Game::Poe2, &fixture("tree", "poe2_pob_0_5_titan_trimmed.json")).unwrap();
        let build = sextant_core::build::parse_build_file(&fixture("builds", "titan_warrior.build")).unwrap();
        let all = next_passives(&build, 0, None, &tree).expect("the file lists passives");
        let later = next_passives(&build, 0, Some(30), &tree);
        let left = later.as_ref().map(|l| l.rows.len()).unwrap_or(0);
        assert!(left < all.rows.len(), "{left} of {}", all.rows.len());
        if let Some(l) = &later {
            assert!(l.note.contains("level 30"), "{}", l.note);
        }
        // The stage of a build file is what it holds when the stage begins.
        let v = tree_view(&build, 0, &tree, "0_5");
        assert!(!v.nodes.is_empty());
        assert!(v.poe2);
    }

    #[test]
    fn passives_point_at_their_icons_only_when_asked() {
        let tree = PassiveTree::from_json(Game::Poe1, &fixture("tree", "poe1_3.30.0_trimmed.json")).unwrap();
        let mut build = pob("pob_poe1.xml");
        build.trees[0].nodes = tree.nodes().iter().filter(|n| !n.name.is_empty() && !n.is_ascendancy()).take(6).map(|n| n.id.to_string()).collect();
        let plain = tree_view(&build, 0, &tree, "3.30.0");
        assert!(plain.sheets.is_empty() && plain.nodes.iter().all(|n| n.art.is_none()));
        let v = tree_view_with(&build, &TreeShown { art: true, ..Default::default() }, &tree, "3.30.0");
        if tree.sprite_sheets().is_empty() {
            assert!(v.sheets.is_empty());
            return;
        }
        assert!(!v.sheets.is_empty(), "the tree names sprite sheets");
        assert!(v.sheets.iter().all(|s| s.starts_with("https://")), "{:?}", v.sheets);
        let with_art: Vec<&TreeNodeView> = v.nodes.iter().filter(|n| n.art.is_some()).collect();
        assert!(!with_art.is_empty());
        for n in with_art {
            let (sheet, rect) = n.art.unwrap();
            assert!((sheet as usize) < v.sheets.len());
            assert!(rect[2] > 0 && rect[3] > 0);
        }
    }

    #[test]
    fn poe2_icons_point_into_the_unpacked_atlas() {
        let tree = PassiveTree::from_json(Game::Poe2, &fixture("tree", "poe2_pob_0_5_trimmed.json")).unwrap();
        let ids: Vec<String> = tree.nodes().iter().filter(|n| n.icon.is_some() && !n.is_ascendancy()).take(5).map(|n| n.id.to_string()).collect();
        let xml = format!(r#"<PathOfBuilding2><Build level="40" className="Warrior" ascendClassName="Titan"/><Tree activeSpec="1"><Spec title="T" treeVersion="0_5" nodes="{}"/></Tree></PathOfBuilding2>"#, ids.join(","));
        let build = sextant_core::build::parse_pob_xml(&xml).unwrap();
        let v = tree_view_with(&build, &TreeShown { art: true, ..Default::default() }, &tree, "0_5");
        if tree.texture_arrays().is_empty() {
            assert!(v.sheets.is_empty());
            return;
        }
        for n in v.nodes.iter().filter(|n| n.art.is_some()) {
            let (sheet, rect) = n.art.unwrap();
            assert!(v.sheets[sheet as usize].starts_with("poe2|0_5|"), "{:?}", v.sheets);
            assert_eq!((rect[0] % ATLAS_CELL, rect[1] % ATLAS_CELL, rect[2], rect[3]), (0, 0, ATLAS_CELL, ATLAS_CELL));
            assert!(rect[0] < ATLAS_COLS * ATLAS_CELL);
        }
    }

    #[test]
    fn poe2_icons_of_the_official_tree_come_from_its_sheets() {
        let mut tree = PassiveTree::from_json(Game::Poe2, &fixture("tree", "poe2_1.0.0_trimmed.json")).unwrap();
        tree.add_sprite_atlas(&fixture("tree", "poe2_1.0.0_skills_trimmed.json"), "https://example.invalid/skills.webp").unwrap();
        let mut build = sextant_core::build::parse_build_file(&fixture("builds", "titan_warrior.build")).unwrap();
        build.trees[0].version = "1.0.0".into();
        let v = tree_view_with(&build, &TreeShown { art: true, ..Default::default() }, &tree, "1.0.0");
        assert!(v.note.is_empty() && v.points.contains("Titan") && v.points.ends_with("tree 1.0.0"), "{} {}", v.note, v.points);
        assert_eq!(v.sheets, ["https://example.invalid/skills.webp"]);
        assert!(v.nodes.iter().any(|n| n.taken && n.art.is_some_and(|(_, r)| r[2] > 0)));
    }

    #[test]
    fn webp_sheets_are_decoded() {
        let mut file = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut file).encode(&[9, 8, 7, 255, 1, 2, 3, 0], 2, 1, image::ExtendedColorType::Rgba8).unwrap();
        assert_eq!(decode_sheet(&file).unwrap(), (2, 1, vec![9, 8, 7, 255, 1, 2, 3, 0]));
    }

    /// A DX10 DDS array of `layers` BC1 images, `side` pixels square, with a full mip chain,
    /// each layer one flat colour.
    fn dds_array(side: u32, colours: &[u16]) -> Vec<u8> {
        let mips = 32 - side.leading_zeros();
        let mut out = Vec::new();
        out.extend_from_slice(b"DDS ");
        let mut header = [0u32; 31];
        header[0] = 124;
        header[2] = side;
        header[3] = side;
        header[6] = mips;
        header[20] = u32::from_le_bytes(*b"DX10");
        for w in header {
            out.extend_from_slice(&w.to_le_bytes());
        }
        // DXGI_FORMAT_BC1_UNORM, 2D, no flags, array size, no alpha flags.
        for w in [71u32, 3, 0, colours.len() as u32, 0] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        for c in colours {
            for level in 0..mips {
                let blocks = ((side >> level).max(1).div_ceil(4)).pow(2);
                for _ in 0..blocks {
                    // Both endpoints the same colour; every pixel takes the first.
                    out.extend_from_slice(&c.to_le_bytes());
                    out.extend_from_slice(&c.to_le_bytes());
                    out.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        out
    }

    #[test]
    fn a_texture_array_unpacks_into_an_atlas() {
        // Pure red, green, blue in RGB565; 128-pixel layers shrink to the 64-pixel cell.
        let colours: Vec<u16> = (0..(ATLAS_COLS as usize + 2)).map(|i| [0xF800u16, 0x07E0, 0x001F][i % 3]).collect();
        let (w, h, rgba) = decode_dds_array(&dds_array(128, &colours)).unwrap();
        assert_eq!((w, h), (ATLAS_COLS * ATLAS_CELL, 2 * ATLAS_CELL));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        let pixel = |layer: u32| {
            let (x, y) = ((layer % ATLAS_COLS) * ATLAS_CELL + 31, (layer / ATLAS_COLS) * ATLAS_CELL + 17);
            let at = ((y * w + x) * 4) as usize;
            [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
        };
        assert_eq!(pixel(0), [255, 0, 0, 255]);
        assert_eq!(pixel(1), [0, 255, 0, 255]);
        assert_eq!(pixel(2), [0, 0, 255, 255]);
        // The second row of the atlas holds the layers past the first row.
        assert_eq!(pixel(ATLAS_COLS), [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]][ATLAS_COLS as usize % 3]);
        // Cells no layer fills stay clear.
        assert_eq!(pixel(ATLAS_COLS + 5), [0, 0, 0, 0]);
        // Small layers are stretched to the cell.
        let (w, h, small) = decode_dds_array(&dds_array(32, &[0x07E0])).unwrap();
        assert_eq!((w, h), (ATLAS_COLS * ATLAS_CELL, ATLAS_CELL));
        assert_eq!(&small[..4], &[0, 255, 0, 255]);
        let last = ((63 * w + 63) * 4) as usize;
        assert_eq!(&small[last..last + 4], &[0, 255, 0, 255]);
    }

    #[test]
    fn broken_textures_are_refused_with_a_reason() {
        assert!(decode_dds_array(b"not a texture").unwrap_err().contains("not a DDS file"));
        let mut cut = dds_array(64, &[0xF800, 0x07E0]);
        cut.truncate(cut.len() - 9);
        assert!(decode_dds_array(&cut).unwrap_err().contains("shorter than its header"));
        let mut other = dds_array(64, &[0xF800]);
        other[128..132].copy_from_slice(&98u32.to_le_bytes());
        assert!(decode_dds_array(&other).unwrap_err().contains("only BC1"));
        // A mip count past a one-pixel image, up to one that would take hours to add up.
        for mips in [8u32, u32::MAX] {
            let mut many = dds_array(64, &[0xF800]);
            many[28..32].copy_from_slice(&mips.to_le_bytes());
            assert!(decode_dds_array(&many).unwrap_err().contains("sizes of a 64-pixel image"), "{mips}");
        }
        assert!(decode_texture_array(b"plainly not zstd").is_err());
        assert!(decode_sheet(b"plainly not an image").unwrap_err().contains("not an image"));
    }

    #[test]
    fn a_sprite_sheet_decodes_to_rgba() {
        let mut png = Vec::new();
        let pixels: Vec<u8> = (0..6u8).flat_map(|i| [i * 40, 255 - i * 40, 7, 255]).collect();
        image::ImageEncoder::write_image(image::codecs::png::PngEncoder::new(&mut png), &pixels, 3, 2, image::ExtendedColorType::Rgba8).unwrap();
        let (w, h, rgba) = decode_sheet(&png).unwrap();
        assert_eq!((w, h), (3, 2));
        assert_eq!(rgba, pixels);
    }

    #[test]
    fn bc1_blocks_with_transparency_decode() {
        // c0 <= c1 selects the three-colour mode, whose fourth entry is clear.
        let mut block = Vec::new();
        block.extend_from_slice(&0x001Fu16.to_le_bytes());
        block.extend_from_slice(&0xF800u16.to_le_bytes());
        // Pixel 0 → colour 0, pixel 1 → colour 1, pixel 2 → the mix, pixel 3 → clear.
        block.extend_from_slice(&[0b1110_0100, 0, 0, 0]);
        let mut out = vec![9u8; 4 * 4 * 4];
        decode_bc1(&block, 4, 4, &mut out);
        assert_eq!(&out[0..4], &[0, 0, 255, 255]);
        assert_eq!(&out[4..8], &[255, 0, 0, 255]);
        assert_eq!(&out[8..12], &[127, 0, 127, 255]);
        assert_eq!(&out[12..16], &[0, 0, 0, 0]);
    }

    /// Downloads the newest tree of each game and one icon sheet of each, as the viewer does.
    /// Needs the network, so it only runs when asked: `cargo test -p sextant live_tree_art -- --ignored`.
    #[test]
    #[ignore]
    fn live_tree_art_downloads_and_decodes() {
        let cfg = sextant_net::trade::ClientConfig::default();
        let dir = std::env::temp_dir().join(format!("sextant-art-test-{}", std::process::id()));
        let cache = sextant_net::DataCache::new(dir.clone());
        for game in [Game::Poe1, Game::Poe2] {
            let (tree, label) = TreeClient::new(&cfg).unwrap().fetch(game, None, &cache).unwrap();
            let ids: Vec<String> = tree.nodes().iter().filter(|n| n.icon.is_some() && !n.is_ascendancy() && !n.name.is_empty()).take(40).map(|n| n.id.to_string()).collect();
            let root = if game == Game::Poe1 { "PathOfBuilding" } else { "PathOfBuilding2" };
            let xml = format!(r#"<{root}><Build level="40" className="{}"/><Tree activeSpec="1"><Spec title="T" treeVersion="{label}" nodes="{}"/></Tree></{root}>"#, tree.classes()[0].name, ids.join(","));
            let build = sextant_core::build::parse_pob_xml(&xml).unwrap();
            let v = tree_view_with(&build, &TreeShown { art: true, ..Default::default() }, &tree, &label);
            assert!(!v.sheets.is_empty(), "{game:?}: no icon sheets");
            let with_art = v.nodes.iter().filter(|n| n.art.is_some()).count();
            assert!(with_art * 2 > v.nodes.len(), "{game:?}: only {with_art} of {} passives have art", v.nodes.len());
            for key in &v.sheets {
                let (w, h, rgba) = load_art_in(&cfg, &tree, &label, key, &dir).unwrap_or_else(|e| panic!("{game:?} {key}: {e}"));
                assert_eq!(rgba.len(), (w * h * 4) as usize);
                assert!(rgba.chunks(4).any(|p| p[3] > 0), "{game:?} {key}: the sheet is empty");
                // Every rectangle that points into this sheet lies inside it.
                let i = v.sheets.iter().position(|k| k == key).unwrap() as u16;
                for n in v.nodes.iter().filter(|n| n.art.is_some_and(|(s, _)| s == i)) {
                    let r = n.art.unwrap().1;
                    assert!(r[0] + r[2] <= w && r[1] + r[3] <= h, "{game:?} {key}: {r:?} outside {w}×{h}");
                }
                println!("{game:?} {key}: {w}×{h}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
