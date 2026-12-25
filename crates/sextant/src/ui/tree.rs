//! The passive tree viewer: a full-screen overlay that draws a build's tree natively. Drag to
//! pan, scroll to zoom, hover a passive to read it. Beside the drawing are the build's
//! keystones, notables, jewels, cluster jewels, what changed between two stages and what to take
//! next; a click on a row centres the tree on that passive.
//!
//! Passives are drawn as plain shapes, and with the game's own icons on top once the icon
//! sheets have been downloaded (see `engine::tree`); the shapes stay as the fallback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use rune::{Color, Cx, El, Key, KeyEvent, LineCap, Phase, Pixels, PixelsWrap, ScrollSpec, Shape, TextEdit, Tx, canvas_with, col, el, memo, row, spacer, text, text_input};

use super::model::{NodeKind, TreeList, TreeListRow, TreeNodeView, TreeView};
use super::theme::{self, Btn, pal};
use crate::bus::{BuildCmd, Bus, Cmd};

const HEADER: f32 = 52.0;
const MARGIN: f32 = 28.0;
const SIDE: f32 = 300.0;
const MIN_ZOOM: f32 = 0.01;
const MAX_ZOOM: f32 = 1.6;
/// Names are drawn beside notables and keystones once they are this far apart on screen.
const LABEL_ZOOM: f32 = 0.16;
const MAX_LABELS: usize = 70;
/// Icons are drawn once a passive is at least this many points across, and never more than
/// this many at a time (each is one element; below that the shapes are enough).
const ART_MIN_DIAMETER: f32 = 15.0;
const MAX_ART: usize = 320;
/// How close a list or search jump zooms in.
const JUMP_ZOOM: f32 = 0.3;
/// How far the ring round a found or hovered passive reaches past it.
const RING: f32 = 5.0;
const TOOLTIP_LINES: usize = 40;
const SEARCH_ROWS: usize = 200;

// ------------------------------------------------------------------ icon sheets

static ART: OnceLock<RwLock<HashMap<String, Pixels>>> = OnceLock::new();

fn art_registry() -> &'static RwLock<HashMap<String, Pixels>> {
    ART.get_or_init(Default::default)
}

/// Whether the icon sheet `key` has been decoded and registered.
pub fn has_art(key: &str) -> bool {
    art_registry().read().map(|m| m.contains_key(key)).unwrap_or(false)
}

/// Registers a decoded icon sheet (RGBA) under `key`.
pub fn put_art(key: &str, w: u32, h: u32, rgba: Vec<u8>) {
    if w == 0 || h == 0 || rgba.len() != w as usize * h as usize * 4 {
        return;
    }
    if let Ok(mut m) = art_registry().write() {
        m.insert(key.to_owned(), Pixels::from_rgba(w, h, rgba));
    }
}

fn art(key: &str) -> Option<Pixels> {
    art_registry().read().ok()?.get(key).cloned()
}

// ------------------------------------------------------------------ state

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Menu {
    #[default]
    None,
    /// Every stage of the build, to show one.
    Specs,
    /// Every stage of the build, to compare with one.
    Compare,
}

pub struct TreeState {
    pub bus: Bus,
    pub view: Arc<TreeView>,
    /// Counts the trees shown. It stands for `view` in what the drawing is remembered by: an
    /// address would not do, since a new tree can be given the one an old tree just left.
    rev: u64,
    /// The tree point at the centre of the canvas.
    pub cam: [f32; 2],
    /// Screen points per tree unit. Zero means "fit the build", resolved when drawn.
    pub zoom: f32,
    grab: [f32; 2],
    pub hover: Option<usize>,
    pointer: [f32; 2],
    pub find: TextEdit,
    /// The lists beside the drawing are open, and which one is shown.
    pub side: bool,
    pub list: usize,
    /// The passive a list row or a search step centred on.
    pub selected: Option<u32>,
    pub menu: Menu,
    /// Which search match Enter last jumped to.
    pub hit: usize,
    /// The canvas size last drawn, for the keyboard (which has no layout to ask).
    size: [AtomicU32; 2],
    /// Bumped when an icon sheet arrives, so the view is built again.
    art_seen: u32,
    /// A passive to centre on once the tree that has it is shown (it was still loading).
    pending: Option<u32>,
    searched: RefCell<Searched>,
}

/// The last search and what it found, kept so that a commit which changes neither the tree nor
/// the needle (every move of the pointer) does not read all the passives again.
#[derive(Clone, Default)]
struct Searched {
    rev: u64,
    needle: String,
    hits: Rc<[usize]>,
    /// Per node, whether it is among the hits; empty when there are none.
    mask: Rc<[bool]>,
}

impl TreeState {
    pub fn new(bus: Bus) -> TreeState {
        TreeState {
            bus,
            view: Arc::default(),
            rev: 0,
            cam: [0.0; 2],
            zoom: 0.0,
            grab: [0.0; 2],
            hover: None,
            pointer: [0.0; 2],
            find: TextEdit::default(),
            side: true,
            list: 0,
            selected: None,
            menu: Menu::None,
            hit: 0,
            pending: None,
            size: [AtomicU32::new(0), AtomicU32::new(0)],
            art_seen: 0,
            searched: RefCell::default(),
        }
    }

    fn show(&mut self, view: TreeView) {
        self.view = Arc::new(view);
        self.rev += 1;
    }

    /// What the search finds in the tree shown.
    fn search(&self) -> Searched {
        let needle = self.find.text.trim().to_lowercase();
        let mut last = self.searched.borrow_mut();
        if last.rev != self.rev || last.needle != needle {
            let hits = found(&self.view, &needle);
            let mut mask = vec![false; if hits.is_empty() { 0 } else { self.view.nodes.len() }];
            for i in &hits {
                mask[*i] = true;
            }
            *last = Searched { rev: self.rev, needle, hits: hits.into(), mask: mask.into() };
        }
        last.clone()
    }

    fn keep_list(&mut self, before: Option<String>) {
        // The search's results stay open while there is a search: they are the list after the
        // build's (and `before` is `None` for them).
        if before.is_none() && !self.find.text.trim().is_empty() {
            self.list = self.view.lists.len();
            return;
        }
        // The same list stays open when another stage has it too.
        self.list = before.and_then(|t| self.view.lists.iter().position(|l| l.title == t)).unwrap_or(0);
    }

    /// Swaps the drawing but keeps the camera: another stage of the same tree.
    pub fn replace(&mut self, view: TreeView) {
        let before = self.view.lists.get(self.list).map(|l| l.title.clone());
        self.show(view);
        self.hover = None;
        self.menu = Menu::None;
        self.keep_list(before);
        self.apply_pending();
    }

    /// Shows another tree, framed on what the build takes.
    pub fn set(&mut self, view: TreeView) {
        let before = self.view.lists.get(self.list).map(|l| l.title.clone());
        self.show(view);
        self.zoom = 0.0;
        self.hover = None;
        self.selected = None;
        self.menu = Menu::None;
        self.hit = 0;
        self.keep_list(before);
        self.apply_pending();
    }

    fn apply_pending(&mut self) {
        if let Some(id) = self.pending.take() {
            self.focus_node(id);
        }
    }

    /// An icon sheet was registered: draw again.
    pub fn art_arrived(&mut self) {
        self.art_seen = self.art_seen.wrapping_add(1);
    }

    fn canvas(&self) -> [f32; 2] {
        let (w, h) = (f32::from_bits(self.size[0].load(Ordering::Relaxed)), f32::from_bits(self.size[1].load(Ordering::Relaxed)));
        if w > 1.0 && h > 1.0 { [w, h] } else { [920.0, 690.0] }
    }

    /// Centres the tree on a point, zooming in when the view is too far out to tell passives apart.
    pub fn centre_on(&mut self, pos: [f32; 2]) {
        let (_, zoom) = camera(self, self.canvas());
        self.cam = pos;
        self.zoom = zoom.max(JUMP_ZOOM);
        self.hover = None;
    }

    /// Centres the tree on the passive with this id. When it is not drawn (yet: the tree may
    /// still be loading), the next tree shown is centred on it instead.
    pub fn focus_node(&mut self, id: u32) {
        match self.view.nodes.iter().find(|n| n.id == id && id != 0).map(|n| n.pos) {
            Some(pos) => {
                self.centre_on(pos);
                self.selected = Some(id);
                self.pending = None;
            }
            None => self.pending = (id != 0).then_some(id),
        }
    }

    fn frame_on(&mut self, bounds: [f32; 4]) {
        let (cam, zoom) = frame(bounds, self.canvas());
        self.cam = cam;
        self.zoom = zoom;
    }

    /// Jumps to the next (`1`) or previous (`-1`) search match.
    pub fn step_match(&mut self, by: i32) {
        let found = self.search().hits;
        if found.is_empty() {
            return;
        }
        let n = found.len() as i32;
        // From the passive selected now, however it was selected (a list row, a click, another
        // stage re-sorting the matches); the first Enter goes to the first match, not past it.
        let at = self.selected.and_then(|id| found.iter().position(|i| self.view.nodes[*i].id == id));
        self.hit = match at {
            Some(at) => (at as i32 + by).rem_euclid(n) as usize,
            None if by < 0 => (n - 1) as usize,
            None => 0,
        };
        let node = &self.view.nodes[found[self.hit.min(found.len() - 1)]];
        let (pos, id) = (node.pos, node.id);
        self.centre_on(pos);
        self.selected = Some(id);
    }
}

/// Box around the given nodes as min x, min y, max x, max y.
fn extent<'a>(nodes: impl Iterator<Item = &'a TreeNodeView>) -> Option<[f32; 4]> {
    let mut out: Option<[f32; 4]> = None;
    for n in nodes {
        let b = out.get_or_insert([n.pos[0], n.pos[1], n.pos[0], n.pos[1]]);
        b[0] = b[0].min(n.pos[0]);
        b[1] = b[1].min(n.pos[1]);
        b[2] = b[2].max(n.pos[0]);
        b[3] = b[3].max(n.pos[1]);
    }
    out
}

/// The camera that frames `bounds` inside a canvas of `size`.
fn frame(bounds: [f32; 4], size: [f32; 2]) -> ([f32; 2], f32) {
    let (w, h) = ((bounds[2] - bounds[0]).max(1.0), (bounds[3] - bounds[1]).max(1.0));
    let zoom = ((size[0] - 80.0).max(40.0) / w).min((size[1] - 80.0).max(40.0) / h).clamp(MIN_ZOOM, 0.45);
    ([(bounds[0] + bounds[2]) / 2.0, (bounds[1] + bounds[3]) / 2.0], zoom)
}

/// The camera in effect: the stored one, or the build framed when none has been chosen yet.
fn camera(s: &TreeState, size: [f32; 2]) -> ([f32; 2], f32) {
    if s.zoom > 0.0 {
        return (s.cam, s.zoom);
    }
    let taken = s.view.focus.or_else(|| extent(s.view.nodes.iter().filter(|n| n.taken)));
    frame(taken.unwrap_or(s.view.bounds), size)
}

fn to_screen(p: [f32; 2], cam: [f32; 2], zoom: f32, size: [f32; 2]) -> [f32; 2] {
    [(p[0] - cam[0]) * zoom + size[0] / 2.0, (p[1] - cam[1]) * zoom + size[1] / 2.0]
}

fn to_tree(p: [f32; 2], cam: [f32; 2], zoom: f32, size: [f32; 2]) -> [f32; 2] {
    [(p[0] - size[0] / 2.0) / zoom + cam[0], (p[1] - size[1] / 2.0) / zoom + cam[1]]
}

/// Radius of a node in tree units.
fn radius(kind: NodeKind) -> f32 {
    match kind {
        NodeKind::Small => 26.0,
        NodeKind::Notable => 40.0,
        NodeKind::Keystone => 56.0,
        NodeKind::Mastery => 34.0,
        NodeKind::Socket => 40.0,
        NodeKind::Start => 60.0,
    }
}

/// The node under a screen point, if any. Small targets get a few points of slack.
fn hit(view: &TreeView, at: [f32; 2], cam: [f32; 2], zoom: f32, size: [f32; 2]) -> Option<usize> {
    let p = to_tree(at, cam, zoom, size);
    let mut best: Option<(usize, f32)> = None;
    for (i, n) in view.nodes.iter().enumerate() {
        if n.name.is_empty() {
            continue;
        }
        let reach = radius(n.kind) + 5.0 / zoom;
        let d = (n.pos[0] - p[0]).hypot(n.pos[1] - p[1]);
        if d <= reach && best.is_none_or(|(_, b)| d < b) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

fn matches(n: &TreeNodeView, needle: &str) -> bool {
    !needle.is_empty() && (n.name.to_lowercase().contains(needle) || n.stats.iter().any(|s| s.to_lowercase().contains(needle)))
}

/// Indexes of the passives a search finds: what the build takes first, then by name.
fn found(view: &TreeView, needle: &str) -> Vec<usize> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<usize> = view.nodes.iter().enumerate().filter(|(_, n)| !n.name.is_empty() && matches(n, needle)).map(|(i, _)| i).collect();
    out.sort_by(|a, b| {
        let (x, y) = (&view.nodes[*a], &view.nodes[*b]);
        (!x.taken, &x.name, x.id).cmp(&(!y.taken, &y.name, y.id))
    });
    out
}

#[derive(Clone, Copy, Hash)]
struct Paint {
    line: Color,
    taken: Color,
    idle: Color,
    idle_strong: Color,
    bg: Color,
    socket: Color,
    found: Color,
    hover: Color,
    /// Strength, dexterity, intelligence.
    attrs: [Color; 3],
    /// Taken only in this stage, taken only in the one compared with.
    added: Color,
    removed: Color,
}

fn disc(shape: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    shape.rounded_rect([c[0] - r, c[1] - r, r * 2.0, r * 2.0], r, color)
}

fn diamond(shape: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    shape.fill(vec![[c[0], c[1] - r], [c[0] + r, c[1]], [c[0], c[1] + r], [c[0] - r, c[1]]], color)
}

/// What marks a passive beyond being taken or not.
#[derive(Clone, Copy, Default)]
struct Marks<'a> {
    /// Per node, whether the search finds it (empty when nothing is searched).
    found: &'a [bool],
    hover: Option<usize>,
    selected: Option<u32>,
}

/// The connections and passives, all but the ring round the one under the pointer (see `ring`).
fn draw(view: &TreeView, cam: [f32; 2], zoom: f32, size: [f32; 2], marks: Marks<'_>, k: &Paint) -> Shape {
    #[cfg(test)]
    tests::count(|c| c.draws += 1);
    let on_screen = |p: [f32; 2]| p[0] > -200.0 && p[1] > -200.0 && p[0] < size[0] + 200.0 && p[1] < size[1] + 200.0;
    let (thin, thick) = ((4.0 * zoom).clamp(0.5, 1.2), (7.0 * zoom).clamp(1.0, 2.6));
    let mut shape = Shape::with_capacity(view.edges.len() + view.nodes.len() + 4);
    let mut taken = Vec::new();
    for (points, on) in &view.edges {
        let line: Vec<[f32; 2]> = points.iter().map(|p| to_screen(*p, cam, zoom, size)).collect();
        if !line.iter().any(|p| on_screen(*p)) {
            continue;
        }
        if *on {
            taken.push(line);
        } else {
            shape = shape.stroke_with(line, false, thin * 2.0, LineCap::Butt, k.line);
        }
    }
    for line in taken {
        shape = shape.stroke_with(line, false, thick * 2.0, LineCap::Butt, k.taken);
    }
    let shape = passives(shape, view, cam, zoom, size, marks, k);
    #[cfg(test)]
    let shape = tests::drawn(shape);
    shape
}

/// Radius of a passive on screen: never too small to see.
fn drawn_radius(n: &TreeNodeView, zoom: f32) -> f32 {
    (radius(n.kind) * zoom).max(if n.taken { 1.6 } else { 1.0 })
}

/// Paints the passives over `shape`. With `marks.hover`, only that one and whatever is painted
/// after it that its ring touches.
fn passives(mut shape: Shape, view: &TreeView, cam: [f32; 2], zoom: f32, size: [f32; 2], marks: Marks<'_>, k: &Paint) -> Shape {
    let on_screen = |p: [f32; 2], slack: f32| p[0] > -slack && p[1] > -slack && p[0] < size[0] + slack && p[1] < size[1] + slack;
    let ringed = marks.hover.and_then(|i| Some((i, view.nodes.get(i)?)));
    // Allocated passives are painted last so they sit on top of their neighbours.
    for pass in [false, true] {
        for (i, n) in view.nodes.iter().enumerate() {
            if n.taken != pass {
                continue;
            }
            // Painted before the ringed passive: the ring covers it.
            if ringed.is_some_and(|(j, m)| (n.taken, i) < (m.taken, j)) {
                continue;
            }
            let c = to_screen(n.pos, cam, zoom, size);
            let r = drawn_radius(n, zoom);
            if let Some((_, m)) = ringed {
                let o = to_screen(m.pos, cam, zoom, size);
                // As far as the ring can reach, and the furthest corner or mark of the other.
                if (o[0] - c[0]).hypot(o[1] - c[1]) > drawn_radius(m, zoom) + RING + r * 1.5 + 9.0 {
                    continue;
                }
            }
            if !on_screen(c, r + 12.0) {
                continue;
            }
            let ring = (r * 0.28).clamp(1.0, 4.0);
            let found = marks.found.get(i).copied().unwrap_or(false);
            let chosen = marks.selected == Some(n.id) && n.id != 0;
            // Against the stage compared with: a ring around what only one of the two takes.
            if n.diff != 0 {
                shape = disc(shape, c, r + 4.0, if n.diff > 0 { k.added } else { k.removed });
                shape = disc(shape, c, r + 1.5, k.bg);
            }
            if found || chosen || marks.hover == Some(i) {
                shape = disc(shape, c, r + if chosen { 8.0 } else { RING }, if marks.hover == Some(i) || chosen { k.hover } else { k.found });
                shape = disc(shape, c, r + 2.0, k.bg);
            }
            let color = if n.taken && n.tint != 0 { k.attrs[usize::from(n.tint - 1).min(2)] } else if n.taken { k.taken } else if n.diff < 0 { k.removed } else if found { k.found } else if n.kind == NodeKind::Small { k.idle } else { k.idle_strong };
            match n.kind {
                NodeKind::Keystone => {
                    shape = diamond(shape, c, r * 1.15, color);
                    if !n.taken {
                        shape = diamond(shape, c, r * 1.15 - ring * 1.4, k.bg);
                    }
                }
                NodeKind::Socket => {
                    let c2 = if n.taken { k.taken } else { k.socket };
                    shape = shape.rounded_rect([c[0] - r, c[1] - r, r * 2.0, r * 2.0], r * 0.3, c2);
                    shape = shape.rounded_rect([c[0] - r + ring, c[1] - r + ring, (r - ring) * 2.0, (r - ring) * 2.0], r * 0.2, k.bg);
                }
                NodeKind::Mastery => {
                    if n.taken {
                        shape = disc(shape, c, r, color);
                        shape = disc(shape, c, r * 0.45, k.bg);
                    } else if zoom > 0.08 {
                        shape = disc(shape, c, r * 0.5, k.idle.alpha(0.5));
                    }
                }
                NodeKind::Start => {
                    shape = disc(shape, c, r, color);
                    shape = disc(shape, c, r - ring, k.bg);
                    shape = disc(shape, c, r * 0.4, color);
                }
                NodeKind::Small | NodeKind::Notable => {
                    shape = disc(shape, c, r, color);
                    if !n.taken && r > 2.5 {
                        shape = disc(shape, c, r - ring, k.bg);
                    }
                }
            }
        }
    }
    shape
}

/// The ring round the passive under the pointer, laid over the finished drawing, so that moving
/// from one passive to the next redraws a few shapes and not the whole tree. It is cut to a circle:
/// inside it everything below is covered and painted again in the same order, so a neighbour that
/// was on top of the ring still is; outside it nothing (some of it see-through) is painted twice.
fn ring(s: &TreeState, i: usize, cam: [f32; 2], zoom: f32, size: [f32; 2], mask: Rc<[bool]>, k: Paint) -> Option<El> {
    let (view, selected) = (s.view.clone(), s.selected);
    let n = view.nodes.get(i)?;
    if selected == Some(n.id) && n.id != 0 {
        // The drawing has it already: a selected passive's ring is the same, and wider.
        return None;
    }
    // One point more than the ring, whose own soft edge must not be cut.
    let reach = drawn_radius(n, zoom) + RING + 1.0;
    let c = to_screen(n.pos, cam, zoom, size);
    let at = [c[0] - reach, c[1] - reach];
    let marks = move |shape| passives(shape, &view, cam, zoom, size, Marks { found: &mask, hover: Some(i), selected }, &k);
    Some(
        el().key("tree-ring").size(reach * 2.0, reach * 2.0).clip_rounded(reach).inert().pin(Some(at[0]), Some(at[1]), None, None)
            .child(canvas_with(move |_, _| marks(Shape::new())).size(size[0], size[1]).pin(Some(-at[0]), Some(-at[1]), None, None)),
    )
}

/// The icon elements to lay over the shapes: one per passive that is big enough on screen and
/// whose sheet has arrived. Each shows its rectangle of the shared sheet, clipped to a circle.
fn icons(view: &TreeView, cam: [f32; 2], zoom: f32, size: [f32; 2], k: &Paint) -> Vec<El> {
    #[cfg(test)]
    tests::icons_begin();
    if view.sheets.is_empty() {
        return Vec::new();
    }
    let sheets: Vec<Option<(Pixels, [f32; 2])>> = view
        .sheets
        .iter()
        .map(|key| {
            let p = art(key)?;
            let (w, h) = p.size();
            (w > 0 && h > 0).then_some((p, [w as f32, h as f32]))
        })
        .collect();
    if sheets.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut out = Vec::new();
    // What the build takes gets its icons first when there are more passives than the cap.
    for pass in [true, false] {
        for n in view.nodes.iter().filter(|n| n.taken == pass) {
            let Some((sheet, rect)) = n.art else { continue };
            let Some(Some((pixels, [sw, sh]))) = sheets.get(usize::from(sheet)) else { continue };
            let d = radius(n.kind) * zoom * 2.0 * if n.kind == NodeKind::Keystone { 1.1 } else { 1.0 };
            if d < ART_MIN_DIAMETER || rect[2] == 0 || rect[3] == 0 {
                continue;
            }
            let c = to_screen(n.pos, cam, zoom, size);
            if c[0] < -d || c[1] < -d || c[0] > size[0] + d || c[1] > size[1] + d {
                continue;
            }
            if out.len() >= MAX_ART {
                return out;
            }
            let (kx, ky) = (d / rect[2] as f32, d / rect[3] as f32);
            let ring = (d * 0.07).clamp(1.0, 3.0);
            let edge = if n.taken && n.tint != 0 { k.attrs[usize::from(n.tint - 1).min(2)] } else if n.taken { k.taken } else { k.idle_strong };
            #[cfg(test)]
            tests::icon(&view.sheets[usize::from(sheet)], rect);
            out.push(
                el().size(d, d)
                    .radius(d / 2.0)
                    .pixels_wrap(pixels, [-(rect[0] as f32) * kx, -(rect[1] as f32) * ky, sw * kx, sh * ky], PixelsWrap::Extend)
                    .border(ring, edge)
                    .inert()
                    .pin(Some(c[0] - d / 2.0), Some(c[1] - d / 2.0), None, None),
            );
        }
    }
    out
}

/// Names beside the bigger passives, once there is room for them.
fn names(view: &TreeView, cam: [f32; 2], zoom: f32, size: [f32; 2], k: &Paint) -> Vec<El> {
    let mut out = Vec::new();
    if zoom < LABEL_ZOOM {
        return out;
    }
    let mut shown = 0;
    for n in view.nodes.iter().filter(|n| matches!(n.kind, NodeKind::Notable | NodeKind::Keystone) && !n.name.is_empty()) {
        let c = to_screen(n.pos, cam, zoom, size);
        if c[0] < 0.0 || c[1] < 0.0 || c[0] > size[0] - 60.0 || c[1] > size[1] - 16.0 {
            continue;
        }
        if shown >= MAX_LABELS {
            break;
        }
        shown += 1;
        let r = radius(n.kind) * zoom;
        out.push(
            text(n.name.clone()).font(theme::SMALL_STRONG).color(if n.taken { k.taken } else { k.idle_strong }).inert()
                .pin(Some(c[0] + r + 5.0), Some(c[1] - 7.0), None, None),
        );
    }
    out
}

fn zoom_about(s: &mut TreeState, size: [f32; 2], at: [f32; 2], factor: f32) {
    let (cam, zoom) = camera(s, size);
    let next = (zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
    // The tree point under the pointer stays under it.
    let anchor = to_tree(at, cam, zoom, size);
    s.cam = [anchor[0] - (at[0] - size[0] / 2.0) / next, anchor[1] - (at[1] - size[1] / 2.0) / next];
    s.zoom = next;
}

fn pan(s: &mut TreeState, dx: f32, dy: f32) {
    let (cam, zoom) = camera(s, s.canvas());
    s.cam = [cam[0] + dx / zoom, cam[1] + dy / zoom];
    s.zoom = zoom;
}

fn step_spec(s: &mut TreeState, by: i32) {
    let n = s.view.specs.len() as i32;
    if n > 1 {
        s.bus.send(Cmd::TreeSpec((s.view.spec as i32 + by).rem_euclid(n) as usize));
    }
}

/// Keys while no text field has them: Escape closes, `/` searches, Enter steps through the
/// matches, arrows pan, plus and minus zoom, `b` `a` `w` frame the build, the ascendancy and
/// the whole tree, `[` and `]` change stage, `l` shows or hides the lists.
pub fn on_key(s: &mut TreeState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let size = s.canvas();
    let centre = [size[0] / 2.0, size[1] / 2.0];
    match &ev.key {
        Key::Escape => {
            if s.menu != Menu::None {
                s.menu = Menu::None;
            } else {
                s.bus.send(Cmd::TreeClose);
            }
            true
        }
        Key::Enter => {
            s.step_match(if ev.mods.shift { -1 } else { 1 });
            true
        }
        Key::Left => {
            pan(s, -140.0, 0.0);
            true
        }
        Key::Right => {
            pan(s, 140.0, 0.0);
            true
        }
        Key::Up => {
            pan(s, 0.0, -140.0);
            true
        }
        Key::Down => {
            pan(s, 0.0, 140.0);
            true
        }
        Key::Home => {
            s.zoom = 0.0;
            true
        }
        Key::Text(t) => match t.as_str() {
            "/" => {
                tx.focus("tree-find", true);
                true
            }
            "+" | "=" => {
                zoom_about(s, size, centre, 1.4);
                true
            }
            "-" | "_" => {
                zoom_about(s, size, centre, 1.0 / 1.4);
                true
            }
            "b" | "B" | "0" => {
                s.zoom = 0.0;
                true
            }
            "a" | "A" => {
                if let Some(b) = s.view.ascendancy {
                    s.frame_on(b);
                }
                true
            }
            "w" | "W" => {
                let b = s.view.bounds;
                s.frame_on(b);
                true
            }
            "l" | "L" => {
                s.side = !s.side;
                true
            }
            "[" => {
                step_spec(s, -1);
                true
            }
            "]" => {
                step_spec(s, 1);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

fn tooltip(n: &TreeNodeView, at: [f32; 2], size: [f32; 2]) -> El {
    let p = pal();
    let width = 320.0;
    let mut what = vec![n.kind.label().to_owned()];
    if n.ascendancy {
        what.push("ascendancy".into());
    }
    if n.taken {
        what.push("taken by this build".into());
    }
    match n.diff {
        1 => what.push("added in this stage".into()),
        -1 => what.push("dropped from this stage".into()),
        _ => {}
    }
    let mut card = col().w(width).padding(10.0).gap(3.0).radius(theme::R).fill(p.bg).border(1.0, p.border_strong).shadow(0.0, 18.0, p.shadow)
        .child(text(n.name.clone()).font(theme::BODY_STRONG).color(if n.taken { p.accent } else { p.text }).wrap())
        .child(text(what.join(" · ")).font(theme::CAPTION).color(p.faint).wrap());
    let mut lines = 3;
    if !n.tag.is_empty() {
        card = card.child(text(n.tag.clone()).font(theme::SMALL).color(p.accent).wrap());
        lines += 1 + n.tag.len() / 46;
    }
    // Every line the passive has; a very long jewel is cut with a count of what is left.
    for s in n.stats.iter().take(TOOLTIP_LINES) {
        card = card.child(text(s.clone()).font(theme::SMALL).color(p.text.alpha(0.88)).wrap());
        lines += 1 + s.len() / 46;
    }
    if n.stats.len() > TOOLTIP_LINES {
        let more = n.stats.len() - TOOLTIP_LINES;
        card = card.child(text(format!("… and {more} more line{}", if more == 1 { "" } else { "s" })).font(theme::SMALL).color(p.faint));
        lines += 1;
    }
    for r in &n.reminder {
        card = card.child(text(r.clone()).font(theme::SMALL).color(p.faint).wrap());
        lines += 1 + r.len() / 46;
    }
    if !n.flavour.is_empty() {
        card = card.child(text(n.flavour.clone()).font(theme::SMALL).color(p.warn.alpha(0.8)).wrap());
        lines += 1 + n.flavour.len() / 46;
    }
    // Keep the card inside the canvas: flip to the other side of the pointer near an edge.
    let left = if at[0] + 18.0 + width > size[0] { (at[0] - 18.0 - width).max(4.0) } else { at[0] + 18.0 };
    let est = 24.0 + lines as f32 * 16.0;
    let top = (at[1] + 14.0).min((size[1] - est).max(4.0));
    card.pin(Some(left), Some(top), None, None)
}

fn legend(v: &TreeView) -> El {
    let p = pal();
    let item = |color: Color, label: &str| row().gap(5.0).center_y().child(el().size(8.0, 8.0).radius(4.0).fill(color)).child(text(label.to_owned()).font(theme::SMALL).color(p.muted));
    let mut r = row().gap(12.0).center_y().child(item(p.accent, "Taken")).child(item(p.border_strong, "Not taken")).child(item(p.info, "Jewel socket")).child(item(p.warn, "Search match"));
    if v.compare.is_some() {
        r = r.child(item(p.good, "Added")).child(item(p.bad, "Dropped"));
    }
    r
}

pub fn view(s: &TreeState, cx: &mut Cx<TreeState>) -> El {
    theme::apply_motion(cx);
    super::pointer::track(super::pointer::Surface::Tree, theme::with_skin(if s.view.poe2 { theme::Skin::Poe2 } else { theme::Skin::Poe1 }, || view_in(s, cx)))
}

/// One row of a list beside the tree; a click centres the tree on its passive.
fn list_row(r: &TreeListRow, key: String, selected: Option<u32>) -> El {
    let p = pal();
    let on = r.id != 0 && selected == Some(r.id);
    let color = match r.tone {
        super::model::Tone::Neutral => p.text,
        tone => theme::tone_color(tone),
    };
    let mut c = col().key(key).w_full().px(10.0).py(5.0).gap(1.0).fill(if on { p.accent_dim } else { Color::TRANSPARENT })
        .child(text(r.name.clone()).font(theme::BODY).color(if on { p.accent } else { color }).wrap().max_lines(2));
    if !r.detail.is_empty() {
        c = c.child(text(r.detail.clone()).font(theme::SMALL).color(p.faint).wrap().max_lines(4));
    }
    match r.pos {
        Some(pos) => {
            let id = r.id;
            c.hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label(format!("Show {} on the tree", r.name)).on_press(move |s: &mut TreeState| {
                s.centre_on(pos);
                s.selected = (id != 0).then_some(id);
            })
        }
        None => c,
    }
}

/// The lists beside the drawing: a chip per list, the rows of the one chosen, and under them
/// everything the drawing could not show.
fn side_panel(s: &TreeState, height: f32, needle: &str, matches: &[usize]) -> El {
    let p = pal();
    let v = &s.view;
    // A search adds its results as one more list, and shows it.
    let search = (!needle.is_empty()).then(|| TreeList {
        title: "Search".into(),
        rows: matches.iter().take(SEARCH_ROWS).map(|i| &v.nodes[*i]).map(|n| TreeListRow { name: n.name.clone(), detail: n.stats.join(" · "), pos: Some(n.pos), id: n.id, tone: if n.taken { super::model::Tone::Accent } else { super::model::Tone::Neutral } }).collect(),
        note: match matches.len() {
            0 => "No matching passives in this tree.".into(),
            n if n > SEARCH_ROWS => format!("{n} passives match; the first {SEARCH_ROWS} are listed. What the build takes comes first."),
            1 => "1 passive matches. Press Enter to jump to it.".into(),
            n => format!("{n} passives match. What the build takes comes first. Press Enter to jump to the next match."),
        },
    });
    let count = v.lists.len() + usize::from(search.is_some());
    let current = if search.is_some() && s.list >= v.lists.len() { v.lists.len() } else { s.list.min(count.saturating_sub(1)) };
    let mut chips = row().w_full().flex_wrap().gaps(4.0, 4.0);
    for (i, l) in v.lists.iter().chain(search.iter()).enumerate() {
        chips = chips.child(theme::chip(&format!("{} {}", l.title, l.rows.len()), (i == current).then_some(true)).key(format!("tree-list-{i}")).on_press(move |s: &mut TreeState| s.list = i));
    }
    let mut body = col().w(SIDE).h(height).fill(p.surface.alpha(0.6)).border_sides([0.0, 1.0, 0.0, 0.0], p.border);
    if count == 0 {
        let why = if v.nodes.is_empty() { "Lists of the build's keystones, notables, jewels and next passives appear here once the tree is drawn." } else { "This stage takes nothing that would be listed." };
        body = body.child(text(why).font(theme::SMALL).color(p.muted).wrap().padding(12.0));
    } else {
        body = body.child(col().w_full().padding(10.0).child(chips));
    }
    if let Some(l) = v.lists.iter().chain(search.iter()).nth(current) {
        if !l.note.is_empty() {
            body = body.child(text(l.note.clone()).font(theme::SMALL).color(p.muted).wrap().px(10.0).pb(6.0));
        }
        let mut rows = col().w_full();
        for (i, r) in l.rows.iter().enumerate() {
            rows = rows.child(list_row(r, format!("tree-row-{current}-{i}"), s.selected));
        }
        body = body.child(col().key(format!("tree-rows-{current}")).w_full().grow(1.0).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(rows));
    } else {
        body = body.child(spacer());
    }
    if !v.notes.is_empty() && !v.nodes.is_empty() {
        let mut notes = col().w_full().padding(10.0).gap(5.0).border_sides([1.0, 0.0, 0.0, 0.0], p.border);
        for n in &v.notes {
            notes = notes.child(text(n.clone()).font(theme::SMALL).color(p.warn).wrap());
        }
        body = body.child(col().w_full().max_h(height * 0.3).shrink().min_h(0.0).scroll(ScrollSpec::default()).child(notes));
    }
    body
}

/// Every stage of the build with what it holds: to show one, or to compare with one.
fn spec_menu(s: &TreeState, height: f32) -> El {
    let p = pal();
    let v = &s.view;
    let compare = s.menu == Menu::Compare;
    let mut list = col().w_full();
    if compare && v.compare.is_some() {
        list = list.child(
            row().key("tree-compare-off").w_full().px(10.0).py(7.0).hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("button").label("Stop comparing")
                .on_press(|s: &mut TreeState| {
                    s.menu = Menu::None;
                    s.bus.send(Cmd::Build(BuildCmd::TreeCompare(None)));
                })
                .child(text("Stop comparing").font(theme::BODY).color(p.text)),
        );
    }
    for (i, title) in v.specs.iter().enumerate() {
        let on = if compare { v.compare == Some(i) } else { i == v.spec };
        let unusable = compare && i == v.spec;
        let detail = v.spec_details.get(i).cloned().unwrap_or_default();
        let mut line = col().key(format!("tree-menu-{i}")).w_full().px(10.0).py(6.0).gap(1.0).fill(if on { p.accent_dim } else { Color::TRANSPARENT })
            .child(text(title.clone()).font(theme::BODY).color(if on { p.accent } else if unusable { p.faint } else { p.text }).wrap().max_lines(2))
            .child(text(if unusable { "Current stage".to_owned() } else { detail }).font(theme::SMALL).color(p.faint).wrap());
        if !unusable {
            line = line.hover_fill(p.surface).cursor(rune::Cursor::Pointer).role("radio").label(title.clone()).checked(on).on_press(move |s: &mut TreeState| {
                let compare = s.menu == Menu::Compare;
                s.menu = Menu::None;
                s.bus.send(if compare { Cmd::Build(BuildCmd::TreeCompare(Some(i))) } else { Cmd::TreeSpec(i) });
            });
        }
        list = list.child(line);
    }
    col().key("tree-menu").w(360.0).max_h((height - 24.0).max(120.0)).radius(theme::R).fill(p.bg).border(1.0, p.border_strong).shadow(0.0, 18.0, p.shadow).clip_rounded(theme::R)
        .child(row().w_full().px(10.0).py(7.0).fill(p.surface).child(theme::caption(if compare { "Compare with" } else { "Tree stage" })))
        .child(col().w_full().shrink().min_h(0.0).scroll(ScrollSpec::default()).child(list))
        .pin(Some(if compare { 240.0 } else { 150.0 }), Some(6.0), None, None)
}

fn view_in(s: &TreeState, cx: &mut Cx<TreeState>) -> El {
    let p = pal();
    let (ww, wh) = cx.window_size();
    let outer = [(ww - MARGIN * 2.0).max(320.0), (wh - MARGIN * 2.0).max(240.0)];
    let side = s.side && outer[0] > SIDE + 360.0;
    let size = [outer[0] - if side { SIDE } else { 0.0 }, outer[1] - HEADER];
    s.size[0].store(size[0].to_bits(), Ordering::Relaxed);
    s.size[1].store(size[1].to_bits(), Ordering::Relaxed);
    let v = &s.view;
    let (cam, zoom) = camera(s, size);
    let Searched { needle, hits: matches, mask, .. } = s.search();

    // Header: what is shown, the stage, search, and the lists.
    let mut head = row().w_full().h(HEADER).px(14.0).gap(8.0).center_y().fill(p.surface).border_sides([0.0, 0.0, 1.0, 0.0], p.border)
        .child(col().gap(1.0).min_w(0.0).shrink().max_w(360.0)
            .child(text(if v.build.is_empty() { "Passive tree".to_owned() } else { v.build.clone() }).font(theme::TITLE).color(p.text).truncate())
            .child(text(v.points.clone()).font(theme::SMALL).color(p.muted).truncate()));
    if v.specs.len() > 1 {
        // Every stage is in the menu, however many there are and however long their titles.
        let title = v.specs.get(v.spec).cloned().unwrap_or_default();
        head = head.child(
            row().key("tree-spec").h(28.0).px(10.0).gap(6.0).center_y().max_w(230.0).shrink().min_w(60.0).radius(theme::R).fill(p.bg).border(1.0, if s.menu == Menu::Specs { p.accent } else { p.border }).hover_fill(p.raised)
                .cursor(rune::Cursor::Pointer).role("button").label(format!("Tree stage: {title}")).help("Choose which of the build's tree stages to show ([ and ] step through them)")
                .on_press(|s: &mut TreeState| s.menu = if s.menu == Menu::Specs { Menu::None } else { Menu::Specs })
                .child(text(title).font(theme::SMALL_STRONG).color(p.text).truncate().shrink().min_w(0.0))
                .child(text(format!("{} / {} ▾", v.spec + 1, v.specs.len())).font(theme::SMALL).color(p.faint)),
        );
        let label = match v.compare.and_then(|c| v.specs.get(c)) {
            Some(other) => format!("vs {other}"),
            None => "Compare".to_owned(),
        };
        head = head.child(
            row().key("tree-compare").h(28.0).px(10.0).center_y().max_w(170.0).shrink().min_w(60.0).radius(theme::R).fill(if v.compare.is_some() { p.accent_dim } else { p.bg }).border(1.0, if s.menu == Menu::Compare { p.accent } else { p.border }).hover_fill(p.raised)
                .cursor(rune::Cursor::Pointer).role("button").label(label.clone()).help("Highlight passives added or dropped compared with another stage")
                .on_press(|s: &mut TreeState| s.menu = if s.menu == Menu::Compare { Menu::None } else { Menu::Compare })
                .child(text(label).font(theme::SMALL_STRONG).color(if v.compare.is_some() { p.accent } else { p.muted }).truncate()),
        );
    }
    head = head.child(spacer());
    if !needle.is_empty() {
        let at = s.selected.and_then(|id| matches.iter().position(|i| v.nodes[*i].id == id));
        let label = match (matches.len(), at) {
            (0, _) => "No matches".to_owned(),
            (n, Some(i)) => format!("{} of {n}", i + 1),
            (n, None) => format!("{n} found"),
        };
        head = head.child(text(label).font(theme::SMALL).color(if matches.is_empty() { p.faint } else { p.warn }));
        if !matches.is_empty() {
            head = head
                .child(theme::button("‹", Btn::Ghost).key("tree-prev").label("Previous match").help("Previous match (Shift+Enter)").on_press(|s: &mut TreeState| s.step_match(-1)))
                .child(theme::button("›", Btn::Ghost).key("tree-next").label("Next match").help("Next match (Enter)").on_press(|s: &mut TreeState| s.step_match(1)));
        }
    }
    head = head.child(
        el().h(28.0).w(200.0).px(9.0).radius(theme::R).fill(p.bg).border(1.0, p.border).center_y().child(
            text_input(&s.find, theme::BODY).key("tree-find").label("Find a passive").single_line().w_full().color(p.text)
                .placeholder("Find a passive or stat (/)", p.faint).on_edit(|s: &mut TreeState| &mut s.find)
                .on_input_change(|s: &mut TreeState, _| {
                    s.hit = 0;
                    s.selected = None;
                    // The results are a list of their own, after the build's.
                    s.list = if s.find.text.trim().is_empty() { 0 } else { s.view.lists.len() };
                    s.side = true;
                })
                .on_submit(|s: &mut TreeState, _| s.step_match(1)),
        ),
    );
    head = head
        .child(theme::button(if side { "Hide lists" } else { "Lists" }, Btn::Normal).key("tree-lists").help("Keystones, notables, jewels, changes and what to take next (L)").on_press(|s: &mut TreeState| s.side = !s.side))
        .child(theme::icon_button(&theme::ICON_GEAR, "Settings").key("tree-settings").on_press(|s: &mut TreeState| s.bus.send(Cmd::Action(crate::action::Action::Settings))))
        .child(theme::button("Close", Btn::Ghost).key("tree-close").on_press(|s: &mut TreeState| s.bus.send(Cmd::TreeClose)));

    // The drawing itself. The closure owns a snapshot, so panning repaints without a rebuild.
    let paint = Paint { line: p.border_strong.alpha(0.7), taken: p.accent, idle: p.faint.alpha(0.75), idle_strong: p.muted, bg: p.bg, socket: p.info, found: p.warn, hover: p.text, attrs: [rune::color::hex("#e2604f").unwrap_or(p.bad), p.good, p.info], added: p.good, removed: p.bad };
    // Moving the pointer builds this view again, but not the tree: that is thousands of shapes, and
    // is drawn again only when something it is made of changes. Whatever `draw`, `icons` and
    // `names` read has to be in these versions (the window's scale and theme always are).
    let placed = (s.rev, cam.map(f32::to_bits), zoom.to_bits(), size.map(f32::to_bits), paint);
    let layer = |e: El| e.size(size[0], size[1]).pin(Some(0.0), Some(0.0), None, None);
    let selected = s.selected;
    let drawing = memo("tree-drawing", (placed, selected, &needle), || {
        let (view, found) = (s.view.clone(), mask.clone());
        layer(canvas_with(move |_, _| draw(&view, cam, zoom, size, Marks { found: &found, hover: None, selected }, &paint)))
    });
    let over = memo("tree-icons", (placed, s.art_seen), || layer(el().inert()).children(icons(v, cam, zoom, size, &paint)).children(names(v, cam, zoom, size, &paint)));
    let mut stage = el().key("tree-canvas").size(size[0], size[1]).clip_rounded(0.0).cursor(rune::Cursor::Grab)
        .child(drawing)
        .on_drag(move |s: &mut TreeState, d, _| {
            let (cam, zoom) = camera(s, size);
            match d.phase {
                Phase::Down => {
                    s.grab = cam;
                    s.cam = cam;
                    s.zoom = zoom;
                    s.hover = None;
                    s.menu = Menu::None;
                }
                Phase::Move => s.cam = [s.grab[0] - d.dx / zoom, s.grab[1] - d.dy / zoom],
                Phase::Up => {}
            }
        })
        .on_wheel(move |s: &mut TreeState, e, _| {
            let step = if e.precise { (e.dy / 240.0).exp() } else if e.dy > 0.0 { 1.18 } else if e.dy < 0.0 { 1.0 / 1.18 } else { 1.0 };
            zoom_about(s, size, [e.x, e.y], step);
            true
        })
        .on_pointer_move_local(move |s: &mut TreeState, e, tx| {
            if e.pressing {
                return;
            }
            let (cam, zoom) = camera(s, size);
            s.pointer = [e.x, e.y];
            let was = s.hover;
            s.hover = hit(&s.view, [e.x, e.y], cam, zoom, size);
            // From nothing to nothing shows nothing new. Over a passive its tooltip follows the pointer.
            if was.is_none() && s.hover.is_none() {
                tx.live_only();
            }
        })
        .on_hover_change(|s: &mut TreeState, inside, tx| {
            if inside || s.hover.is_none() {
                tx.live_only();
            } else if !inside {
                s.hover = None;
            }
        });
    if let Some(ring) = s.hover.and_then(|i| ring(s, i, cam, zoom, size, mask, paint)) {
        stage = stage.child(ring);
    }
    stage = stage.child(over);

    if v.nodes.is_empty() {
        stage = stage.child(col().w_full().h_full().center().gap(6.0)
            .child(text("No tree to draw").font(theme::TITLE).color(p.text))
            .child(text(if v.note.is_empty() { "Import a build that has a passive tree, then open it here.".to_owned() } else { v.note.clone() }).font(theme::BODY).color(p.muted).wrap().max_w(460.0)));
    }

    if let Some(n) = s.hover.and_then(|i| v.nodes.get(i)) {
        stage = stage.child(tooltip(n, s.pointer, size));
    }

    // Framing and zoom, on the drawing like a map's controls.
    let centre = [size[0] / 2.0, size[1] / 2.0];
    let mut nav = row().gap(4.0).center_y().padding(4.0).radius(theme::R).fill(p.bg.alpha(0.86)).border(1.0, p.border)
        .child(theme::button("Build", Btn::Normal).key("tree-fit").help("Frame the passives this build takes (B)").on_press(|s: &mut TreeState| s.zoom = 0.0));
    if let Some(b) = v.ascendancy {
        nav = nav.child(theme::button("Ascendancy", Btn::Normal).key("tree-asc").help("Frame the build's ascendancy (A)").on_press(move |s: &mut TreeState| s.frame_on(b)));
    }
    nav = nav
        .child(theme::button("Whole tree", Btn::Normal).key("tree-all").help("Frame the whole tree (W)").on_press(|s: &mut TreeState| {
            let b = s.view.bounds;
            s.frame_on(b);
        }))
        .child(theme::button("−", Btn::Ghost).key("tree-out").label("Zoom out").on_press(move |s: &mut TreeState| zoom_about(s, size, centre, 1.0 / 1.4)))
        .child(theme::button("+", Btn::Ghost).key("tree-in").label("Zoom in").on_press(move |s: &mut TreeState| zoom_about(s, size, centre, 1.4)));
    stage = stage.child(nav.pin(None, Some(10.0), Some(10.0), None));

    let mut foot = row().gap(14.0).center_y().px(10.0).h(26.0).radius(theme::R).fill(p.bg.alpha(0.86)).border(1.0, p.border).child(legend(v));
    foot = foot.child(text("Drag or arrows to pan · scroll to zoom · / search · Enter next match · Esc close").font(theme::SMALL).color(p.faint));
    stage = stage.child(foot.pin(Some(10.0), None, None, Some(10.0)));
    // With the lists hidden the first note still has to be seen; the rest are in the lists. It
    // sits above the legend, which takes the whole bottom edge on a narrow window.
    if !side && !v.notes.is_empty() && !v.nodes.is_empty() {
        let more = if v.notes.len() > 1 { format!(" (+{} more under Lists)", v.notes.len() - 1) } else { String::new() };
        stage = stage.child(el().px(10.0).py(5.0).w((size[0] - 20.0).clamp(120.0, 520.0)).radius(theme::R).fill(p.bg.alpha(0.86)).border(1.0, p.border).child(text(format!("{}{more}", v.notes[0])).font(theme::SMALL).color(p.warn).wrap().w_full()).pin(None, None, Some(10.0), Some(44.0)));
    }

    let mut body = row().w_full().h(size[1]);
    if side {
        body = body.child(side_panel(s, size[1], &needle, &matches));
    }
    body = body.child(stage);
    if s.menu != Menu::None {
        // A press anywhere else puts the menu away.
        body = body
            .child(el().key("tree-menu-shade").size(outer[0], size[1]).pin(Some(0.0), Some(0.0), None, None).on_press(|s: &mut TreeState| s.menu = Menu::None))
            .child(spec_menu(s, size[1]));
    }
    let frame = col().key("tree").size(outer[0], outer[1]).radius(theme::R + 1.0).fill(p.bg).border(1.0, p.border_strong).clip_rounded(theme::R + 1.0).shadow(0.0, 40.0, p.shadow).child(head).child(body);
    el().w_full().h_full().center().fill(Color::BLACK.alpha(0.55)).child(frame)
}

#[cfg(test)]
mod tests {
    use rune::Runtime;

    use super::*;

    fn node(x: f32, y: f32, taken: bool) -> TreeNodeView {
        TreeNodeView { pos: [x, y], taken, name: "Node".into(), ..Default::default() }
    }

    fn state(nodes: Vec<TreeNodeView>) -> TreeState {
        let mut s = TreeState::new(Bus::dead());
        let bounds = extent(nodes.iter()).unwrap();
        s.set(TreeView { nodes, bounds, ..Default::default() });
        s
    }

    fn paint() -> Paint {
        Paint { line: Color::WHITE, taken: Color::WHITE, idle: Color::WHITE, idle_strong: Color::WHITE, bg: Color::BLACK, socket: Color::WHITE, found: Color::WHITE, hover: Color::WHITE, attrs: [Color::WHITE; 3], added: Color::WHITE, removed: Color::WHITE }
    }

    /// How often the costly parts of the view have run on this thread.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub(super) struct Counts {
        pub draws: u32,
        pub icons: u32,
    }

    thread_local! {
        static COUNTS: std::cell::Cell<Counts> = std::cell::Cell::default();
        /// The shapes of the last whole drawing made on this thread.
        static DRAWN: RefCell<Vec<rune::shape::Op>> = RefCell::default();
        /// The sheet and the part of it each icon last made on this thread shows.
        static ICONS: RefCell<Vec<(String, [u32; 4])>> = RefCell::default();
    }

    pub(super) fn drawn(shape: Shape) -> Shape {
        DRAWN.set(shape.ops.clone());
        shape
    }

    pub(super) fn icons_begin() {
        count(|c| c.icons += 1);
        ICONS.take();
    }

    pub(super) fn icon(sheet: &str, rect: [u32; 4]) {
        ICONS.with_borrow_mut(|i| i.push((sheet.to_owned(), rect)));
    }

    pub(super) fn count(f: impl FnOnce(&mut Counts)) {
        COUNTS.with(|c| {
            let mut now = c.get();
            f(&mut now);
            c.set(now);
        });
    }

    /// The colour-blind setting is global: the tests that count what is redrawn take turns.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    const WINDOW: (f32, f32) = (1400.0, 900.0);

    /// The viewer with two notables 400 apart, one taken, seen at a zoom that shows icons and names.
    fn shown() -> Runtime<TreeState> {
        let mut nodes = vec![node(0.0, 0.0, true), node(400.0, 0.0, false)];
        for (i, n) in nodes.iter_mut().enumerate() {
            n.kind = NodeKind::Notable;
            n.id = i as u32 + 1;
            n.stats = vec!["+30 to Dexterity".into()];
        }
        let mut s = state(nodes);
        (s.cam, s.zoom, s.side) = ([200.0, 0.0], 0.5, false);
        let mut rt = Runtime::new(s, view, WINDOW, rune::Env::new(true, 1.0));
        rt.check_live_only(false);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    /// What `act` and the frames after it draw again.
    fn redrawn(rt: &mut Runtime<TreeState>, act: impl FnOnce(&mut Runtime<TreeState>)) -> Counts {
        // The lists slide in, which moves the canvas for a few frames.
        for _ in 0..240 {
            if !rt.frame(1.0 / 60.0) {
                break;
            }
        }
        let before = COUNTS.get();
        act(rt);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        let now = COUNTS.get();
        Counts { draws: now.draws - before.draws, icons: now.icons - before.icons }
    }

    /// The window point over a tree point, with the camera of `shown`.
    fn over(x: f32, y: f32) -> (f32, f32) {
        let size = [WINDOW.0 - MARGIN * 2.0, WINDOW.1 - MARGIN * 2.0 - HEADER];
        let p = to_screen([x, y], [200.0, 0.0], 0.5, size);
        (MARGIN + p[0], MARGIN + HEADER + p[1])
    }

    #[test]
    fn moving_the_pointer_never_draws_the_tree_again() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut rt = shown();
        let point = |rt: &mut Runtime<TreeState>, x: f32, y: f32| {
            let commits = rt.stats.commits;
            let (px, py) = over(x, y);
            assert_eq!(redrawn(rt, |rt| rt.pointer_move(px, py)), Counts::default(), "at {x}, {y}");
            rt.stats.commits - commits
        };
        point(&mut rt, 200.0, 200.0);
        // Over nothing, the view is not even built.
        assert_eq!(point(&mut rt, 210.0, 205.0), 0);
        assert_eq!(rt.state.hover, None);
        // Onto a passive, on to the next, and off: only the ring and the tooltip change.
        assert!(point(&mut rt, 0.0, 0.0) > 0);
        assert_eq!(rt.state.hover, Some(0));
        assert!(rt.find("tree-ring").is_some());
        // Still on it: the tooltip follows the pointer.
        assert!(point(&mut rt, 10.0, 4.0) > 0);
        assert!(point(&mut rt, 400.0, 0.0) > 0);
        assert_eq!(rt.state.hover, Some(1));
        assert!(point(&mut rt, 200.0, 200.0) > 0);
        assert!(rt.find("tree-ring").is_none());
        // A selected passive wears its ring in the drawing already.
        rt.update(|s, _| s.selected = Some(1));
        rt.frame(1.0 / 60.0);
        assert!(point(&mut rt, 0.0, 0.0) > 0);
        assert!(rt.state.hover == Some(0) && rt.find("tree-ring").is_none());
    }

    #[test]
    fn whatever_the_drawing_shows_draws_it_again() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut rt = shown();
        // Whether the drawing and the icons over it are made again (rune may paint a drawing twice).
        let (both, rings) = ((true, true), (true, false));
        let mut check = |what: &str, want: (bool, bool), act: &dyn Fn(&mut Runtime<TreeState>)| {
            let n = redrawn(&mut rt, act);
            assert_eq!((n.draws > 0, n.icons > 0), want, "{what}: {n:?}");
        };
        check("nothing", (false, false), &|rt| rt.update(|_, _| {}));
        check("pan", both, &|rt| rt.update(|s, _| s.cam[0] += 10.0));
        check("zoom", both, &|rt| rt.update(|s, _| s.zoom = 0.4));
        check("wheel", both, &|rt| rt.wheel_xy(700.0, 450.0, 0.0, 60.0));
        check("another stage, with the camera kept", both, &|rt| rt.update(|s, _| { let v = (*s.view).clone(); s.replace(v); }));
        check("another build", both, &|rt| rt.update(|s, _| { let (v, cam, zoom) = ((*s.view).clone(), s.cam, s.zoom); s.set(v); (s.cam, s.zoom) = (cam, zoom); }));
        check("the other game's colours", both, &|rt| rt.update(|s, _| { let v = TreeView { poe2: true, ..(*s.view).clone() }; s.replace(v); }));
        check("the colour-blind palette", both, &|rt| { theme::set_color_blind(true); rt.update(|_, _| {}); });
        check("the usual palette", both, &|rt| { theme::set_color_blind(false); rt.update(|_, _| {}); });
        check("the size of the window", both, &|rt| rt.set_viewport((1300.0, 800.0), 1.0));
        check("the scale of the screen", both, &|rt| rt.set_viewport((1300.0, 800.0), 2.0));
        check("opening the lists", both, &|rt| rt.update(|s, _| s.side = true));
        // The search and the selected passive are rings, which the icons do not show.
        check("a search", rings, &|rt| rt.update(|s, _| s.find = TextEdit::new("dexterity")));
        check("a selected passive", rings, &|rt| rt.update(|s, _| s.selected = Some(2)));
        check("an icon sheet", (false, true), &|rt| rt.update(|s, _| s.art_arrived()));
    }

    /// Everything on screen: what each element is, where and in which colours, and the shapes of the
    /// drawing and parts of the sheets last made (`draw` and `icons` leave them here, so what is
    /// kept from before stays).
    #[derive(Clone, PartialEq)]
    struct Picture {
        shapes: Vec<rune::shape::Op>,
        icons: Vec<(String, [u32; 4])>,
        elements: Vec<String>,
    }

    fn picture(rt: &mut Runtime<TreeState>) -> Picture {
        for _ in 0..240 {
            if !rt.frame(1.0 / 60.0) {
                break;
            }
        }
        // `path` holds numbers that count builds, which a new window starts again.
        let elements = rt.elements().iter().map(|e| format!("{:?} {:?} {:?} {:?} {:?} {:?} {:?} {}", e.key, e.text, e.rect, e.visible, e.fill, e.border_color, e.text_color, e.radius)).collect();
        Picture { shapes: DRAWN.with_borrow(Clone::clone), icons: ICONS.with_borrow(Clone::clone), elements }
    }

    /// What a window opened now would show of the same state, with nothing kept from before.
    fn fresh(rt: &Runtime<TreeState>, window: (f32, f32), scale: f32) -> Picture {
        // Every field by name: a new one has to be thought about here.
        let TreeState { bus: _, view: shown, rev: _, cam, zoom, grab, hover, pointer, find, side, list, selected, menu, hit, size: _, art_seen: _, pending, searched: _ } = &rt.state;
        let mut s = TreeState::new(Bus::dead());
        (s.view, s.rev, s.cam, s.zoom, s.grab, s.hover, s.pointer) = (shown.clone(), 1, *cam, *zoom, *grab, *hover, *pointer);
        (s.find, s.side, s.list, s.selected, s.menu, s.hit, s.pending) = (find.clone(), *side, *list, *selected, *menu, *hit, *pending);
        let kept = (DRAWN.take(), ICONS.take());
        let mut new = Runtime::new(s, view, window, rune::Env::new(true, scale));
        new.check_live_only(false);
        let out = picture(&mut new);
        DRAWN.set(kept.0);
        ICONS.set(kept.1);
        out
    }

    /// Changes, one after another, everything the picture is made of, and compares what the window
    /// shows (some of it kept from before) with what a new window would show.
    #[test]
    fn a_kept_drawing_is_what_a_fresh_one_would_be() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        type Act = Box<dyn Fn(&mut Runtime<TreeState>)>;
        // One change to the state, or to the tree shown with the camera kept.
        fn state(f: impl Fn(&mut TreeState) + 'static) -> Act {
            Box::new(move |rt| rt.update(|s, _| f(s)))
        }
        fn tree(f: impl Fn(&mut TreeView) + 'static) -> Act {
            state(move |s| {
                let mut v = (*s.view).clone();
                f(&mut v);
                s.replace(v);
            })
        }
        fn window(w: f32, h: f32, scale: f32) -> Act {
            Box::new(move |rt| rt.set_viewport((w, h), scale))
        }
        let sheet = |key: &'static str| state(move |s| { put_art(key, 128, 64, vec![255; 128 * 64 * 4]); s.art_arrived(); });

        let mut rt = shown();
        let (mut size, mut scale) = (WINDOW, 1.0);
        let mut before = picture(&mut rt);
        assert!(!before.shapes.is_empty());
        // The changes, whether each must be seen (or only might), and the window after it.
        let mut check = |what: &str, seen: bool, act: Act, now: Option<((f32, f32), f32)>| {
            act(&mut rt);
            if let Some(now) = now {
                (size, scale) = now;
            }
            let kept = picture(&mut rt);
            let new = fresh(&rt, size, scale);
            assert!(kept.shapes == new.shapes, "{what}: the drawing is not what a new window shows");
            assert_eq!((&kept.icons, &kept.elements), (&new.icons, &new.elements), "{what}");
            assert_eq!(kept != before, seen, "{what}: whether the picture changed");
            before = kept;
        };

        // The tree itself.
        check("a connection", true, tree(|v| v.edges = vec![(vec![[0.0, 0.0], [400.0, 0.0]], false)]), None);
        check("a connection taken", true, tree(|v| v.edges[0].1 = true), None);
        check("a connection moved", true, tree(|v| v.edges[0].0.insert(1, [200.0, 60.0])), None);
        check("a passive taken", true, tree(|v| v.nodes[1].taken = true), None);
        check("a passive given back", true, tree(|v| v.nodes[1].taken = false), None);
        check("a passive moved", true, tree(|v| v.nodes[1].pos = [380.0, 40.0]), None);
        check("another name", true, tree(|v| v.nodes[1].name = "Heart of Oak".into()), None);
        check("a chosen attribute", true, tree(|v| v.nodes[0].tint = 2), None);
        for kind in [NodeKind::Small, NodeKind::Keystone, NodeKind::Socket, NodeKind::Mastery, NodeKind::Start, NodeKind::Notable] {
            check(&format!("{kind:?}"), true, tree(move |v| v.nodes[1].kind = kind), None);
        }
        check("one passive more", true, tree(|v| v.nodes.push(TreeNodeView { id: 3, ..node(200.0, -150.0, true) })), None);
        check("a stage compared with", true, tree(|v| v.nodes[0].diff = 1), None);
        check("dropped from the stage", true, tree(|v| v.nodes[1].diff = -1), None);
        check("no stage compared with", true, tree(|v| v.nodes.iter_mut().for_each(|n| n.diff = 0)), None);
        check("the same tree again", false, tree(|_| {}), None);
        // Its icons, whose sheets arrive later and one at a time.
        check("an icon still loading", false, tree(|v| { v.sheets = vec!["test-kept-a".into(), "test-kept-b".into()]; v.nodes[0].art = Some((0, [0, 0, 64, 64])); }), None);
        check("its sheet", true, sheet("test-kept-a"), None);
        check("an icon of the other sheet", false, tree(|v| v.nodes[1].art = Some((1, [64, 0, 64, 64]))), None);
        check("the other sheet", true, sheet("test-kept-b"), None);
        check("another icon of that sheet", true, tree(|v| v.nodes[1].art = Some((1, [0, 0, 64, 64]))), None);
        // Where it is seen from.
        check("panned", true, state(|s| s.cam[0] += 10.0), None);
        check("panned down", true, state(|s| s.cam[1] -= 7.0), None);
        check("zoomed", true, state(|s| s.zoom = 0.4), None);
        check("zoomed out past names and icons", true, state(|s| s.zoom = 0.1), None);
        check("the wheel", true, Box::new(|rt| rt.wheel_xy(700.0, 450.0, 0.0, 60.0)), None);
        check("dragged", true, Box::new(|rt| { rt.pointer_move(500.0, 600.0); rt.pointer_down(500.0, 600.0); rt.pointer_move(540.0, 580.0); rt.pointer_up(540.0, 580.0); }), None);
        check("framed on the build", true, state(|s| s.zoom = 0.0), None);
        // Framed on what is taken: the camera follows the tree without being set.
        check("another passive to frame", true, tree(|v| v.nodes.push(TreeNodeView { id: 4, ..node(3000.0, 900.0, true) })), None);
        check("what to frame", true, tree(|v| v.focus = Some([-500.0, -500.0, 500.0, 500.0])), None);
        check("a camera again", true, state(|s| (s.cam, s.zoom) = ([200.0, 0.0], 0.5)), None);
        // What is marked.
        check("a search", true, state(|s| s.find = TextEdit::new("oak")), None);
        check("a search for all of them", true, state(|s| s.find = TextEdit::new("dexterity")), None);
        check("what the search finds", true, tree(|v| v.nodes[0].stats.clear()), None);
        check("a selected passive", true, state(|s| s.selected = Some(2)), None);
        check("the next one", true, state(|s| s.step_match(1)), None);
        check("nothing selected", true, state(|s| s.selected = None), None);
        check("no search", true, state(|s| s.find = TextEdit::default()), None);
        check("under the pointer", true, state(|s| s.hover = Some(0)), None);
        check("off it", true, state(|s| s.hover = None), None);
        // The colours and the window.
        check("the other game's colours", true, tree(|v| v.poe2 = true), None);
        check("the colour-blind palette", true, Box::new(|rt| { theme::set_color_blind(true); rt.update(|_, _| {}); }), None);
        check("the usual palette", true, Box::new(|rt| { theme::set_color_blind(false); rt.update(|_, _| {}); }), None);
        check("a wider window", true, window(1600.0, 900.0, 1.0), Some(((1600.0, 900.0), 1.0)));
        check("a lower window", true, window(1600.0, 700.0, 1.0), Some(((1600.0, 700.0), 1.0)));
        check("a finer screen", false, window(1600.0, 700.0, 1.5), Some(((1600.0, 700.0), 1.5)));
        check("the lists beside it", true, state(|s| s.side = true), None);
        check("without them", true, state(|s| s.side = false), None);
        // Another build, which has the same passives in other places.
        check("another build", true, state(|s| { let mut v = (*s.view).clone(); v.nodes.reverse(); v.nodes[0].taken = false; s.set(v); }), None);
        check("no tree at all", true, state(|s| s.set(TreeView::default())), None);
    }

    #[test]
    fn icons_appear_when_their_sheet_arrives() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut rt = shown();
        rt.update(|s, _| {
            let mut v = (*s.view).clone();
            v.sheets = vec!["test-sheet-late".into()];
            v.nodes[0].art = Some((0, [0, 0, 64, 64]));
            s.replace(v);
        });
        rt.frame(1.0 / 60.0);
        let before = rt.elements().len();
        put_art("test-sheet-late", 64, 64, vec![255; 64 * 64 * 4]);
        rt.update(|s, _| s.art_arrived());
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.elements().len(), before + 1);
    }

    #[test]
    fn the_search_is_read_again_for_another_tree_or_needle() {
        let mut s = state(vec![node(0.0, 0.0, false), node(100.0, 0.0, false)]);
        s.find = TextEdit::new("node");
        let first = s.search();
        assert_eq!((&*first.hits, &*first.mask), (&[0, 1][..], &[true, true][..]));
        assert!(Rc::ptr_eq(&first.hits, &s.search().hits), "kept while nothing changes");
        let mut v = (*s.view).clone();
        v.nodes[0].name = "Other".into();
        s.replace(v);
        assert_eq!(*s.search().hits, [1]);
        s.find = TextEdit::new("other");
        assert_eq!(*s.search().hits, [0]);
        s.find = TextEdit::default();
        assert!(s.search().mask.is_empty());
    }

    #[test]
    fn the_ring_keeps_taken_neighbours_on_top() {
        // The passive under the pointer is not taken; one taken neighbour touches its ring, another
        // is far off, and one before it in the same pass is under the ring.
        let s = state(vec![node(-8.0, 0.0, false), node(0.0, 0.0, false), node(8.0, 0.0, true), node(900.0, 0.0, true)]);
        let ops = |hover| passives(Shape::new(), &s.view, [0.0, 0.0], 0.2, [800.0, 600.0], Marks { hover, ..Marks::default() }, &paint()).ops.len();
        // Ring and cut-out, the passive (a disc and its hole), then the taken neighbour's disc.
        assert_eq!(ops(Some(1)), 2 + 2 + 1);
        // A taken one is painted after everything else, so nothing goes over its ring.
        assert_eq!(ops(Some(3)), 2 + 1);
    }

    #[test]
    fn connections_are_one_stroke_each_with_the_taken_ones_last() {
        use rune::shape::Op;
        let mut v = (*state(vec![node(0.0, 0.0, true)]).view).clone();
        let arc: Vec<[f32; 2]> = (0..=10).map(|i| [i as f32 * 10.0, 0.0]).collect();
        v.edges = vec![(arc.clone(), true), (arc.clone(), false), (vec![[9000.0, 0.0], [9100.0, 0.0]], false)];
        let ops = draw(&v, [0.0, 0.0], 0.2, [800.0, 600.0], Marks::default(), &paint()).ops;
        let strokes: Vec<(usize, f32)> = ops.iter().filter_map(|op| if let Op::Stroke { points, width, .. } = op { Some((points.len(), *width)) } else { None }).collect();
        // The one off the canvas is left out. Widths are twice the old half-widths.
        assert_eq!(strokes, [(11, 1.6), (11, 2.8)]);
        assert!(matches!(ops[2], Op::Rect { .. }), "passives go over the connections");
    }

    #[test]
    fn frames_the_allocated_passives() {
        let s = state(vec![node(-5000.0, -5000.0, false), node(5000.0, 5000.0, false), node(1000.0, 0.0, true), node(2000.0, 400.0, true)]);
        let (cam, zoom) = camera(&s, [1000.0, 600.0]);
        assert!((cam[0] - 1500.0).abs() < 0.1 && (cam[1] - 200.0).abs() < 0.1);
        let a = to_screen([1000.0, 0.0], cam, zoom, [1000.0, 600.0]);
        assert!(a[0] > 0.0 && a[0] < 1000.0 && a[1] > 0.0 && a[1] < 600.0);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        let mut s = state(vec![node(0.0, 0.0, true), node(4000.0, 3000.0, true)]);
        let size = [1000.0, 600.0];
        let at = [730.0, 140.0];
        let (cam, zoom) = camera(&s, size);
        let before = to_tree(at, cam, zoom, size);
        zoom_about(&mut s, size, at, 1.5);
        let after = to_tree(at, s.cam, s.zoom, size);
        assert!((before[0] - after[0]).abs() < 0.5 && (before[1] - after[1]).abs() < 0.5);
        assert!(s.zoom > zoom);
    }

    #[test]
    fn hit_finds_the_nearest_named_node() {
        let s = state(vec![node(0.0, 0.0, true), node(300.0, 0.0, false)]);
        let size = [800.0, 600.0];
        let (cam, zoom) = ([150.0, 0.0], 1.0);
        assert_eq!(hit(&s.view, to_screen([290.0, 8.0], cam, zoom, size), cam, zoom, size), Some(1));
        assert_eq!(hit(&s.view, to_screen([150.0, 200.0], cam, zoom, size), cam, zoom, size), None);
    }

    #[test]
    fn draws_edges_and_nodes() {
        let mut s = state(vec![node(0.0, 0.0, true), node(300.0, 0.0, false)]);
        let mut v = (*s.view).clone();
        v.edges = vec![(vec![[0.0, 0.0], [300.0, 0.0]], false)];
        s.set(v);
        let shape = draw(&s.view, [150.0, 0.0], 1.0, [800.0, 600.0], Marks::default(), &paint());
        assert!(shape.ops.len() >= 3);
        // A found passive gets a ring; the mask stands in for searching while panning.
        let ringed = draw(&s.view, [150.0, 0.0], 1.0, [800.0, 600.0], Marks { found: &[false, true], ..Marks::default() }, &paint());
        assert_eq!(ringed.ops.len(), shape.ops.len() + 2);
    }

    #[test]
    fn compared_stages_ring_what_differs() {
        let mut plain = state(vec![node(0.0, 0.0, true), node(300.0, 0.0, false)]);
        let base = draw(&plain.view, [150.0, 0.0], 1.0, [800.0, 600.0], Marks::default(), &paint()).ops.len();
        let mut v = (*plain.view).clone();
        v.nodes[0].diff = 1;
        v.nodes[1].diff = -1;
        plain.set(v);
        let marked = draw(&plain.view, [150.0, 0.0], 1.0, [800.0, 600.0], Marks::default(), &paint()).ops.len();
        assert_eq!(marked, base + 4, "two rings, each a disc and its cut-out");
    }

    #[test]
    fn a_list_row_centres_the_tree_on_its_passive() {
        let mut far = node(9000.0, -4000.0, true);
        far.id = 77;
        let mut s = state(vec![node(0.0, 0.0, true), far]);
        s.focus_node(77);
        assert_eq!(s.cam, [9000.0, -4000.0]);
        assert!(s.zoom >= JUMP_ZOOM);
        assert_eq!(s.selected, Some(77));
        // An id the tree does not draw moves nothing now; the tree may still be loading, so
        // the next tree shown is centred on it.
        s.focus_node(5);
        assert_eq!(s.selected, Some(77));
        assert_eq!(s.cam, [9000.0, -4000.0]);
        let mut late = node(-300.0, 250.0, true);
        late.id = 5;
        let mut v = (*s.view).clone();
        v.nodes.push(late);
        s.set(v.clone());
        assert_eq!((s.cam, s.selected), ([-300.0, 250.0], Some(5)));
        // Once used, it does not pull the next tree around.
        s.cam = [1.0, 2.0];
        s.replace(v);
        assert_eq!(s.cam, [1.0, 2.0]);
    }

    #[test]
    fn enter_steps_through_the_matches_and_wraps() {
        let named = |x: f32, name: &str, id: u32, taken: bool| TreeNodeView { pos: [x, 0.0], name: name.into(), id, taken, ..Default::default() };
        let mut s = state(vec![named(0.0, "Heart of Oak", 1, false), named(5000.0, "Oak Skin", 2, true), named(9000.0, "Iron Grip", 3, true)]);
        s.find = TextEdit::new("oak");
        // What the build takes comes first.
        s.step_match(1);
        assert_eq!((s.selected, s.cam[0]), (Some(2), 5000.0));
        s.step_match(1);
        assert_eq!(s.selected, Some(1));
        s.step_match(1);
        assert_eq!(s.selected, Some(2), "wraps to the first");
        s.step_match(-1);
        assert_eq!(s.selected, Some(1), "and backwards");
        // A search with no match leaves the camera alone.
        s.find = TextEdit::new("zzz");
        let cam = s.cam;
        s.step_match(1);
        assert_eq!(s.cam, cam);
    }

    #[test]
    fn stats_are_searched_too() {
        let mut n = node(0.0, 0.0, false);
        n.stats = vec!["+30 to Dexterity".into()];
        let s = state(vec![n, node(100.0, 0.0, false)]);
        assert_eq!(found(&s.view, "dexterity"), vec![0]);
        assert!(found(&s.view, "").is_empty());
    }

    #[test]
    fn icons_wait_for_their_sheet_and_for_room() {
        let mut n = node(0.0, 0.0, true);
        n.kind = NodeKind::Notable;
        n.art = Some((0, [64, 0, 64, 64]));
        let mut s = state(vec![n, node(4000.0, 0.0, false)]);
        let mut v = (*s.view).clone();
        v.sheets = vec!["test-sheet-a".into()];
        s.set(v);
        // No sheet registered: shapes only.
        assert!(icons(&s.view, [0.0, 0.0], 1.0, [800.0, 600.0], &paint()).is_empty());
        put_art("test-sheet-a", 128, 64, vec![255; 128 * 64 * 4]);
        assert!(has_art("test-sheet-a"));
        assert_eq!(icons(&s.view, [0.0, 0.0], 1.0, [800.0, 600.0], &paint()).len(), 1);
        // Zoomed out, a passive is a few points across: the shape is enough.
        assert!(icons(&s.view, [0.0, 0.0], 0.05, [800.0, 600.0], &paint()).is_empty());
        // A sheet whose size does not match its bytes is refused.
        put_art("test-sheet-b", 10, 10, vec![0; 7]);
        assert!(!has_art("test-sheet-b"));
    }

    #[test]
    fn the_open_list_survives_a_change_of_stage() {
        let lists = |titles: &[&str]| titles.iter().map(|t| TreeList { title: (*t).into(), ..Default::default() }).collect::<Vec<_>>();
        let mut s = state(vec![node(0.0, 0.0, true)]);
        let mut v = (*s.view).clone();
        v.lists = lists(&["Next passives", "Keystones", "Jewels"]);
        s.set(v.clone());
        s.list = 2;
        v.lists = lists(&["Keystones", "Jewels"]);
        s.replace(v.clone());
        assert_eq!(s.list, 1, "still on Jewels");
        v.lists = lists(&["Keystones"]);
        s.replace(v);
        assert_eq!(s.list, 0);
    }
}
