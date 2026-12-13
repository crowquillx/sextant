//! Guides of the user's own: named copies of the shipped route with per-area notes and
//! objectives added, hidden or reordered, and the code that passes one to someone else.
//!
//! The shipped route is never changed. An edit is kept sparse, per visit of an area, and is
//! laid over the route each time a step is shown ([`merge`]): built-in objectives are named by
//! their text, so an edit made before a route update still finds its objectives after it, and
//! one that has gone is left out instead of showing something else. Character progress is a
//! position in the route and knows nothing of this; editing and browsing never move it.
//!
//! A shared guide is `sextant-guide:1:` and then the guide as JSON in URL-safe base64. It holds
//! the game, the guide's name and its edits: nothing about the player, their characters or
//! their computer.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sextant_core::Game;
use sextant_log::{CampaignStep, Reward, StepRef};

/// Guides one person keeps; anything past it is not a guide collection.
pub const MAX_GUIDES: usize = 32;
/// Areas a guide can have edits for: every visit of both games' routes, with room.
pub const MAX_AREAS: usize = 1000;
/// Objectives of one area.
pub const MAX_ROWS: usize = 40;
pub const MAX_NAME: usize = 60;
pub const MAX_NOTE: usize = 600;
pub const MAX_TEXT: usize = 240;
const PREFIX: &str = "sextant-guide:";
const VERSION: &str = "1";
/// A guide with a long note on every area of a game fits several times over.
const MAX_CODE: usize = 512 * 1024;

/// One objective of an edited area, in the order shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Row {
    /// An objective of the shipped route, named by its text; `nth` tells equal texts apart.
    Builtin {
        text: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        nth: usize,
        #[serde(default, skip_serializing_if = "is_false")]
        hidden: bool,
    },
    /// An objective the user wrote.
    Custom { id: String, text: String },
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What the user changed about one visit of an area.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaEdit {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The objectives in order; `None` keeps the route's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<Row>>,
}

impl AreaEdit {
    fn is_empty(&self) -> bool {
        self.note.trim().is_empty() && self.rows.is_none()
    }
}

/// A named guide: the shipped route of one game with the user's edits over it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomGuide {
    pub id: String,
    pub name: String,
    pub game: Game,
    /// [`step_key`] → edit.
    #[serde(default)]
    pub areas: BTreeMap<String, AreaEdit>,
}

/// Every guide of the user's own, and which one each game shows. Kept in the state folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideBook {
    #[serde(default)]
    pub guides: Vec<CustomGuide>,
    /// Game (`poe1`, `poe2`) → id of the guide shown; none is the shipped route.
    #[serde(default)]
    pub selected: BTreeMap<String, String>,
}

impl GuideBook {
    /// The guide shown for `game`, unless that is the shipped route.
    pub fn selected(&self, game: Game) -> Option<&CustomGuide> {
        let id = self.selected.get(game.short())?;
        self.guides.iter().find(|g| &g.id == id && g.game == game)
    }

    pub fn selected_mut(&mut self, game: Game) -> Option<&mut CustomGuide> {
        let id = self.selected.get(game.short())?.clone();
        self.guides.iter_mut().find(|g| g.id == id && g.game == game)
    }

    /// Shows `id` for `game`; `None` or an id of no guide of that game is the shipped route.
    pub fn select(&mut self, game: Game, id: Option<&str>) {
        match id.filter(|id| self.guides.iter().any(|g| g.id == *id && g.game == game)) {
            Some(id) => self.selected.insert(game.short().to_owned(), id.to_owned()),
            None => self.selected.remove(game.short()),
        };
    }

    /// Adds a guide under a name no other guide of the game has, and shows it. `None` when the
    /// book is full.
    pub fn add(&mut self, game: Game, name: &str, areas: BTreeMap<String, AreaEdit>) -> Option<&mut CustomGuide> {
        if self.guides.len() >= MAX_GUIDES {
            return None;
        }
        let name = self.unique_name(game, &clean(name, MAX_NAME), None);
        let id = fresh_id(|id| self.guides.iter().any(|g| g.id == id));
        self.guides.push(CustomGuide { id: id.clone(), name, game, areas });
        self.select(game, Some(&id));
        self.guides.last_mut()
    }

    /// `wanted`, or `wanted (2)`, … so that no other guide of the game is called the same.
    pub fn unique_name(&self, game: Game, wanted: &str, except: Option<&str>) -> String {
        let base = if wanted.trim().is_empty() { "My guide".to_owned() } else { wanted.trim().to_owned() };
        let taken = |n: &str| self.guides.iter().any(|g| g.game == game && Some(g.id.as_str()) != except && g.name.eq_ignore_ascii_case(n));
        let mut name = base.clone();
        let mut n = 2;
        while taken(&name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        name
    }

    pub fn remove(&mut self, id: &str) -> Option<CustomGuide> {
        let at = self.guides.iter().position(|g| g.id == id)?;
        let gone = self.guides.remove(at);
        self.selected.retain(|_, s| s != id);
        Some(gone)
    }
}

/// A new id for something of this book, not taken by anything `taken` knows.
pub fn fresh_id(taken: impl Fn(&str) -> bool) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = format!("{:x}", seed.wrapping_add(n.wrapping_mul(0x9E37_79B9_7F4A_7C15)) & 0xFFFF_FFFF_FFFF);
        if !taken(&id) {
            return id;
        }
    }
}

/// Text from the user or from a code: no control characters, at most `max` characters.
pub fn clean(text: &str, max: usize) -> String {
    let t: String = text.chars().map(|c| if c == '\n' || c == '\t' { ' ' } else { c }).filter(|c| !c.is_control()).take(max).collect();
    t.trim().to_owned()
}

/// The key of a visit of an area: act, area id and which visit of that area in the act it is,
/// counted over every route variant (`3/3_3_1/1` is the second step in The Crossroads of act 3).
/// A second visit with other objectives is another key, and the key does not move when steps
/// elsewhere are added to or taken out of the route.
pub fn step_key(game: Game, s: &StepRef) -> String {
    let steps = sextant_log::route(game).iter().find(|a| a.number == s.act).map(|a| a.steps).unwrap_or(&[]);
    let visit = steps.iter().take(s.index).filter(|o| o.area_id.eq_ignore_ascii_case(s.step.area_id)).count();
    format!("{}/{}/{visit}", s.act, s.step.area_id.to_ascii_lowercase())
}

/// The step of any route variant whose [`step_key`] is `key`.
pub fn find_step(game: Game, key: &str) -> Option<StepRef> {
    sextant_log::route(game)
        .iter()
        .flat_map(|act| act.steps.iter().enumerate().map(move |(index, step)| StepRef { act: act.number, index, step }))
        .find(|s| step_key(game, s) == key)
}

/// Whether `key` is spelled like a [`step_key`].
fn is_step_key(key: &str) -> bool {
    let mut parts = key.split('/');
    let ok = |p: Option<&str>, f: fn(&str) -> bool| p.is_some_and(f);
    ok(parts.next(), |a| a.parse::<u8>().is_ok())
        && ok(parts.next(), |a| !a.is_empty() && a.len() <= 64 && a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        && ok(parts.next(), |v| v.parse::<u16>().is_ok())
        && parts.next().is_none()
}

/// Which objective of a merged step a row is, for edits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskId {
    /// Index into [`CampaignStep::tasks`].
    Builtin(usize),
    Custom(String),
}

/// One objective as shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedTask {
    pub id: TaskId,
    pub text: String,
    pub optional: bool,
    pub hints: Vec<String>,
    pub hidden: bool,
}

/// A step with the user's edits laid over it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergedStep {
    /// Every objective in order, hidden ones included (marked).
    pub tasks: Vec<MergedTask>,
    pub note: String,
    /// The area has edits.
    pub edited: bool,
    /// Objectives the edit names that the route no longer has.
    pub missing: usize,
}

impl MergedStep {
    /// The objectives to show.
    pub fn visible(&self) -> impl Iterator<Item = &MergedTask> {
        self.tasks.iter().filter(|t| !t.hidden)
    }

    /// A one-line summary when the objectives were edited, else the route's own.
    pub fn objective(&self, step: &CampaignStep) -> String {
        if !self.edited || self.tasks.iter().all(|t| matches!(t.id, TaskId::Builtin(_)) && !t.hidden) && self.ordered() {
            return step.objective.to_owned();
        }
        let joined = self.visible().filter(|t| !t.optional).map(|t| t.text.as_str()).collect::<Vec<_>>().join(" · ");
        if joined.chars().count() > 140 { format!("{}…", joined.chars().take(139).collect::<String>().trim_end()) } else { joined }
    }

    fn ordered(&self) -> bool {
        let ids: Vec<usize> = self.tasks.iter().filter_map(|t| if let TaskId::Builtin(i) = t.id { Some(i) } else { None }).collect();
        ids.windows(2).all(|w| w[0] < w[1])
    }
}

/// `step` as `edit` changes it.
pub fn merge(step: &CampaignStep, edit: Option<&AreaEdit>) -> MergedStep {
    let builtin = |i: usize, hidden: bool| {
        let t = &step.tasks[i];
        MergedTask { id: TaskId::Builtin(i), text: t.text.to_owned(), optional: t.optional, hints: t.hints.iter().map(|h| (*h).to_owned()).collect(), hidden }
    };
    let Some(edit) = edit else {
        return MergedStep { tasks: (0..step.tasks.len()).map(|i| builtin(i, false)).collect(), ..MergedStep::default() };
    };
    let mut out = MergedStep { note: edit.note.trim().to_owned(), edited: !edit.is_empty(), ..MergedStep::default() };
    let Some(rows) = &edit.rows else {
        out.tasks = (0..step.tasks.len()).map(|i| builtin(i, false)).collect();
        return out;
    };
    let mut used = vec![false; step.tasks.len()];
    for row in rows {
        match row {
            Row::Builtin { text, nth, hidden } => {
                let found = step.tasks.iter().enumerate().filter(|(_, t)| t.text == text).map(|(i, _)| i).nth(*nth).filter(|i| !used[*i]);
                match found {
                    Some(i) => {
                        used[i] = true;
                        out.tasks.push(builtin(i, *hidden));
                    }
                    None => out.missing += 1,
                }
            }
            Row::Custom { id, text } => {
                let text = text.trim();
                if !text.is_empty() {
                    out.tasks.push(MergedTask { id: TaskId::Custom(id.clone()), text: text.to_owned(), optional: false, hints: Vec::new(), hidden: false });
                }
            }
        }
    }
    // Objectives the route gained since the edit was made are not lost: they come last.
    for i in (0..step.tasks.len()).filter(|i| !used[*i]) {
        out.tasks.push(builtin(i, false));
    }
    out
}

/// The rows that put `merged` back as it is, ready to change.
fn rows_of(step: &CampaignStep, merged: &MergedStep) -> Vec<Row> {
    merged
        .tasks
        .iter()
        .map(|t| match &t.id {
            TaskId::Builtin(i) => {
                let text = step.tasks[*i].text;
                let nth = step.tasks[..*i].iter().filter(|o| o.text == text).count();
                Row::Builtin { text: text.to_owned(), nth, hidden: t.hidden }
            }
            TaskId::Custom(id) => Row::Custom { id: id.clone(), text: t.text.clone() },
        })
        .collect()
}

/// A change to the objectives of one area. Rows are counted in the merged order, hidden ones
/// included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowOp {
    Hide(usize),
    Show(usize),
    Up(usize),
    Down(usize),
    /// Removes an objective the user wrote (the route's own can only be hidden).
    Remove(usize),
    Add(String),
}

/// Applies `op` to the edit of `step` and returns the edit to keep: `None` when what is left
/// is the route as shipped. Blank objectives are dropped.
pub fn edit_rows(step: &CampaignStep, edit: Option<&AreaEdit>, op: &RowOp) -> Option<AreaEdit> {
    let merged = merge(step, edit);
    let mut rows = rows_of(step, &merged);
    match op {
        RowOp::Hide(i) | RowOp::Show(i) => {
            if let Some(Row::Builtin { hidden, .. }) = rows.get_mut(*i) {
                *hidden = matches!(op, RowOp::Hide(_));
            }
        }
        RowOp::Up(i) if *i > 0 && *i < rows.len() => rows.swap(*i, i - 1),
        RowOp::Down(i) if i + 1 < rows.len() => rows.swap(*i, i + 1),
        RowOp::Remove(i) => {
            if matches!(rows.get(*i), Some(Row::Custom { .. })) {
                rows.remove(*i);
            }
        }
        RowOp::Add(text) => {
            let text = clean(text, MAX_TEXT);
            if !text.is_empty() && rows.len() < MAX_ROWS {
                let id = fresh_id(|id| rows.iter().any(|r| matches!(r, Row::Custom { id: c, .. } if c == id)));
                rows.push(Row::Custom { id, text });
            }
        }
        _ => {}
    }
    rows.retain(|r| !matches!(r, Row::Custom { text, .. } if text.trim().is_empty()));
    let pristine = rows.len() == step.tasks.len() && rows.iter().enumerate().all(|(i, r)| matches!(r, Row::Builtin { text, hidden: false, .. } if *text == step.tasks[i].text));
    let note = edit.map(|e| e.note.clone()).unwrap_or_default();
    let out = AreaEdit { note, rows: (!pristine).then_some(rows) };
    (!out.is_empty()).then_some(out)
}

/// The edit with another note; `None` when nothing is left.
pub fn edit_note(edit: Option<&AreaEdit>, note: &str) -> Option<AreaEdit> {
    let out = AreaEdit { note: clean(note, MAX_NOTE), rows: edit.and_then(|e| e.rows.clone()) };
    (!out.is_empty()).then_some(out)
}

// ------------------------------------------------------------------ rewards

/// What a quest reward is, for the reward filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardKind {
    Gem,
    Flask,
    Gear,
    /// Currency and anything else.
    Other,
    /// Quest items and books of skill: part of the route, never filtered.
    Quest,
}

/// The kinds a player can hide, with the setting's spelling and a label. `vendor` hides what
/// vendors sell after a quest, whatever its kind.
pub const REWARD_FILTERS: [(&str, &str); 5] = [("gem", "Gems"), ("flask", "Flasks"), ("gear", "Gear"), ("other", "Other"), ("vendor", "Vendor stock")];

pub fn reward_kind(r: &Reward) -> RewardKind {
    let top = r.item.split('/').next().unwrap_or("");
    match top {
        _ if r.name.is_some() || top == "Gems" => RewardKind::Gem,
        "QuestItems" if r.item.starts_with("QuestItems/BanditAmulets") => RewardKind::Gear,
        "QuestItems" => RewardKind::Quest,
        "Flasks" => RewardKind::Flask,
        "Armours" | "Weapons" | "Rings" | "Amulets" | "Belts" | "Jewels" | "Quivers" => RewardKind::Gear,
        _ => RewardKind::Other,
    }
}

/// Whether a reward is shown with `hidden` (setting spellings) switched off. Only what to pick
/// is filtered: the step, its objectives and the quest hand-in stay.
pub fn reward_shown(r: &Reward, vendor: bool, hidden: &[String]) -> bool {
    let off = |id: &str| hidden.iter().any(|h| h == id);
    let kind = reward_kind(r);
    if kind == RewardKind::Quest {
        return true;
    }
    if vendor && off("vendor") {
        return false;
    }
    !off(match kind {
        RewardKind::Gem => "gem",
        RewardKind::Flask => "flask",
        RewardKind::Gear => "gear",
        RewardKind::Other | RewardKind::Quest => "other",
    })
}

// ------------------------------------------------------------------ sharing

#[derive(Debug, Serialize, Deserialize)]
struct Shared {
    game: String,
    name: String,
    areas: BTreeMap<String, AreaEdit>,
}

/// Whether a text looks like a guide code at all.
pub fn is_code(text: &str) -> bool {
    text.trim().get(..PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
}

pub fn encode(guide: &CustomGuide) -> String {
    let shared = Shared { game: guide.game.short().to_owned(), name: guide.name.clone(), areas: guide.areas.clone() };
    format!("{PREFIX}{VERSION}:{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&shared).unwrap_or_default()))
}

/// Reads a guide code for `game`. Everything is checked and cleaned before anything is kept,
/// and every objective the user wrote gets a fresh id: returns the name and the edits.
pub fn decode(text: &str, game: Game) -> Result<(String, BTreeMap<String, AreaEdit>), String> {
    let text = text.trim();
    if text.len() > MAX_CODE {
        return Err("That code is too long to be a guide code.".into());
    }
    let rest = text.get(PREFIX.len()..).filter(|_| is_code(text)).ok_or("That is not a guide code; guide codes start with “sextant-guide:”.")?;
    let (version, packed) = rest.split_once(':').ok_or("That guide code is incomplete.")?;
    if version != VERSION {
        return Err("That guide code uses an unsupported format version (it may require a newer version of Sextant).".into());
    }
    let packed: String = packed.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = URL_SAFE_NO_PAD.decode(packed.trim_end_matches('=')).map_err(|_| "That guide code is invalid or incomplete.")?;
    let shared: Shared = serde_json::from_slice(&bytes).map_err(|_| "That guide code is invalid or incomplete.")?;
    let from = Game::ALL.into_iter().find(|g| g.short() == shared.game).ok_or("That guide code is for an unrecognised game.")?;
    if from != game {
        return Err(format!("That guide is for {}; switch to {} to import it.", from.label(), from.label()));
    }
    if shared.areas.len() > MAX_AREAS {
        return Err("That guide code contains too many areas.".into());
    }
    let mut areas = BTreeMap::new();
    // Edits of areas this route does not have are kept, for a route that has them, but no
    // more of them than the route has areas: a code cannot fill the guide with them.
    let route_len: usize = sextant_log::route(game).iter().map(|a| a.steps.len()).sum();
    let mut unknown = 0;
    for (key, edit) in shared.areas {
        if !is_step_key(&key) {
            return Err("That guide code contains an unrecognised area entry.".into());
        }
        if find_step(game, &key).is_none() {
            unknown += 1;
            if unknown > route_len {
                continue;
            }
        }
        let rows = match edit.rows {
            Some(rows) if rows.len() > MAX_ROWS => return Err("That guide code has too many objectives in a single area.".into()),
            Some(rows) => {
                let mut kept: Vec<Row> = Vec::new();
                for row in rows {
                    let row = match row {
                        Row::Builtin { text, nth, hidden } => Row::Builtin { text: clean(&text, 2 * MAX_TEXT), nth: nth.min(MAX_ROWS), hidden },
                        Row::Custom { text, .. } => {
                            let id = fresh_id(|id| kept.iter().any(|r| matches!(r, Row::Custom { id: c, .. } if c == id)));
                            Row::Custom { id, text: clean(&text, MAX_TEXT) }
                        }
                    };
                    if !matches!(&row, Row::Custom { text, .. } | Row::Builtin { text, .. } if text.is_empty()) {
                        kept.push(row);
                    }
                }
                Some(kept)
            }
            None => None,
        };
        let edit = AreaEdit { note: clean(&edit.note, MAX_NOTE), rows };
        if !edit.is_empty() {
            areas.insert(key, edit);
        }
    }
    if areas.is_empty() {
        return Err("That guide code contains no edits.".into());
    }
    Ok((clean(&shared.name, MAX_NAME), areas))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sextant_log::{RouteOptions, steps_for};

    fn step_with_tasks(game: Game, n: usize) -> StepRef {
        steps_for(game, RouteOptions::default()).into_iter().find(|s| s.step.tasks.len() >= n).expect("a step with enough tasks")
    }

    #[test]
    fn edits_lay_over_the_route_without_changing_it() {
        let s = step_with_tasks(Game::Poe1, 3);
        let step = s.step;
        let before = merge(step, None);
        assert_eq!(before.tasks.len(), step.tasks.len());
        assert!(!before.edited);
        // Hide the first, move the last up, add one, then a note.
        let e = edit_rows(step, None, &RowOp::Hide(0)).unwrap();
        let last = step.tasks.len() - 1;
        let e = edit_rows(step, Some(&e), &RowOp::Up(last)).unwrap();
        let e = edit_rows(step, Some(&e), &RowOp::Add("  Kill the  rhoa\u{7} ".into())).unwrap();
        let e = edit_note(Some(&e), "Pick up the flask").unwrap();
        let m = merge(step, Some(&e));
        assert!(m.edited && m.note == "Pick up the flask");
        assert!(m.tasks[0].hidden && m.tasks[0].id == TaskId::Builtin(0));
        assert_eq!(m.tasks[last - 1].id, TaskId::Builtin(last), "moved up one");
        assert_eq!(m.tasks.last().unwrap().text, "Kill the  rhoa");
        assert_eq!(m.visible().count(), step.tasks.len());
        assert_ne!(m.objective(step), step.objective);
        // The route itself is untouched.
        assert_eq!(merge(step, None), before);
        // Undo it all: what is left is no edit at all.
        let n = m.tasks.len() - 1;
        let e = edit_rows(step, Some(&e), &RowOp::Remove(n)).unwrap();
        let e = edit_rows(step, Some(&e), &RowOp::Down(last - 1)).unwrap();
        let e = edit_rows(step, Some(&e), &RowOp::Show(0)).unwrap();
        assert_eq!(e.rows, None, "only the note is left");
        assert_eq!(edit_note(Some(&e), "   "), None);
        // The route's own objectives can be hidden, never removed or rewritten.
        let e = edit_rows(step, None, &RowOp::Remove(0));
        assert_eq!(e, None);
        // A blank objective is dropped.
        assert_eq!(edit_rows(step, None, &RowOp::Add("   ".into())), None);
    }

    #[test]
    fn an_edit_survives_a_route_that_changed() {
        let s = step_with_tasks(Game::Poe1, 2);
        let step = s.step;
        let edit = AreaEdit {
            note: String::new(),
            rows: Some(vec![
                Row::Builtin { text: step.tasks[1].text.to_owned(), nth: 0, hidden: false },
                Row::Builtin { text: "An objective a later route no longer has".into(), nth: 0, hidden: false },
                Row::Custom { id: "a".into(), text: "Mine".into() },
                Row::Custom { id: "b".into(), text: "  ".into() },
            ]),
        };
        let m = merge(step, Some(&edit));
        assert_eq!(m.missing, 1, "a gone objective is counted, not shown as something else");
        assert_eq!(m.tasks[0].id, TaskId::Builtin(1));
        assert_eq!(m.tasks[1].text, "Mine");
        assert_eq!(m.tasks.len(), step.tasks.len() + 1, "the route's objectives the edit does not name are still there, last");
        assert!(m.tasks.iter().any(|t| t.id == TaskId::Builtin(0)));
    }

    #[test]
    fn repeat_visits_are_told_apart() {
        let steps = steps_for(Game::Poe1, RouteOptions::default());
        let keys: Vec<String> = steps.iter().map(|s| step_key(Game::Poe1, s)).collect();
        let mut seen = std::collections::HashSet::new();
        assert!(keys.iter().all(|k| seen.insert(k.clone())), "every step of a route has its own key");
        assert!(keys.iter().all(|k| is_step_key(k)), "{:?}", keys.iter().find(|k| !is_step_key(k)));
        // An area visited twice in an act has two keys that differ only in the visit.
        let twice = steps.iter().enumerate().find_map(|(i, a)| steps[i + 1..].iter().find(|b| b.act == a.act && b.step.area_id.eq_ignore_ascii_case(a.step.area_id)).map(|b| (a, b))).expect("an area visited twice");
        let (ka, kb) = (step_key(Game::Poe1, twice.0), step_key(Game::Poe1, twice.1));
        assert_ne!(ka, kb);
        assert_eq!(ka.rsplit_once('/').unwrap().0, kb.rsplit_once('/').unwrap().0);
        // The same visit has the same key in another route variant.
        let rerun = steps_for(Game::Poe1, RouteOptions { league_start: false, ..RouteOptions::default() });
        let common = rerun.iter().find(|r| steps.iter().any(|s| s.act == r.act && s.index == r.index)).unwrap();
        assert_eq!(step_key(Game::Poe1, common), step_key(Game::Poe1, steps.iter().find(|s| s.act == common.act && s.index == common.index).unwrap()));
    }

    #[test]
    fn a_guide_code_comes_back_with_fresh_ids() {
        let s = step_with_tasks(Game::Poe2, 2);
        let mut book = GuideBook::default();
        let e = edit_rows(s.step, None, &RowOp::Add("Mine".into())).unwrap();
        let e = edit_note(Some(&e), "Note “quoted”").unwrap();
        let g = book.add(Game::Poe2, "Speedrun", BTreeMap::from([(step_key(Game::Poe2, &s), e.clone())])).unwrap().clone();
        let code = encode(&g);
        assert!(is_code(&code) && code.bytes().all(|c| c.is_ascii_graphic()));
        assert!(!code.contains("home") && !code.contains("character"));
        let (name, areas) = decode(&format!("  {code}\n"), Game::Poe2).unwrap();
        assert_eq!(name, "Speedrun");
        let back = &areas[&step_key(Game::Poe2, &s)];
        assert_eq!(back.note, e.note);
        let (Some(Row::Custom { id: a, text: ta }), Some(Row::Custom { id: b, text: tb })) = (e.rows.as_ref().unwrap().last(), back.rows.as_ref().unwrap().last()) else { panic!() };
        assert_eq!(ta, tb);
        assert_ne!(a, b, "an imported objective gets an id of its own");
        // Imported twice: two guides, two names, two ids.
        let one = book.add(Game::Poe2, &name, areas.clone()).unwrap().clone();
        assert_eq!(one.name, "Speedrun (2)");
        assert_ne!(one.id, g.id);
        assert_eq!(book.selected(Game::Poe2).map(|g| g.id.clone()), Some(one.id.clone()));
        assert!(book.selected(Game::Poe1).is_none());
    }

    #[test]
    fn anything_else_is_refused_before_it_is_kept() {
        let pack = |v: serde_json::Value| format!("sextant-guide:1:{}", URL_SAFE_NO_PAD.encode(v.to_string()));
        let area = json!({"note": "x"});
        let many: serde_json::Map<String, serde_json::Value> = (0..=MAX_AREAS).map(|i| (format!("1/a/{i}"), area.clone())).collect();
        let rows: Vec<serde_json::Value> = (0..=MAX_ROWS).map(|_| json!({"kind": "custom", "id": "x", "text": "t"})).collect();
        for bad in [
            String::new(),
            "hello".into(),
            "sextant-guide:1".into(),
            "sextant-guide:2:e30".into(),
            "sextant-guide:1:***".into(),
            pack(json!([])),
            pack(json!({"game": "poe3", "name": "x", "areas": {"1/a/0": area}})),
            pack(json!({"game": "poe1", "name": "x", "areas": {"1/a/0": area}})),
            pack(json!({"game": "poe2", "name": "x", "areas": {}})),
            pack(json!({"game": "poe2", "name": "x", "areas": {"../../etc": area}})),
            pack(json!({"game": "poe2", "name": "x", "areas": many})),
            pack(json!({"game": "poe2", "name": "x", "areas": {"1/a/0": {"rows": rows}}})),
            pack(json!({"game": "poe2", "name": "x", "areas": {"1/a/0": {"rows": [{"kind": "script"}]}}})),
            format!("sextant-guide:1:{}", "A".repeat(MAX_CODE)),
        ] {
            let e = decode(&bad, Game::Poe2).expect_err(&bad.chars().take(80).collect::<String>());
            assert!(!e.is_empty());
        }
        let wrong_game = decode(&pack(json!({"game": "poe1", "name": "x", "areas": {"1/a/0": area}})), Game::Poe2).unwrap_err();
        assert!(wrong_game.contains("Path of Exile"), "{wrong_game}");
        let (name, areas) = decode(&pack(json!({"game": "poe2", "name": format!("a\u{7}{}", "n".repeat(500)), "areas": {"1/a/0": {"note": "x".repeat(5000)}}})), Game::Poe2).unwrap();
        assert_eq!(name.chars().count(), MAX_NAME);
        assert_eq!(areas["1/a/0"].note.chars().count(), MAX_NOTE);
        // Areas the route does not have are kept only as many as the route has areas.
        let route_len: usize = sextant_log::route(Game::Poe2).iter().map(|a| a.steps.len()).sum();
        let unknown: serde_json::Map<String, serde_json::Value> = (0..MAX_AREAS).map(|i| (format!("1/nowhere{i}/0"), area.clone())).collect();
        let (_, areas) = decode(&pack(json!({"game": "poe2", "name": "x", "areas": unknown})), Game::Poe2).unwrap();
        assert_eq!(areas.len(), route_len.min(MAX_AREAS));
    }

    #[test]
    fn the_reward_filter_never_hides_the_route() {
        let all: Vec<&Reward> = sextant_log::quests().iter().flat_map(|q| q.offers.iter()).flat_map(|o| o.quest.iter().chain(o.vendor.iter())).collect();
        let hide_all: Vec<String> = REWARD_FILTERS.iter().map(|(id, _)| (*id).to_owned()).collect();
        let quest_item = all.iter().find(|r| reward_kind(r) == RewardKind::Quest).expect("a quest item reward");
        assert!(reward_shown(quest_item, false, &hide_all) && reward_shown(quest_item, true, &hide_all), "books of skill and quest items stay");
        let gem = all.iter().find(|r| reward_kind(r) == RewardKind::Gem).unwrap();
        assert!(reward_shown(gem, false, &[]), "everything is shown by default");
        assert!(!reward_shown(gem, false, &["gem".into()]));
        assert!(!reward_shown(gem, true, &["vendor".into()]) && reward_shown(gem, false, &["vendor".into()]));
        for kind in [RewardKind::Flask, RewardKind::Gear, RewardKind::Other] {
            assert!(all.iter().any(|r| reward_kind(r) == kind), "{kind:?} occurs in the data");
        }
    }

    #[test]
    fn the_book_keeps_guides_and_choices_apart_per_game() {
        let mut book = GuideBook::default();
        let a = book.add(Game::Poe1, "", BTreeMap::new()).unwrap().id.clone();
        assert_eq!(book.guides[0].name, "My guide");
        book.select(Game::Poe2, Some(&a));
        assert!(book.selected(Game::Poe2).is_none(), "a guide of one game is never shown for the other");
        assert_eq!(book.selected(Game::Poe1).unwrap().id, a);
        let text = serde_json::to_string(&book).unwrap();
        let back: GuideBook = serde_json::from_str(&text).unwrap();
        assert_eq!(back, book);
        assert!(serde_json::from_str::<GuideBook>("{}").unwrap().guides.is_empty(), "no file is no guides");
        book.remove(&a);
        assert!(book.selected(Game::Poe1).is_none() && book.selected.is_empty());
        for _ in 0..MAX_GUIDES {
            book.add(Game::Poe1, "g", BTreeMap::new());
        }
        assert!(book.add(Game::Poe1, "g", BTreeMap::new()).is_none());
    }
}
