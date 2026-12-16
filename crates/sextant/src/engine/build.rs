//! The Build tab: importing (links, codes, files, the account's own characters, the game's
//! BuildPlanner folder), the per-game library, popular builds and the in-game planner export.
//! A build belongs to the game it was made for; each game keeps its own active build.

use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sextant_core::Game;
use sextant_core::build::{Build, BuildFileExport, BuildItem, BuildSource, CharacterEntry, Gem, SkillGroup, ascendancy_name};
use sextant_core::modref::ModTable;
use sextant_core::tree::PassiveTree;
use sextant_net::NetError;
use sextant_net::builds::{BuildFetcher, CharacterImporter, LeagueMeta, MetaBuilds, PlannerBuildFile, PlannerDir, find_build_planner_dirs_for_user, ninja_builds_url, planner_build_files, write_build_file_with};
use sextant_net::secrets::Secret;
use sextant_net::treedata::TreeClient;

use super::price::{Done, spawn};
use super::reference::Reference;
use super::{Engine, Msg};
use crate::bus::{BuildCmd, DuplicateChoice};
use crate::config::Config;
use crate::ui::model::*;

const META_ROWS: usize = 12;
/// Removed builds kept for "undo", newest last.
const TRASH_MAX: usize = 10;

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stored {
    pub id: u64,
    pub build: Build,
    /// What the user pasted, when it was a link; `character:<name>` for an imported character.
    #[serde(default)]
    pub origin: String,
    /// The user's own name for the build, when they gave it one.
    #[serde(default)]
    pub title: Option<String>,
    /// The folder the user filed it under.
    #[serde(default)]
    pub folder: String,
    /// When it was imported or last updated, in Unix seconds.
    #[serde(default)]
    pub added: u64,
    /// The `.build` file the last export wrote, with the [`Build::fingerprint`] of what it held:
    /// the next export may replace that file while it is unchanged.
    #[serde(default)]
    pub exported: Option<(PathBuf, String)>,
    /// The [`READER`] that made `build` out of its source.
    #[serde(default)]
    pub reader: u32,
}

/// Raised whenever Sextant reads something of a build differently: what is saved is the build as
/// it was read, so the ones an older version read are read again from their source.
///
/// 1: rolls, catalysts and versions of items as Path of Building counts them, Path of Exile 2's
/// third weapon set and passives with options, modifiers of characters from the official site.
const READER: u32 = 1;

impl Stored {
    /// Why this build may show less than its source says, when it does: a character from the
    /// official site is saved without its source, so it can only be imported again.
    fn outdated(&self) -> Option<&'static str> {
        (self.reader < READER && self.build.source_text().is_none())
            .then_some("Imported by an older version of Sextant, which missed the modifiers of its items. Import the character again to see them.")
    }

    pub fn name(&self) -> String {
        match self.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => t.to_owned(),
            None if self.build.name.trim().is_empty() => class_line(&self.build),
            None => self.build.name.clone(),
        }
    }
}

/// A removed build and where it was, so it can be put back.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trashed {
    pub index: usize,
    pub stored: Stored,
    pub was_active: bool,
}

/// Every saved build and which one each game is using.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Library {
    pub builds: Vec<Stored>,
    /// Active build id for Path of Exile, Path of Exile 2.
    #[serde(default)]
    pub active: [Option<u64>; 2],
    /// Builds removed lately, newest last.
    #[serde(default)]
    pub trash: Vec<Trashed>,
    /// The highest id ever given, so a removed build's id (and what is kept under it, like its
    /// map profile) never passes to a new one.
    #[serde(default)]
    pub last_id: u64,
}

impl Library {
    fn path() -> PathBuf {
        Config::state_dir().join("builds.json")
    }

    pub fn load() -> Library {
        let mut library: Library = crate::store::load(&Self::path(), "Build library");
        library.read_again();
        library
    }

    /// Brings the builds an older version read up to date (see [`READER`]).
    fn read_again(&mut self) {
        for stored in self.builds.iter_mut().chain(self.trash.iter_mut().map(|t| &mut t.stored)).filter(|s| s.reader < READER) {
            if let Some(build) = stored.build.read_again() {
                stored.build = build;
                stored.reader = READER;
            }
        }
    }

    fn store(&self) -> std::io::Result<()> {
        crate::store::save(&Self::path(), self, false)
    }

    pub fn active(&self, game: Game) -> Option<&Stored> {
        let id = self.active[game as usize]?;
        self.builds.iter().find(|b| b.id == id && b.build.game == game)
    }

    pub fn get(&self, id: u64) -> Option<&Stored> {
        self.builds.iter().find(|b| b.id == id)
    }

    fn next_id(&self) -> u64 {
        self.builds.iter().map(|b| b.id).chain(self.trash.iter().map(|t| t.stored.id)).max().unwrap_or(0).max(self.last_id) + 1
    }

    /// The saved build an import equals: the same content ([`Build::fingerprint`]), or the
    /// same link or character imported again. The flag says the content is the same.
    pub fn matching(&self, build: &Build, origin: &str) -> Option<(u64, bool)> {
        let print = build.fingerprint();
        let game = build.game;
        if let Some(b) = self.builds.iter().find(|b| b.build.game == game && b.build.fingerprint() == print) {
            return Some((b.id, true));
        }
        let same_place = |b: &&Stored| b.build.game == game && ((!origin.is_empty() && b.origin == origin) || (build.link.is_some() && b.build.link == build.link));
        self.builds.iter().find(same_place).map(|b| (b.id, false))
    }

    /// Adds a build at the top of the list and makes it its game's active one. Nothing is
    /// replaced or dropped to make room: see [`Library::matching`] and [`Library::replace`].
    pub fn add(&mut self, build: Build, origin: String) -> u64 {
        let game = build.game;
        let id = self.next_id();
        self.last_id = id;
        self.builds.insert(0, Stored { id, build, origin, title: None, folder: String::new(), added: now(), exported: None, reader: READER });
        self.active[game as usize] = Some(id);
        id
    }

    /// Puts a newer copy in a saved build's place; its id, position, name and folder stay.
    pub fn replace(&mut self, id: u64, build: Build, origin: String) -> bool {
        let Some(b) = self.builds.iter_mut().find(|b| b.id == id && b.build.game == build.game) else { return false };
        if !origin.is_empty() {
            b.origin = origin;
        }
        b.build = build;
        b.added = now();
        b.reader = READER;
        true
    }

    /// Removes a build; it can be put back with [`Library::restore`].
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(index) = self.builds.iter().position(|b| b.id == id) else { return false };
        let stored = self.builds.remove(index);
        let was_active = self.active.contains(&Some(id));
        for a in &mut self.active {
            if *a == Some(id) {
                *a = None;
            }
        }
        self.trash.push(Trashed { index, stored, was_active });
        if self.trash.len() > TRASH_MAX {
            self.trash.remove(0);
        }
        true
    }

    /// Puts back the build removed last, where it was.
    pub fn restore(&mut self) -> Option<u64> {
        let t = self.trash.pop()?;
        let (id, game) = (t.stored.id, t.stored.build.game);
        self.builds.insert(t.index.min(self.builds.len()), t.stored);
        if t.was_active && self.active[game as usize].is_none() {
            self.active[game as usize] = Some(id);
        }
        Some(id)
    }

    pub fn rename(&mut self, id: u64, name: &str) -> bool {
        let Some(b) = self.builds.iter_mut().find(|b| b.id == id) else { return false };
        let name = name.trim();
        // The build's own name again is no name of the user's.
        b.title = (!name.is_empty() && name != b.build.name.trim()).then(|| name.to_owned());
        true
    }

    /// Files a build under a folder. A folder of the same name in other letter case is the
    /// same folder and keeps its spelling.
    pub fn set_folder(&mut self, id: u64, folder: &str) -> bool {
        let Some(game) = self.get(id).map(|b| b.build.game) else { return false };
        let folder = folder.trim();
        let same = |f: &str| f.to_lowercase() == folder.to_lowercase();
        let folder = self.builds.iter().find(|b| b.id != id && b.build.game == game && same(&b.folder)).map_or_else(|| folder.to_owned(), |b| b.folder.clone());
        let Some(b) = self.builds.iter_mut().find(|b| b.id == id) else { return false };
        b.folder = folder;
        true
    }

    /// Moves a build one place up or down among the builds of its game, or with `in_folder`
    /// among those of its folder: swapped with one the user cannot see, it would not move.
    pub fn move_by(&mut self, id: u64, by: i32, in_folder: bool) -> bool {
        let Some(at) = self.builds.iter().position(|b| b.id == id) else { return false };
        let (game, folder) = (self.builds[at].build.game, self.builds[at].folder.clone());
        let near = |b: &Stored| b.build.game == game && (!in_folder || b.folder == folder);
        let other = if by < 0 { self.builds[..at].iter().rposition(near) } else { self.builds[at + 1..].iter().position(near).map(|i| at + 1 + i) };
        match other {
            Some(other) => {
                self.builds.swap(at, other);
                true
            }
            None => false,
        }
    }

    /// Folders in use for a game, sorted.
    pub fn folders(&self, game: Game) -> Vec<String> {
        let mut out: Vec<String> = self.builds.iter().filter(|b| b.build.game == game && !b.folder.is_empty()).map(|b| b.folder.clone()).collect();
        out.sort_by_key(|f| f.to_lowercase());
        out.dedup_by(|a, b| a.to_lowercase() == b.to_lowercase());
        out
    }
}

/// An import waiting for "update existing" or "keep both".
pub struct Pending {
    pub build: Box<Build>,
    pub origin: String,
    pub existing: u64,
}

/// The account's characters of one game, as last listed.
#[derive(Default)]
pub struct Characters {
    pub loading: bool,
    pub rows: Vec<CharacterEntry>,
    pub error: String,
}

/// What background work on builds brings back.
pub enum Job {
    Refreshed { id: u64, result: Result<Box<Build>, String> },
    Characters { game: Game, result: Result<Vec<CharacterEntry>, String> },
    Planner { dirs: Vec<PlannerDir>, files: Vec<PlannerBuildFile> },
    /// What was written, and for which saved build: `(id, file, fingerprint)`.
    Exported(ExportView, Option<(u64, PathBuf, String)>),
}

/// What the Build tab keeps besides the library.
#[derive(Default)]
pub struct BuildState {
    pub library: Library,
    /// Gear set, tree stage, skill set and configuration set chosen by hand, per game. `None`
    /// follows the character's level, then the author's choice.
    pub set: [Option<usize>; 2],
    pub spec: [Option<usize>; 2],
    pub skill_set: [Option<usize>; 2],
    pub config_set: [Option<usize>; 2],
    /// The tree stage the viewer compares with.
    pub compare: [Option<usize>; 2],
    pub meta: [Option<(Vec<MetaRow>, String)>; 2],
    /// The league the popular builds were read for: another league's are read again.
    pub meta_league: [String; 2],
    pub meta_loading: [bool; 2],
    pub importing: bool,
    pub error: String,
    pub export_note: String,
    pub notice: String,
    pub pending: Option<Pending>,
    pub characters: [Option<Characters>; 2],
    pub planner: Option<(Vec<PlannerDir>, Vec<PlannerBuildFile>)>,
    pub planner_loading: bool,
    pub export: Option<ExportView>,
    pub exporting: bool,
    /// Build id being checked for an update, and what the last check of each said.
    pub refreshing: Option<u64>,
    pub refresh_notes: Vec<(u64, String, bool)>,
    /// The character level the views were last drawn for.
    pub level_seen: [Option<u32>; 2],
    /// Counts changes to the active build or what of it is shown, for the tree viewer's cache.
    pub revision: u64,
}

/// Which parts of a build to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub set: Option<usize>,
    pub skill_set: Option<usize>,
    pub spec: Option<usize>,
    pub config_set: Option<usize>,
    /// The character's level, when known.
    pub level: Option<u32>,
}

fn host_label(link: &str) -> Option<&'static str> {
    [("pobb.in", "pobb.in"), ("poe.ninja", "poe.ninja"), ("maxroll.gg", "Maxroll"), ("pastebin.com", "Pastebin"), ("pastebinp.com", "pastebinp.com"), ("pob.codes", "pob.codes"), ("rentry.co", "Rentry"), ("poedb.tw", "PoEDB")]
        .into_iter()
        .find(|(host, _)| link.contains(host))
        .map(|(_, label)| label)
}

fn source_label(b: &Build) -> &'static str {
    let link = b.link.as_deref().unwrap_or("");
    match b.source {
        BuildSource::SolvedExile => "Solved Exile",
        BuildSource::BuildFile => ".build file",
        BuildSource::PathOfBuilding => host_label(link).unwrap_or("Path of Building"),
    }
}

fn stored_source(s: &Stored) -> String {
    match s.origin.strip_prefix("character:") {
        Some(name) => format!("your character {name}"),
        None => source_label(&s.build).to_owned(),
    }
}

fn class_line(b: &Build) -> String {
    let ascendancy = b.ascendancy.as_deref().map(|a| ascendancy_name(a).unwrap_or(a));
    match (ascendancy, b.class.is_empty()) {
        (Some(a), false) if !a.is_empty() && a != b.class => format!("{} · {a}", b.class),
        (Some(a), true) if !a.is_empty() => a.to_owned(),
        _ => b.class.clone(),
    }
}

fn rarity(item: &BuildItem) -> Rarity {
    if item.unique {
        return Rarity::Unique;
    }
    match item.rarity.to_ascii_lowercase().as_str() {
        "unique" | "relic" => Rarity::Unique,
        "rare" => Rarity::Rare,
        "magic" => Rarity::Magic,
        _ => Rarity::Normal,
    }
}

fn range(r: Option<(u32, u32)>) -> Option<String> {
    let (a, b) = r?;
    Some(if a == b { format!("level {a}") } else if b == 0 || b >= 100 { format!("from level {a}") } else { format!("levels {a}–{b}") })
}

fn pairs(prefix: &str, other: &[(String, String)]) -> Vec<String> {
    other.iter().map(|(k, v)| format!("{prefix}{k}: {v}")).collect()
}

fn item_view(slot: &str, item: &BuildItem) -> BuildItemView {
    let mut mods = item.mods.clone();
    if let Some(n) = item.note.as_deref().filter(|n| !n.trim().is_empty()) {
        mods.push(format!("Note: {}", n.trim()));
    }
    let mut tags = Vec::new();
    if let Some(s) = &item.sockets {
        // The longest run of dashes is the biggest link group.
        let links = s.split(' ').map(|g| g.split('-').count()).max().unwrap_or(0);
        tags.push(if links > 1 { format!("{s} ({links}-link)") } else { s.clone() });
    }
    if let Some(q) = item.quality.filter(|q| *q > 0) {
        tags.push(format!("{q}% quality"));
    }
    if let Some(l) = item.item_level {
        tags.push(format!("item level {l}"));
    }
    if let Some(l) = item.level_req {
        tags.push(format!("requires level {l}"));
    }
    tags.extend(item.influences.iter().cloned());
    if item.corrupted {
        tags.push("corrupted".into());
    }
    if item.active {
        tags.push("in use".into());
    }
    tags.extend(item.facts.iter().map(|(l, v)| format!("{l}: {v}")));
    if !item.runes.is_empty() {
        tags.push(format!("Runes: {}", item.runes.join(", ")));
    }
    let slot = match range(item.level_range) {
        Some(r) => format!("{slot} · {r}"),
        None => slot.to_owned(),
    };
    let mut details = Vec::new();
    if let Some(id) = item.pob_id {
        details.push(format!("Path of Building item ID: {id}"));
    }
    if let (Some(x), y) = (item.slot_x, item.slot_y.unwrap_or(0)) {
        details.push(format!("Inventory column {x}, row {y}"));
    }
    details.extend(pairs("", &item.other));
    // A unique is found by its name; a rare's name says nothing to the market.
    let market = if rarity(item) == Rarity::Unique && !item.name.trim().is_empty() { item.name.clone() } else { String::new() };
    BuildItemView {
        slot,
        name: item.name.clone(),
        base: if item.base == item.name { String::new() } else { item.base.clone() },
        rarity: rarity(item),
        mods,
        tags,
        implicits: item.implicit_count.min(item.mods.len()),
        raw: item.raw.clone().unwrap_or_default(),
        market,
        details,
    }
}

/// Everything numeric the build carries, grouped the way a player asks about it. The
/// configuration is left to the configuration sets when the build has them.
fn stat_groups(b: &Build) -> Vec<(String, Vec<(String, String)>)> {
    let x = &b.extras;
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut choices = Vec::new();
    if let Some(bandit) = &x.bandit {
        choices.push(("Bandits".to_owned(), bandit.clone()));
    }
    if !x.pantheon.is_empty() {
        choices.push(("Pantheon".to_owned(), x.pantheon.join(", ")));
    }
    if !x.spectres.is_empty() {
        choices.push(("Spectres".to_owned(), x.spectres.join(", ")));
    }
    if !x.buffs.is_empty() {
        choices.push(("Counted as active".to_owned(), x.buffs.join(", ")));
    }
    let sets = !x.config_sets.is_empty();
    for (title, rows) in [("Choices", choices), ("Damage by skill", x.skill_dps.clone()), ("Character", x.stats.clone()), ("Minion", x.minion_stats.clone()), ("Assumed in the numbers", if sets { Vec::new() } else { x.config.clone() })] {
        if !rows.is_empty() {
            out.push((title.to_owned(), rows));
        }
    }
    if !sets && !x.custom_mods.is_empty() {
        out.push(("Modifiers the author added by hand".to_owned(), x.custom_mods.iter().map(|m| (m.clone(), String::new())).collect()));
    }
    out
}

/// The set to show: the one chosen by hand, else the one meant for the character's level,
/// else the one the author left active, else the last (builds usually run from levelling to
/// end game). The flag says the level decided, so it is unset where titles that mean the same
/// levels (`Early Maps`, `Endgame`) leave it to the author's choice.
fn pick(chosen: Option<usize>, ranges: &[Option<(u32, u32)>], level: Option<u32>, active: Option<usize>) -> (usize, bool) {
    let len = ranges.len();
    if let Some(i) = chosen.filter(|i| *i < len) {
        return (i, false);
    }
    let active = active.filter(|i| *i < len);
    let Some(i) = level.and_then(|l| level_index(ranges, l)) else { return (active.unwrap_or(len.saturating_sub(1)), false) };
    let alike = |other: &usize| ranges[*other].is_some_and(|(a, b)| Some(b - a) == ranges[i].map(|(a, b)| b - a) && level.is_some_and(|l| a <= l && l <= b));
    match active.filter(alike).filter(|a| *a != i) {
        Some(active) => (active, false),
        None => (i, true),
    }
}

/// The set whose level range holds `level`; the narrowest when several do.
pub fn level_index(ranges: &[Option<(u32, u32)>], level: u32) -> Option<usize> {
    ranges.iter().enumerate().filter_map(|(i, r)| r.filter(|(a, b)| *a <= level && level <= *b).map(|(a, b)| (b - a, i))).min().map(|(_, i)| i)
}

/// The skill set shown, as an index into `extras.skill_sets`, and whether the level chose it.
pub fn skill_set(b: &Build, shown: &Shown) -> (usize, bool) {
    let sets = &b.extras.skill_sets;
    let ranges: Vec<Option<(u32, u32)>> = sets.iter().map(|s| s.level_range).collect();
    pick(shown.skill_set, &ranges, shown.level, sets.iter().position(|s| s.active))
}

/// The gear set shown, and whether the level chose it.
pub fn item_set(b: &Build, shown: &Shown) -> (usize, bool) {
    let ranges: Vec<Option<(u32, u32)>> = b.item_sets.iter().map(|s| s.level_range).collect();
    pick(shown.set, &ranges, shown.level, b.item_sets.iter().position(|s| s.active))
}

/// The tree stage shown, and whether the level chose it.
pub fn tree_spec(b: &Build, shown: &Shown) -> (usize, bool) {
    let ranges: Vec<Option<(u32, u32)>> = b.trees.iter().map(|t| t.level_range).collect();
    pick(shown.spec, &ranges, shown.level, b.trees.iter().position(|t| t.active))
}

fn quality_variant(id: &str) -> String {
    match id {
        "Alternate1" => "Anomalous".into(),
        "Alternate2" => "Divergent".into(),
        "Alternate3" => "Phantasmal".into(),
        other => other.to_owned(),
    }
}

/// What the game calls the gem, as far as its data is at hand: a `.build` file holds only an id, and
/// a Path of Building save may be older than the name. Path of Exile's ids do not tell its
/// transfigured gems apart, so there the author's name stays.
fn gem_name<'a>(gem: &'a Gem, data: Option<&'a ModTable>) -> &'a str {
    gem.id.as_deref().and_then(|id| data?.gem_name(id)).unwrap_or(&gem.name)
}

/// A gem as name, short detail, is a support; and everything else the source says about it.
fn gem_view(x: &Gem, data: Option<&ModTable>) -> ((String, String, bool), Vec<String>) {
    let mut d = match (x.level, x.quality) {
        (Some(l), q) if q > 0 => format!("{l} / {q}"),
        (Some(l), _) => l.to_string(),
        (None, q) if q > 0 => format!("{q}% quality"),
        _ => String::new(),
    };
    let mut extra: Vec<String> = range(x.level_range).into_iter().collect();
    if x.corrupted {
        extra.push("corrupted".into());
    }
    if let Some(m) = &x.minion {
        extra.push(m.clone());
    }
    if let Some(n) = x.skill_part {
        extra.push(format!("part {n}"));
    }
    if let Some(n) = x.stage_count {
        extra.push(format!("{n} {}", if n == 1 { "stage" } else { "stages" }));
    }
    if let Some(n) = x.mine_count {
        extra.push(format!("{n} {}", if n == 1 { "mine" } else { "mines" }));
    }
    if !x.enabled {
        extra.push("switched off".into());
    }
    for e in extra {
        d = if d.is_empty() { e } else { format!("{d} · {e}") };
    }
    let mut name = gem_name(x, data).to_owned();
    if let Some(q) = x.quality_id.as_deref() {
        name = format!("{} {name}", quality_variant(q));
    }
    if let Some(n) = x.count {
        name = format!("{name} ×{n}");
    }
    let mut details = Vec::new();
    if let Some(q) = &x.quality_id {
        let label = quality_variant(q);
        details.push(if label == *q { format!("Quality type: {label}") } else { format!("Quality type: {label} ({q})") });
    }
    if let Some(v) = &x.variant_id {
        details.push(format!("Variant: {v}"));
    }
    if let Some(n) = x.minion_skill {
        details.push(format!("Calculates the minion's skill {n}"));
    }
    if let Some(n) = x.minion_item_set {
        details.push(format!("The minion wears item set {n}"));
    }
    if let Some(id) = &x.skill_id {
        details.push(format!("Skill ID: {id}"));
    }
    if let Some(id) = &x.id {
        details.push(format!("Gem ID: {id}"));
    }
    details.extend(pairs("", &x.other));
    ((name, d, x.support), details)
}

/// `third_set`: the build has a third weapon set, as a Master at Arms can.
fn group_view(g: &SkillGroup, third_set: bool, data: Option<&ModTable>) -> BuildSkillView {
    let first = g.gems.iter().find(|x| !x.support).or(g.gems.first());
    let label = match first {
        Some(gem) if g.label.trim().is_empty() || g.label == gem.name => gem_name(gem, data).to_owned(),
        _ => g.label.clone(),
    };
    let mut detail: Vec<String> = g.slot.clone().into_iter().collect();
    if let Some(src) = g.source.as_deref().filter(|s| g.slot.as_deref() != Some(*s)) {
        detail.push(format!("from {src}"));
    }
    if let Some(sets) = &g.weapon_sets {
        let on: Vec<String> = sets.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| (i + 1).to_string()).collect();
        match on.as_slice() {
            [] => detail.push("in no weapon set".into()),
            [one] => detail.push(format!("weapon set {one}")),
            [a, b] if third_set => detail.push(format!("weapon sets {a} and {b}")),
            _ => {}
        }
    }
    if let Some(n) = g.count {
        detail.push(format!("×{n}"));
    }
    detail.extend(range(g.level_range));
    let mut tags = Vec::new();
    if g.include_in_full_dps {
        tags.push("in full DPS".to_owned());
    }
    if !g.enabled {
        tags.push("switched off".to_owned());
    }
    let mut details = Vec::new();
    let actives: Vec<&Gem> = g.gems.iter().filter(|x| !x.support).collect();
    if let Some(n) = g.main_active_skill {
        // Only worth a line when there is a choice.
        match actives.get(n.saturating_sub(1) as usize) {
            Some(gem) if actives.len() > 1 => tags.push(format!("calculates {}", gem_name(gem, data))),
            Some(_) => {}
            None => details.push(format!("Calculates active skill {n}")),
        }
    }
    if let Some(set) = &g.set {
        details.push(format!("Skill set: {set}"));
    }
    details.extend(pairs("", &g.other));
    let (gems, gem_details): (Vec<_>, Vec<_>) = g.gems.iter().map(|x| gem_view(x, data)).unzip();
    BuildSkillView {
        label,
        detail: detail.join(" · "),
        main: g.main,
        gems,
        notes: g.gems.iter().filter_map(|x| x.note.as_deref().filter(|n| !n.trim().is_empty()).map(|n| format!("{}: {}", gem_name(x, data), n.trim()))).collect(),
        tags,
        gem_details,
        details,
        disabled: !g.enabled,
    }
}

/// The groups of the skill set shown. Sources without sets show every group.
fn shown_groups(b: &Build, set: usize) -> Vec<&SkillGroup> {
    match b.extras.skill_sets.get(set) {
        Some(s) => s.groups.iter().filter_map(|i| b.skill_groups.get(*i)).collect(),
        None => {
            // Older saved builds have no set list: fall back to the author's active groups.
            let any_active = b.skill_groups.iter().any(|g| g.active);
            b.skill_groups.iter().filter(|g| !any_active || g.active).collect()
        }
    }
}

/// The Build tab's picture of one build, showing what its author left active.
pub fn build_view(b: &Build, set: Option<usize>) -> BuildView {
    build_view_with(b, &Shown { set, ..Shown::default() }, None)
}

/// The Build tab's picture of one build. `data` is the game's own, once it is downloaded.
pub fn build_view_with(b: &Build, shown: &Shown, data: Option<&ModTable>) -> BuildView {
    let mut subtitle = vec![class_line(b)];
    if let Some(l) = b.level {
        subtitle.push(format!("level {l}"));
    }
    subtitle.push(format!("from {}", source_label(b)));
    subtitle.retain(|s| !s.is_empty());

    let (skill_set, skills_by_level) = skill_set(b, shown);
    let third_set = b.item_sets.iter().any(|s| s.weapon_set == Some(3) || s.slots.iter().any(|(slot, _)| slot.contains(" Set 3"))) || b.trees.iter().any(|t| t.weapon_sets.iter().any(|(_, set)| *set == 3));
    let mut skills: Vec<BuildSkillView> = shown_groups(b, skill_set).into_iter().filter(|g| !g.gems.is_empty() || !g.label.trim().is_empty()).map(|g| group_view(g, third_set, data)).collect();
    // The main skill first, then the biggest link groups; what is switched off goes last.
    skills.sort_by_key(|k| (k.disabled, !k.main, std::cmp::Reverse(k.gems.len())));

    let (set, set_by_level) = item_set(b, shown);
    let (spec, spec_by_level) = tree_spec(b, shown);
    let mut items: Vec<BuildItemView> = b.item_sets.get(set).map(|s| s.slots.iter().map(|(slot, item)| item_view(slot, item)).collect()).unwrap_or_default();
    // Jewels live in the tree, not in a gear slot; they are still gear to buy. They are the
    // jewels of the tree stage shown.
    if let Some(tree) = b.trees.get(spec) {
        for (n, (_, jewel)) in tree.jewels.iter().enumerate() {
            items.push(item_view(&format!("Tree jewel {}", n + 1), jewel));
        }
    }

    let x = &b.extras;
    let mut source: Vec<(String, String)> = Vec::new();
    if let Some(link) = b.link.as_deref().filter(|l| !l.is_empty()) {
        source.push(("Link".into(), link.to_owned()));
    }
    if let Some(v) = &x.target_version {
        source.push(("Made for game version".into(), v.clone()));
    }
    if let Some(o) = &x.origin {
        for (label, value) in [("Imported into Path of Building from", &o.link), ("Realm", &o.realm), ("League", &o.league), ("Account (hashed by Path of Building)", &o.account_hash), ("Character (hashed by Path of Building)", &o.character_hash)] {
            if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
                source.push((label.to_owned(), v.to_owned()));
            }
        }
    }
    let mut other = x.other.clone();
    for t in &b.trees {
        let title = if t.title.trim().is_empty() { "Passive tree" } else { t.title.as_str() };
        if let Some(url) = &t.url {
            source.push((format!("Official tree link · {title}"), url.clone()));
        }
        other.extend(t.other.iter().map(|(k, v)| (format!("Tree “{title}” · {k}"), v.clone())));
    }
    for s in &b.item_sets {
        other.extend(s.other.iter().map(|(k, v)| (format!("Gear set “{}” · {k}", s.title), v.clone())));
    }

    let mut level_note = String::new();
    if let Some(level) = shown.level {
        let mut what = Vec::new();
        for (on, name) in [(skills_by_level, "skill set"), (set_by_level, "gear set"), (spec_by_level, "tree stage")] {
            if on {
                what.push(name);
            }
        }
        if !what.is_empty() {
            let joined = match what.as_slice() {
                [a] => (*a).to_owned(),
                [a, b] => format!("{a} and {b}"),
                [a, b, c] => format!("{a}, {b} and {c}"),
                _ => what.join(", "),
            };
            level_note = format!("Your character is level {level}: showing the {joined} for that level.");
        }
    }
    let by_hand = shown.set.is_some() || shown.skill_set.is_some() || shown.spec.is_some();
    if by_hand && shown.level.is_some() {
        level_note = "Showing the sets you picked.".into();
    }

    let config_sets: Vec<ConfigSetView> = x.config_sets.iter().map(|c| ConfigSetView { title: c.title.clone(), active: c.active, inputs: c.inputs.clone(), placeholders: c.placeholders.clone(), custom_mods: c.custom_mods.clone() }).collect();
    let config_set = shown.config_set.filter(|i| *i < config_sets.len()).or_else(|| config_sets.iter().position(|c| c.active)).unwrap_or(0);

    BuildView {
        name: if b.name.trim().is_empty() { class_line(b) } else { b.name.clone() },
        subtitle: subtitle.join(" · "),
        author: b.author.clone().unwrap_or_default(),
        link: b.link.clone().unwrap_or_default(),
        summary: b.summary.clone(),
        skills,
        sets: if b.item_sets.len() > 1 { b.item_sets.iter().map(|s| s.title.clone()).collect() } else { Vec::new() },
        set,
        set_details: b
            .item_sets
            .iter()
            .map(|s| {
                let mut d: Vec<String> = range(s.level_range).into_iter().collect();
                if let Some(n) = s.weapon_set {
                    d.push(format!("uses weapon set {n}"));
                }
                if s.active {
                    d.push("the author's choice".into());
                }
                d.join(" · ")
            })
            .collect(),
        items,
        spare: x.spare_items.iter().map(|i| item_view("Unequipped", i)).collect(),
        trees: b
            .trees
            .iter()
            .map(|t| {
                let mut detail = vec![super::tree::nodes_allocated(t)];
                detail.extend(range(t.level_range));
                if let Some(w) = t.weapon_set {
                    detail.push(format!("weapon set {w}"));
                }
                if !t.jewels.is_empty() {
                    detail.push(format!("{} {}", t.jewels.len(), if t.jewels.len() == 1 { "jewel" } else { "jewels" }));
                }
                (if t.title.trim().is_empty() { "Passive tree".to_owned() } else { t.title.clone() }, detail.join(" · "), t.notes.clone())
            })
            .collect(),
        spec,
        notes: b.notes.clone(),
        stats: stat_groups(b),
        skill_sets: if x.skill_sets.len() > 1 {
            x.skill_sets
                .iter()
                .map(|s| {
                    let mut d: Vec<String> = range(s.level_range).into_iter().collect();
                    d.push(format!("{} {}", s.groups.len(), if s.groups.len() == 1 { "skill" } else { "skills" }));
                    if s.active {
                        d.push("the author's choice".into());
                    }
                    (s.title.clone(), d.join(" · "))
                })
                .collect()
        } else {
            Vec::new()
        },
        skill_set,
        config_sets,
        config_set,
        level: shown.level,
        level_note,
        upcoming: shown.level.map(|l| upcoming_gems(b, l, data)).unwrap_or_default(),
        pob_code: b.pob_code().unwrap_or_default().to_owned(),
        can_refresh: b.refresh_source().is_some(),
        source,
        other,
        import_hint: format!("Accepted: {}.", sextant_core::build::SUPPORTED_SOURCES.trim_end_matches('.')),
        ..BuildView::default()
    }
}

/// The level a gem comes into use: its own range, else its group's, else its skill set's.
fn gem_from(b: &Build, group: usize, gem: &Gem) -> Option<u32> {
    let g = b.skill_groups.get(group)?;
    let set = || b.extras.skill_sets.iter().find(|s| s.groups.contains(&group)).and_then(|s| s.level_range);
    gem.level_range.or(g.level_range).or_else(set).map(|r| r.0)
}

/// The build's gems that come into use at this level or in the next two: what to pick up or
/// buy now. The game's own `.build` files say when each gem is used; for Path of Building the
/// levels come from skill sets titled by level (`Level 12`, `Act 3`, `Maps`), and a gem counts
/// as new when no earlier set has it.
pub fn upcoming_gems(b: &Build, level: u32, data: Option<&ModTable>) -> Vec<String> {
    let mut starts: Vec<(u32, &str)> = Vec::new();
    for (i, g) in b.skill_groups.iter().enumerate().filter(|(_, g)| g.enabled) {
        for gem in g.gems.iter().filter(|x| x.enabled) {
            let Some(from) = gem_from(b, i, gem) else { continue };
            let name = gem_name(gem, data);
            match starts.iter_mut().find(|(_, known)| *known == name) {
                Some(entry) => entry.0 = entry.0.min(from),
                None => starts.push((from, name)),
            }
        }
    }
    starts.retain(|(from, _)| *from >= level && *from <= level + 2);
    starts.sort_by_key(|(from, _)| *from);
    let mut out: Vec<String> = starts.into_iter().map(|(from, name)| if from <= level { name.to_owned() } else { format!("{name} (level {from})") }).collect();
    out.truncate(6);
    out
}

/// What an export wrote, for the user to read: never a bare "exported".
pub fn export_view(path: &std::path::Path, export: &BuildFileExport, tree_note: Option<String>) -> ExportView {
    let mut counts = vec![("Passives written".to_owned(), export.passives.to_string()), ("Skills written".to_owned(), export.skills.to_string())];
    for (label, n) in [("Passives left out", export.skipped_passives), ("Skills left out", export.skipped_skills), ("Supports left out", export.skipped_supports)] {
        if n > 0 {
            counts.push((label.to_owned(), n.to_string()));
        }
    }
    let mut omitted = export.omitted.clone();
    omitted.extend(tree_note);
    ExportView { ok: true, headline: format!("Written to {}. The game lists it in its build planner.", path.display()), counts, assumed: export.assumed.clone(), omitted }
}

/// A network error as the user should read it. What the importer explains is shown as it is.
fn net_text(e: &NetError) -> String {
    match e {
        NetError::InvalidInput(m) | NetError::Decode(m) => m.clone(),
        NetError::SessionExpired => "pathofexile.com refused the session. Sign in again under Settings → General.".into(),
        other => other.to_string(),
    }
}

/// Removes the session id from a message, should a library ever echo it.
fn scrub(text: String, session: &Secret) -> String {
    let secret = session.expose();
    if secret.is_empty() || !text.contains(secret) { text } else { text.replace(secret, "(session)") }
}

fn character_line(c: &CharacterEntry) -> String {
    let mut parts = Vec::new();
    if !c.league.is_empty() {
        parts.push(c.league.clone());
    }
    if !c.class.is_empty() {
        parts.push(c.class.clone());
    }
    parts.push(format!("level {}", c.level));
    parts.join(" · ")
}

/// Marks the sets on screen as the active ones, so an export writes what the user is looking at.
pub fn with_shown_active(b: &Build, shown: &Shown) -> Build {
    let mut out = b.clone();
    let (set, _) = item_set(b, shown);
    for (i, s) in out.item_sets.iter_mut().enumerate() {
        s.active = i == set;
    }
    let (spec, _) = tree_spec(b, shown);
    for (i, t) in out.trees.iter_mut().enumerate() {
        t.active = i == spec;
    }
    if !out.extras.skill_sets.is_empty() {
        let (chosen, _) = skill_set(b, shown);
        let groups = out.extras.skill_sets.get(chosen).map(|s| s.groups.clone()).unwrap_or_default();
        for (i, s) in out.extras.skill_sets.iter_mut().enumerate() {
            s.active = i == chosen;
        }
        for (i, g) in out.skill_groups.iter_mut().enumerate() {
            g.active = groups.contains(&i);
        }
    }
    out
}

/// The league whose numbers to show: the one being played (it is the user's own choice, even a
/// private one), else the busiest public softcore challenge league, else the busiest public
/// softcore league, else the busiest public one. A private league (`Name (PL12345)`) is never
/// picked in place of the league being played: between challenge leagues poe.ninja has
/// statistics for nothing but private leagues, and one of a few thousand players is no meta.
fn meta_league<'a>(leagues: &'a [LeagueMeta], playing: &str) -> Option<&'a LeagueMeta> {
    let with = |l: &&LeagueMeta| !l.entries.is_empty();
    let playing = playing.trim();
    if let Some(own) = leagues.iter().filter(with).find(|l| l.league.eq_ignore_ascii_case(playing)) {
        return Some(own);
    }
    let public = || leagues.iter().filter(with).filter(|l| !sextant_net::is_private_league(&l.league));
    public()
        .filter(|l| !l.hardcore && l.category == 0)
        .max_by_key(|l| l.total)
        .or_else(|| public().filter(|l| !l.hardcore).max_by_key(|l| l.total))
        .or_else(|| public().max_by_key(|l| l.total))
}

/// The most played archetypes and the line saying where they come from. When poe.ninja has no
/// statistics for any league that may be shown, the rows are empty and the line says so.
pub fn meta_rows(leagues: &[LeagueMeta], playing: &str) -> Option<(Vec<MetaRow>, String)> {
    if leagues.is_empty() {
        return None;
    }
    let playing = playing.trim();
    let Some(league) = meta_league(leagues, playing) else {
        let which = if playing.is_empty() { "any public league".to_owned() } else { format!("{playing} or any other public league") };
        return Some((Vec::new(), format!("poe.ninja has no build statistics for {which} right now (private leagues are left out).")));
    };
    let rows = league
        .entries
        .iter()
        .take(META_ROWS)
        .map(|e| MetaRow { class: e.class.clone(), skill: e.skill.clone().unwrap_or_default(), share: e.share_percent as f32, trend: e.trend.signum() as i8, url: ninja_builds_url(league, Some(e)) })
        .collect();
    let mut total = league.total.to_string();
    // Thousands separators.
    let mut i = total.len();
    while i > 3 {
        i -= 3;
        total.insert(i, ',');
    }
    let mut note = format!("poe.ninja · {} · {total} {}", league.league, if league.total == 1 { "character" } else { "characters" });
    if !playing.is_empty() && !league.league.eq_ignore_ascii_case(playing) {
        note.push_str(&format!(" (no statistics for {playing})"));
    }
    Some((rows, note))
}

impl Engine {
    pub(super) fn active_build(&self, game: Game) -> Option<&Build> {
        self.builds.library.active(game).map(|s| &s.build)
    }

    /// The character's level as the game log last told it.
    pub(super) fn character_level(&self, game: Game) -> Option<u32> {
        let ctx = self.g(game);
        ctx.level.level().or(ctx.session.summary(None).character_level)
    }

    /// What of the active build is on screen.
    pub(super) fn build_shown(&self, game: Game) -> Shown {
        let i = game as usize;
        let st = &self.builds;
        Shown { set: st.set[i], skill_set: st.skill_set[i], spec: st.spec[i], config_set: st.config_set[i], level: self.character_level(game) }
    }

    fn signed_in_account(&self) -> Option<(String, Secret)> {
        let account = self.cfg.general.account.clone().filter(|a| !a.trim().is_empty())?;
        Some((account, self.session.clone()?))
    }

    fn planner_chosen(&self) -> Vec<PathBuf> {
        self.cfg.builds.planner_dir.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(crate::os::expand_home).into_iter().collect()
    }

    /// The game's own data for the gem names of the active build, when they need it.
    fn gem_data(&mut self, game: Game) -> Option<Arc<Reference>> {
        let ids = |b: &Build| b.skill_groups.iter().any(|g| g.gems.iter().any(|x| x.id.is_some()));
        if game == Game::Poe2 && self.active_build(game).is_some_and(ids) { self.reference(game) } else { None }
    }

    /// The gems the active build starts using at about `level`.
    pub(super) fn upcoming_gems(&self, game: Game, level: u32) -> Vec<String> {
        let data = self.reference_if_loaded(game).map(Reference::table);
        self.active_build(game).map(|b| upcoming_gems(b, level, data)).unwrap_or_default()
    }

    pub(super) fn refresh_build_view(&mut self) {
        // The tree lists shown in the tab come from the same layout the viewer draws.
        self.refresh_tree();
        self.follow_active_build();
        let game = self.active;
        let data = self.gem_data(game);
        let i = game as usize;
        let shown = self.build_shown(game);
        let league = self.league(game);
        let st = &self.builds;
        let mut view = match st.library.active(game) {
            Some(s) => {
                let mut v = build_view_with(&s.build, &shown, data.as_deref().map(Reference::table));
                v.id = s.id;
                v.name = s.name();
                if let Some(name) = s.origin.strip_prefix("character:") {
                    v.source.insert(0, ("Imported from".into(), format!("your character {name} on pathofexile.com")));
                } else if !s.origin.is_empty() && s.build.link.as_deref() != Some(s.origin.as_str()) {
                    v.source.insert(0, ("Pasted as".into(), s.origin.clone()));
                }
                if !s.folder.is_empty() {
                    v.source.push(("Folder".into(), s.folder.clone()));
                }
                v
            }
            None => BuildView { import_hint: format!("Accepted: {}.", sextant_core::build::SUPPORTED_SOURCES.trim_end_matches('.')), ..BuildView::default() },
        };
        let active = st.library.active[i];
        view.library = st
            .library
            .builds
            .iter()
            .filter(|b| b.build.game == game)
            .map(|b| {
                let name = b.name();
                let mut detail = vec![class_line(&b.build), stored_source(b)];
                if b.title.is_some() && !b.build.name.trim().is_empty() {
                    detail.push(format!("“{}”", b.build.name.trim()));
                }
                detail.retain(|d| !d.is_empty() && *d != name);
                let note = st.refresh_notes.iter().find(|(id, _, _)| *id == b.id);
                LibraryRow {
                    id: b.id,
                    name,
                    detail: detail.join(" · "),
                    active: active == Some(b.id),
                    folder: b.folder.clone(),
                    can_refresh: b.build.refresh_source().is_some(),
                    refresh_note: if st.refreshing == Some(b.id) { "Checking for an update…".into() } else { note.map(|n| n.1.as_str()).or(b.outdated()).unwrap_or_default().to_owned() },
                    refresh_failed: note.is_some_and(|n| n.2),
                }
            })
            .collect();
        view.folders = st.library.folders(game);
        view.undo = st.library.trash.last().filter(|t| t.stored.build.game == game).map(|t| t.stored.name());
        view.duplicate = st.pending.as_ref().map(|p| DuplicateView {
            name: if p.build.name.trim().is_empty() { class_line(&p.build) } else { p.build.name.clone() },
            existing: st.library.get(p.existing).map(Stored::name).unwrap_or_default(),
        });
        view.notice = st.notice.clone();
        view.can_characters = self.signed_in_account().is_some();
        view.characters = st.characters[i].as_ref().map(|c| CharactersView { loading: c.loading, rows: c.rows.iter().map(|r| (r.name.clone(), character_line(r))).collect(), error: c.error.clone() });
        if game == Game::Poe2 {
            let prints: Vec<String> = st.library.builds.iter().filter(|b| b.build.game == game).map(|b| b.build.fingerprint()).collect();
            view.planner.loading = st.planner_loading;
            if let Some((dirs, files)) = &st.planner {
                view.planner.dirs = dirs.iter().map(|d| (d.origin.label().to_owned(), d.path.display().to_string(), d.exists)).collect();
                view.planner.files = files
                    .iter()
                    .map(|f| {
                        let file = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        match &f.build {
                            Ok(b) => PlannerFile {
                                path: f.path.display().to_string(),
                                name: if b.name.trim().is_empty() { file.clone() } else { b.name.clone() },
                                detail: [class_line(b), file, f.dir.origin.label().to_owned()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · "),
                                error: String::new(),
                                in_library: prints.contains(&b.fingerprint()),
                            },
                            Err(e) => PlannerFile { path: f.path.display().to_string(), name: file, detail: f.dir.origin.label().to_owned(), error: e.clone(), in_library: false },
                        }
                    })
                    .collect();
            }
        }
        if let Some((rows, note)) = st.meta[i].as_ref().filter(|_| st.meta_league[i] == league) {
            view.meta = rows.clone();
            view.meta_note = note.clone();
        }
        view.progress = if st.importing { "Importing…".into() } else if st.exporting { "Writing the .build file…".into() } else { String::new() };
        view.error = st.error.clone();
        view.can_export = game == Game::Poe2 && !view.name.is_empty();
        view.export_note = st.export_note.clone();
        view.export = st.export.clone();
        if !view.name.is_empty() {
            let (lists, notes) = self.tree_lists(game);
            view.tree_lists = lists;
            view.tree_notes = notes;
        }
        let has_build = !view.name.is_empty();
        self.ui.update_panel(move |s| {
            // With nothing imported there is only the library to show.
            if !has_build {
                s.build_section = crate::ui::panel_tools::BUILD_LIBRARY;
            }
            s.build = view;
        });
        self.refresh_build_gems();
    }

    pub(super) fn build_open(&mut self) {
        self.want_tree();
        self.refresh_build_view();
        self.load_meta();
        if self.active == Game::Poe2 && self.builds.planner.is_none() {
            self.planner_scan();
        }
    }

    /// A level-up moves the sets shown and the "next" lists along.
    pub(super) fn build_level_changed(&mut self, game: Game) {
        let level = self.character_level(game);
        if self.builds.level_seen[game as usize] == level {
            return;
        }
        self.builds.level_seen[game as usize] = level;
        if game == self.active && self.active_build(game).is_some() {
            self.builds.revision += 1;
            self.refresh_build_view();
        }
    }

    pub(super) fn build_cmd(&mut self, cmd: BuildCmd) {
        let game = self.active;
        let i = game as usize;
        match cmd {
            BuildCmd::Duplicate(choice) => return self.build_duplicate(choice),
            BuildCmd::Rename { id, name } => {
                self.builds.library.rename(id, &name);
                // The tree viewer's title names the build.
                self.builds.revision += 1;
                self.save_library();
            }
            BuildCmd::Folder { id, folder } => {
                self.builds.library.set_folder(id, &folder);
                self.save_library();
            }
            BuildCmd::Move { id, by, in_folder } => {
                if self.builds.library.move_by(id, by, in_folder) {
                    self.save_library();
                }
            }
            BuildCmd::Restore => {
                if let Some(id) = self.builds.library.restore() {
                    let name = self.builds.library.get(id).map(Stored::name).unwrap_or_default();
                    self.builds.notice = format!("Restored “{name}” to your builds.");
                    self.builds.revision += 1;
                    self.save_library();
                }
            }
            BuildCmd::Refresh(id) => return self.build_refresh(id),
            BuildCmd::SkillSet(n) => {
                self.builds.skill_set[i] = Some(n);
                self.builds.revision += 1;
            }
            BuildCmd::ConfigSet(n) => self.builds.config_set[i] = Some(n),
            BuildCmd::FollowLevel => {
                self.builds.set[i] = None;
                self.builds.spec[i] = None;
                self.builds.skill_set[i] = None;
                self.builds.revision += 1;
            }
            BuildCmd::Characters => return self.build_characters(),
            BuildCmd::CharactersClose => self.builds.characters[i] = None,
            BuildCmd::ImportCharacter(name) => return self.build_import_character(name),
            BuildCmd::PlannerScan => return self.planner_scan(),
            BuildCmd::TreeCompare(other) => {
                self.builds.compare[i] = other;
                self.builds.revision += 1;
                return self.refresh_tree();
            }
            BuildCmd::TreeFocus(node) => {
                self.tree_open();
                return self.ui.update_tree(move |s| s.focus_node(node));
            }
        }
        self.refresh_build_view();
    }

    fn save_library(&mut self) {
        if let Err(e) = self.builds.library.store() {
            self.builds.error = format!("Could not save the build library: {e}");
            crate::status::error("builds.save", "Build library", format!("The build library could not be saved: {e}"), "Check that Sextant's data folder is writable.");
        } else {
            crate::status::clear("builds.save");
        }
    }

    fn load_meta(&mut self) {
        let game = self.active;
        let i = game as usize;
        let league = self.league(game);
        if (self.builds.meta[i].is_some() && self.builds.meta_league[i] == league) || self.builds.meta_loading[i] {
            return;
        }
        self.builds.meta_loading[i] = true;
        let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
        spawn("meta", move || {
            let result = MetaBuilds::new(&cfg).and_then(|m| m.leagues_cached(&cache, game)).map(|(leagues, _)| meta_rows(&leagues, &league)).map_err(|e| e.to_string());
            bus.post(Msg::Done(Done::Meta { game, league, result }));
        });
    }

    pub(super) fn on_meta(&mut self, game: Game, league: String, result: Result<Option<(Vec<MetaRow>, String)>, String>) {
        let i = game as usize;
        self.builds.meta_loading[i] = false;
        match result {
            Ok(rows) => {
                crate::status::clear("builds.meta");
                self.builds.meta[i] = Some(rows.unwrap_or_default());
                self.builds.meta_league[i] = league;
            }
            Err(e) => crate::status::warn("builds.meta", "Popular builds", format!("poe.ninja build statistics are unavailable: {e}"), ""),
        }
        if game == self.active {
            self.refresh_build_view();
        }
    }

    fn begin_import(&mut self) -> bool {
        if self.builds.importing {
            return false;
        }
        self.builds.importing = true;
        self.builds.error.clear();
        self.builds.notice.clear();
        self.builds.export_note.clear();
        self.builds.export = None;
        self.builds.pending = None;
        self.refresh_build_view();
        true
    }

    /// Imports a link, a Path of Building code, or a `.build` / PoB XML file on disk.
    pub(super) fn build_import(&mut self, input: String) {
        let input = input.trim().to_owned();
        if input.is_empty() || !self.begin_import() {
            return;
        }
        let (cfg, bus) = (self.net_config(), self.bus.clone());
        spawn("build", move || {
            let result = read_input(&input).and_then(|(text, origin)| {
                let fetcher = BuildFetcher::new(&cfg).map_err(|e| net_text(&e))?;
                fetcher.fetch(&text).map(|b| (Box::new(b), origin)).map_err(|e| net_text(&e))
            });
            bus.post(Msg::Done(Done::Build(result)));
        });
    }

    pub(super) fn on_build(&mut self, result: Result<(Box<Build>, String), String>) {
        self.builds.importing = false;
        match result {
            Ok((build, origin)) => {
                let game = build.game;
                if !self.plays(game) {
                    self.builds.error = format!("That is a {} build, which is turned off under Settings → General.", game.label());
                    return self.refresh_build_view();
                }
                match self.builds.library.matching(&build, &origin) {
                    // The same link or character with other content, or the very same build:
                    // the user says whether the saved one is replaced.
                    Some((existing, _)) => {
                        self.builds.pending = Some(Pending { build, origin, existing });
                        if game == self.active {
                            self.ui.update_panel(|s| s.build_section = crate::ui::panel_tools::BUILD_LIBRARY);
                        } else {
                            self.toast(format!("That {} build is already saved: open that game's Build tab to choose what to do.", game.label()), Tone::Warn, 6);
                        }
                    }
                    None => self.keep_import(*build, origin, None),
                }
            }
            Err(e) => self.builds.error = e,
        }
        self.refresh_build_view();
    }

    /// Stores an import, as a new build or in place of `replace`, and shows it.
    fn keep_import(&mut self, build: Build, origin: String, replace: Option<u64>) {
        let game = build.game;
        let name = if build.name.trim().is_empty() { class_line(&build) } else { build.name.clone() };
        let i = game as usize;
        match replace {
            Some(id) if self.builds.library.replace(id, build.clone(), origin.clone()) => self.builds.library.active[i] = Some(id),
            _ => {
                let id = self.builds.library.add(build, origin);
                // A library saved by an older version may give out the id of a build removed
                // long ago; its map profile is not this build's.
                self.forget_profile(id);
            }
        }
        (self.builds.set[i], self.builds.spec[i], self.builds.skill_set[i], self.builds.config_set[i], self.builds.compare[i]) = (None, None, None, None, None);
        self.builds.revision += 1;
        if let Err(e) = self.builds.library.store() {
            self.builds.error = format!("The build is loaded but could not be saved: {e}");
        }
        if game != self.active {
            self.toast(format!("“{name}” is a {} build: it is in that game's Build tab.", game.label()), Tone::Good, 6);
        } else {
            self.ui.update_panel(|s| s.build_section = 0);
        }
    }

    fn build_duplicate(&mut self, choice: DuplicateChoice) {
        let Some(p) = self.builds.pending.take() else { return self.refresh_build_view() };
        match choice {
            DuplicateChoice::Update => self.keep_import(*p.build, p.origin, Some(p.existing)),
            DuplicateChoice::KeepBoth => self.keep_import(*p.build, p.origin, None),
            DuplicateChoice::Cancel => {}
        }
        self.refresh_build_view();
    }

    pub(super) fn build_select(&mut self, id: u64) {
        let game = self.active;
        let i = game as usize;
        if self.builds.library.builds.iter().any(|b| b.id == id && b.build.game == game) {
            self.builds.library.active[i] = Some(id);
            (self.builds.set[i], self.builds.spec[i], self.builds.skill_set[i], self.builds.config_set[i], self.builds.compare[i]) = (None, None, None, None, None);
            self.builds.export_note.clear();
            self.builds.export = None;
            self.builds.revision += 1;
            self.save_library();
        }
        self.refresh_build_view();
    }

    /// Removes a build. It stays in the library file's trash until ten more have been removed,
    /// and the Build tab offers to put it back.
    pub(super) fn build_delete(&mut self, id: u64) {
        let name = self.builds.library.get(id).map(Stored::name);
        if self.builds.library.remove(id) {
            self.builds.notice = format!("Removed “{}”.", name.unwrap_or_default());
            self.builds.refresh_notes.retain(|n| n.0 != id);
            self.builds.revision += 1;
            self.save_library();
        }
        self.refresh_build_view();
    }

    pub(super) fn build_set(&mut self, set: usize) {
        self.builds.set[self.active as usize] = Some(set);
        self.builds.revision += 1;
        self.refresh_build_view();
    }

    /// Downloads a build again from the link it came from and says whether anything changed.
    fn build_refresh(&mut self, id: u64) {
        let Some(stored) = self.builds.library.get(id).cloned() else { return };
        if self.builds.refreshing.is_some() {
            return;
        }
        self.builds.refreshing = Some(id);
        self.builds.refresh_notes.retain(|n| n.0 != id);
        self.refresh_build_view();
        let (cfg, bus) = (self.net_config(), self.bus.clone());
        spawn("build-refresh", move || {
            let result = BuildFetcher::new(&cfg).and_then(|f| f.refresh(&stored.build)).map(Box::new).map_err(|e| net_text(&e));
            bus.post(Msg::Done(Done::BuildJob(Job::Refreshed { id, result })));
        });
    }

    pub(super) fn on_build_job(&mut self, job: Job) {
        match job {
            Job::Refreshed { id, result } => {
                self.builds.refreshing = None;
                let note = match (result, self.builds.library.get(id).map(|s| s.build.fingerprint())) {
                    (_, None) => None,
                    (Err(e), _) => Some((format!("Could not check for an update: {e}"), true)),
                    (Ok(new), Some(old)) if new.fingerprint() == old => Some(("Up to date: the link still gives this build.".to_owned(), false)),
                    (Ok(new), Some(_)) => {
                        let origin = String::new();
                        self.builds.library.replace(id, *new, origin);
                        self.builds.revision += 1;
                        self.save_library();
                        Some(("Updated from its link.".to_owned(), false))
                    }
                };
                if let Some((text, failed)) = note {
                    self.builds.refresh_notes.push((id, text, failed));
                }
            }
            Job::Characters { game, result } => {
                let entry = self.builds.characters[game as usize].get_or_insert_with(Characters::default);
                entry.loading = false;
                match result {
                    Ok(mut rows) => {
                        // The league being played first, then the highest level.
                        let league = self.league(game);
                        rows.sort_by_key(|c| (!c.league.eq_ignore_ascii_case(&league), std::cmp::Reverse(c.level)));
                        let entry = self.builds.characters[game as usize].get_or_insert_with(Characters::default);
                        entry.error = if rows.is_empty() { format!("This account has no {} characters.", game.label()) } else { String::new() };
                        entry.rows = rows;
                    }
                    Err(e) => entry.error = e,
                }
            }
            Job::Planner { dirs, files } => {
                self.builds.planner_loading = false;
                let broken = files.iter().filter(|f| f.build.is_err()).count();
                if broken > 0 {
                    crate::status::warn("builds.planner", "Build planner folder", format!("{broken} .build {} in the game's BuildPlanner folder could not be read.", if broken == 1 { "file" } else { "files" }), "They are listed with the reason in the Build tab's library.");
                } else {
                    crate::status::clear("builds.planner");
                }
                self.builds.planner = Some((dirs, files));
            }
            Job::Exported(view, written) => {
                self.builds.exporting = false;
                if let Some((id, path, print)) = written
                    && let Some(b) = self.builds.library.builds.iter_mut().find(|b| b.id == id)
                {
                    b.exported = Some((path, print));
                    self.save_library();
                }
                if view.ok {
                    // The new file belongs in the list of the game's builds.
                    self.builds.export = Some(view);
                    return self.planner_scan();
                }
                self.builds.export = Some(view);
            }
        }
        self.refresh_build_view();
    }

    /// Lists the signed-in account's characters of the active game.
    fn build_characters(&mut self) {
        let game = self.active;
        let i = game as usize;
        let Some((_, session)) = self.signed_in_account() else {
            self.builds.characters[i] = Some(Characters { error: "Sign in under Settings → General (account name and POESESSID) to import your own characters.".into(), ..Characters::default() });
            return self.refresh_build_view();
        };
        if self.builds.characters[i].as_ref().is_some_and(|c| c.loading) {
            return;
        }
        self.builds.characters[i] = Some(Characters { loading: true, ..Characters::default() });
        self.refresh_build_view();
        let (cfg, bus) = (self.net_config(), self.bus.clone());
        spawn("characters", move || {
            let result = CharacterImporter::new(&cfg, session.clone()).and_then(|c| c.characters(game)).map_err(|e| scrub(net_text(&e), &session));
            bus.post(Msg::Done(Done::BuildJob(Job::Characters { game, result })));
        });
    }

    /// Imports one of the account's characters: its gear and gems, passives and jewels.
    fn build_import_character(&mut self, name: String) {
        let game = self.active;
        let Some((account, session)) = self.signed_in_account() else { return self.build_characters() };
        if !self.begin_import() {
            return;
        }
        let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
        let loaded = self.loaded_tree(game, "");
        spawn("character", move || {
            // The current tree tells which class an ascendancy belongs to and which socket a jewel is in.
            let tree = loaded.map(Ok).unwrap_or_else(|| TreeClient::new(&cfg).and_then(|c| c.fetch(game, None, &cache)).map(|(t, _)| Arc::new(t)));
            let result = match tree {
                Err(e) => Err(format!("The passive tree is needed to read the character's class and place its jewels, and could not be loaded: {}", net_text(&e))),
                Ok(tree) => CharacterImporter::new(&cfg, session.clone())
                    .and_then(|c| c.import(game, &account, &name, Some(&tree)))
                    .map(|b| (Box::new(b), format!("character:{name}")))
                    .map_err(|e| scrub(net_text(&e), &session)),
            };
            bus.post(Msg::Done(Done::Build(result)));
        });
    }

    /// Looks through the game's BuildPlanner folders (Path of Exile 2 only).
    fn planner_scan(&mut self) {
        if self.builds.planner_loading {
            return;
        }
        self.builds.planner_loading = true;
        let (chosen, bus) = (self.planner_chosen(), self.bus.clone());
        spawn("planner", move || {
            let dirs = find_build_planner_dirs_for_user(&chosen);
            let files = planner_build_files(&dirs);
            bus.post(Msg::Done(Done::BuildJob(Job::Planner { dirs, files })));
        });
        self.refresh_build_view();
    }

    /// Writes the active Path of Exile 2 build, with the sets on screen, where the game's
    /// build planner looks for it, and reports what was written, assumed and left out.
    pub(super) fn build_export(&mut self) {
        let fail = |headline: String| ExportView { ok: false, headline, ..ExportView::default() };
        let game = Game::Poe2;
        let Some(stored) = self.builds.library.active(game).filter(|_| self.active == game) else {
            self.builds.export = Some(fail("There is no Path of Exile 2 build to send.".into()));
            return self.refresh_build_view();
        };
        if self.builds.exporting {
            return;
        }
        let (id, earlier, name) = (stored.id, stored.exported.clone(), stored.name());
        let shown = self.build_shown(game);
        let mut build = with_shown_active(&stored.build, &shown);
        // The game lists the build, and the file is named, by what the user calls it.
        build.name = name;
        let version = build.trees.iter().find(|t| t.active).or(build.trees.last()).map(|t| t.version.clone()).unwrap_or_default();
        let loaded = self.loaded_tree(game, &version);
        let (chosen, cfg, cache, bus) = (self.planner_chosen(), self.net_config(), self.cache.clone(), self.bus.clone());
        self.builds.exporting = true;
        self.builds.export = None;
        self.builds.export_note.clear();
        self.refresh_build_view();
        spawn("build-export", move || {
            let dirs = find_build_planner_dirs_for_user(&chosen);
            // A folder that exists wins; a chosen one is created when only its last part is missing.
            let Some(dir) = dirs.iter().find(|d| d.exists).or(dirs.first()) else {
                let location = if cfg!(windows) {
                    "Documents\\My Games\\Path of Exile 2\\BuildPlanner"
                } else {
                    "Documents/My Games/Path of Exile 2/BuildPlanner inside the game's Wine or Proton prefix"
                };
                let view = fail(format!("Sextant could not find the game's BuildPlanner folder ({location}). Set the folder under Settings → Widgets → Builds."));
                return bus.post(Msg::Done(Done::BuildJob(Job::Exported(view, None))));
            };
            // Passives of a Path of Building build can only be written with the tree's ids.
            let wanted = Some(version.as_str()).filter(|v| !v.trim().is_empty());
            let tree: Result<Arc<PassiveTree>, String> = loaded.map(Ok).unwrap_or_else(|| TreeClient::new(&cfg).and_then(|c| c.fetch(game, wanted, &cache)).map(|(t, _)| Arc::new(t)).map_err(|e| net_text(&e)));
            let tree_note = tree.as_ref().err().map(|e| format!("The passive tree data could not be loaded ({e}), so passives that need it were not written."));
            let earlier = earlier.as_ref().map(|(path, print)| (path.as_path(), print.as_str()));
            let (view, written) = match write_build_file_with(&dir.path, &build, tree.as_ref().ok().map(Arc::as_ref), earlier) {
                Ok((path, export)) => {
                    let print = sextant_core::build::parse_build_file(&export.json).map(|b| b.fingerprint()).ok();
                    (export_view(&path, &export, tree_note), print.map(|p| (id, path, p)))
                }
                Err(e) => (fail(format!("Nothing was written to {}: {e}", dir.path.display())), None),
            };
            bus.post(Msg::Done(Done::BuildJob(Job::Exported(view, written))));
        });
    }

    pub(super) fn tools_open(&mut self) {
        self.refresh_tools_view();
    }

    pub(super) fn refresh_tools_view(&mut self) {
        let view = self.tools_view();
        self.ui.update_panel(move |s| s.adopt_tools(view));
    }

    /// The guide shows the build's next gems, so a new build redraws it.
    pub(super) fn refresh_build_gems(&mut self) {
        self.refresh_hud();
    }
}

/// Path of Exile's passive points from quests, as `(level, all points by then)`: the levels an
/// act usually ends at, as Path of Building estimates progress (`Build.lua`, `acts`). Killing all
/// three bandits gives one more.
const POE1_QUEST_POINTS: &[(u32, u32)] = &[(12, 2), (22, 4), (32, 6), (40, 7), (44, 9), (50, 12), (54, 15), (60, 18), (64, 20), (67, 23)];

/// The same for the six acts of Path of Exile 2 1.0: twelve books of two weapon set passive
/// points each, at the level of the area they are found in (the sheet `permanent-bonuses`).
const POE2_QUEST_POINTS: &[(u32, u32)] = &[(10, 2), (12, 4), (21, 6), (28, 8), (34, 10), (44, 12), (47, 16), (56, 18), (59, 20), (63, 22), (64, 24)];

/// About how many passive points a character of `level` has: one per level after the first, and
/// the quest rewards a campaign usually has given by then. `bandit` is the build's choice in Path
/// of Exile ([`BuildExtras::bandit`](sextant_core::build::BuildExtras::bandit)); a build that names
/// none is taken to kill all three.
pub fn points_at(game: Game, level: u32, bandit: Option<&str>) -> u32 {
    let quests = match game {
        Game::Poe1 => POE1_QUEST_POINTS,
        Game::Poe2 => POE2_QUEST_POINTS,
    };
    let from_quests = quests.iter().rev().find(|(from, _)| *from <= level).map_or(0, |(_, points)| *points);
    let helped = bandit.is_some_and(|b| ["Alira", "Kraityn", "Oak"].iter().any(|name| b.eq_ignore_ascii_case(name)));
    let bandits = u32::from(game == Game::Poe1 && level >= POE1_QUEST_POINTS[1].0 && !helped);
    level.saturating_sub(1) + from_quests + bandits
}

/// The path in a `file://` link (given without that prefix), as file managers copy one: `%20`
/// and the like decoded, `localhost` dropped, and on Windows the `/` before a drive letter.
fn file_url_path(rest: &str, windows: bool) -> String {
    let rest = rest.strip_prefix("localhost").filter(|r| r.starts_with('/')).unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    let path = String::from_utf8_lossy(&out).into_owned();
    let drive = |p: &str| p.len() >= 3 && p.as_bytes()[1].is_ascii_alphabetic() && p.as_bytes()[2] == b':';
    if windows && path.starts_with('/') && drive(&path) {
        return path[1..].to_owned();
    }
    path
}

/// Turns what the user gave into text for the importer: a path to a file is read, anything
/// else is passed on. The second value is the link, when it was one.
fn read_input(input: &str) -> Result<(String, String), String> {
    let decoded = input.strip_prefix("file://").map(|rest| file_url_path(rest, cfg!(windows)));
    let path = decoded.as_deref().unwrap_or(input);
    let expanded = match path.strip_prefix("~/") {
        Some(rest) => crate::os::home_dir().map(|h| h.join(rest)).unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    };
    let looks_like_file = expanded.is_absolute() && !input.contains('\n') && input.len() < 1024;
    if looks_like_file {
        let meta = std::fs::metadata(&expanded).map_err(|e| format!("Cannot read {}: {e}", expanded.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file.", expanded.display()));
        }
        if meta.len() > sextant_net::builds::MAX_BUILD_FILE_BYTES {
            return Err(format!("{} is too large to be a build file.", expanded.display()));
        }
        let text = std::fs::read_to_string(&expanded).map_err(|e| format!("Cannot read {}: {e}", expanded.display()))?;
        return Ok((text, String::new()));
    }
    let origin = if input.contains("://") || (input.contains('.') && input.contains('/') && !input.contains(char::is_whitespace) && input.len() < 300) { input.to_owned() } else { String::new() };
    Ok((input.to_owned(), origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_core::build::{Gem, SkillGroup, SkillSet, parse_build_file, parse_pob_code, parse_pob_xml};

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds").join(name)).unwrap()
    }

    fn tree(game: Game, name: &str) -> PassiveTree {
        PassiveTree::from_json(game, &std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/tree").join(name)).unwrap()).unwrap()
    }

    #[test]
    fn views_a_path_of_building_build() {
        let b = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        let v = build_view(&b, None);
        assert!(!v.name.is_empty());
        assert!(v.subtitle.contains("Path of Building"));
        assert!(!v.skills.is_empty());
        assert!(v.skills.iter().all(|s| !s.gems.is_empty()));
        // The main skill leads.
        assert!(v.skills[0].main || v.skills.iter().all(|s| !s.main));
        assert!(!v.items.is_empty());
        assert_eq!(v.trees.len(), b.trees.len());
        // The code it can be copied as is the one Path of Building reads back.
        assert!(!v.pob_code.is_empty());
        let again = parse_pob_code(&v.pob_code).unwrap();
        assert_eq!(again.fingerprint(), b.fingerprint());
    }

    #[test]
    fn a_real_build_shows_everything_it_carries() {
        let b = parse_pob_xml(&fixture("pob_real_dual_saviour_3_13.xml")).unwrap();
        let v = build_view(&b, None);
        let sword = &v.items[0];
        assert_eq!(sword.slot, "Weapon 1");
        assert!(sword.tags.iter().any(|t| t == "R-R-R (3-link)"), "{:?}", sword.tags);
        assert_eq!(sword.implicits, 1);
        let titles: Vec<&str> = v.stats.iter().map(|(t, _)| t.as_str()).collect();
        assert!(titles.contains(&"Character") && titles.contains(&"Choices"), "{titles:?}");
        // The configuration is a set of its own, with every input of the source.
        assert!(!v.config_sets.is_empty());
        let inputs: usize = b.extras.config_sets.iter().map(|c| c.inputs.len()).sum();
        assert_eq!(v.config_sets.iter().map(|c| c.inputs.len()).sum::<usize>(), inputs);
    }

    #[test]
    fn no_modifier_of_an_item_is_cut_off() {
        for name in ["pob_real_dual_saviour_3_13.xml", "pob_real_cospri_coc_clusters_3_13.xml", "pob_real_occultist_vortex_3_13.xml", "pob_poe2.xml"] {
            let b = parse_pob_xml(&fixture(name)).unwrap();
            let v = build_view(&b, None);
            let Some(set) = b.item_sets.get(v.set) else { continue };
            for (slot, item) in &set.slots {
                let shown = v.items.iter().find(|i| i.slot.starts_with(slot.as_str()) && i.name == item.name).unwrap_or_else(|| panic!("{name}: {slot} is not shown"));
                let note = usize::from(item.note.as_deref().is_some_and(|n| !n.trim().is_empty()));
                assert_eq!(shown.mods.len(), item.mods.len() + note, "{name}: {slot}");
                assert!(item.mods.iter().all(|m| shown.mods.contains(m)), "{name}: {slot}");
            }
            // Every item of the build is either worn in the set shown, in a tree socket, or listed as not worn.
            assert_eq!(v.spare.len(), b.extras.spare_items.len(), "{name}");
        }
    }

    #[test]
    fn uniques_can_be_looked_up_and_items_copied() {
        let b = parse_pob_xml(&fixture("pob_real_dual_saviour_3_13.xml")).unwrap();
        let v = build_view(&b, None);
        let unique = v.items.iter().find(|i| i.rarity == Rarity::Unique).expect("the build wears a unique");
        assert_eq!(unique.market, unique.name);
        assert!(v.items.iter().filter(|i| i.rarity == Rarity::Rare).all(|i| i.market.is_empty()));
        assert!(v.items.iter().all(|i| !i.raw.is_empty()));
    }

    #[test]
    fn views_a_build_file_with_level_ranges() {
        let b = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        assert_eq!(b.game, Game::Poe2);
        let v = build_view(&b, None);
        assert_eq!(v.subtitle, "Warrior · Titan · from .build file");
        assert!(!v.skills.is_empty());
    }

    #[test]
    fn gems_of_a_build_file_have_the_names_of_the_game() {
        let mut b = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        let names = |v: &BuildView| v.skills.iter().find(|s| s.label == "Boneshatter").map(|s| s.gems.iter().map(|g| g.0.clone()).collect::<Vec<_>>()).unwrap();
        assert_eq!(names(&build_view(&b, None)), ["Boneshatter", "Impact Shockwave", "Magnified Effect"], "all the file says are the ids");
        let bases = r#"{"Metadata/Items/Gems/SupportGemMagnifiedEffect": {"name": "Magnified Area I"}, "Metadata/Items/Gems/SkillGemShockwaveTotem": {"name": "Shockwave Totem of Tests"}, "Ring": {"name": "Ring", "domain": "item"}}"#;
        let data = ModTable::from_repoe(Game::Poe2, bases, "{}", &[]).unwrap();
        let v = build_view_with(&b, &Shown::default(), Some(&data));
        assert_eq!(names(&v), ["Boneshatter", "Impact Shockwave", "Magnified Area I"]);
        assert!(v.skills.iter().any(|s| s.label == "Shockwave Totem of Tests"), "a group is called after its gem");
        assert!(v.skills.iter().flat_map(|s| &s.notes).any(|n| n.starts_with("Magnified Area I: ")));
        for gem in b.skill_groups.iter_mut().flat_map(|g| &mut g.gems) {
            gem.level_range = gem.name.starts_with("Shockwave Totem").then_some((10, 100));
        }
        assert_eq!(upcoming_gems(&b, 10, Some(&data)), ["Shockwave Totem of Tests"]);
    }

    #[test]
    fn library_keeps_one_active_build_per_game() {
        let one = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        let two = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        let mut lib = Library::default();
        let a = lib.add(one, "https://pobb.in/abc".into());
        let b = lib.add(two, String::new());
        assert_eq!(lib.active(Game::Poe1).map(|s| s.id), Some(a));
        assert_eq!(lib.active(Game::Poe2).map(|s| s.id), Some(b));
        lib.remove(a);
        assert!(lib.active(Game::Poe1).is_none());
        assert!(lib.active(Game::Poe2).is_some());
    }

    #[test]
    fn an_import_that_is_already_saved_is_noticed() {
        let build = parse_pob_xml(&fixture("pob_real_occultist_vortex_3_13.xml")).unwrap();
        let other = parse_pob_xml(&fixture("pob_real_dual_saviour_3_13.xml")).unwrap();
        let mut lib = Library::default();
        assert_eq!(lib.matching(&build, ""), None);
        let id = lib.add(build.clone(), "https://pobb.in/abc".into());
        // The same content, whatever it was pasted as.
        assert_eq!(lib.matching(&build, ""), Some((id, true)));
        let renamed = Build { name: "Another name".into(), ..build.clone() };
        assert_eq!(lib.matching(&renamed, "").map(|m| m.0), Some(id), "the fingerprint does not depend on the name");
        // Another build from the same link: the saved one is out of date.
        assert_eq!(lib.matching(&other, "https://pobb.in/abc"), Some((id, false)));
        assert_eq!(lib.matching(&other, "https://pobb.in/other"), None);
        // A build of the other game is never the same build.
        let poe2 = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        assert_eq!(lib.matching(&poe2, "https://pobb.in/abc"), None);

        // "Update existing" keeps the place, the name and the folder.
        let second = lib.add(poe2, String::new());
        lib.rename(id, "My starter");
        lib.set_folder(id, " League start ");
        assert!(lib.replace(id, other.clone(), String::new()));
        let saved = lib.get(id).unwrap();
        assert_eq!((saved.name().as_str(), saved.folder.as_str(), saved.origin.as_str()), ("My starter", "League start", "https://pobb.in/abc"));
        assert_eq!(saved.build.fingerprint(), other.fingerprint());
        assert_eq!(lib.builds.len(), 2);
        // "Keep both" adds a second copy, and nothing is dropped to make room.
        let third = lib.add(other.clone(), String::new());
        assert_ne!(third, id);
        assert_eq!(lib.builds.len(), 3);
        assert_eq!(lib.active(Game::Poe1).map(|s| s.id), Some(third));
        assert_eq!(lib.active(Game::Poe2).map(|s| s.id), Some(second));
        assert_eq!(lib.folders(Game::Poe1), vec!["League start".to_owned()]);
        assert!(lib.folders(Game::Poe2).is_empty());
    }

    #[test]
    fn builds_an_older_version_read_are_read_again() {
        let mut lib = Library::default();
        let right = Build { name: "Ice Shot".into(), link: Some("https://pobb.in/abc".into()), ..parse_pob_xml(&fixture("pob_poe2.xml")).unwrap() };
        let file = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        let character = Build { extras: Default::default(), ..parse_pob_xml(&fixture("pob_poe1.xml")).unwrap() };
        // As an older version saved them: something is missing from each.
        let wrong = |b: &Build| Build { item_sets: Vec::new(), ..b.clone() };
        let ids = [&right, &file, &character].map(|b| lib.add(wrong(b), String::new()));
        let removed = lib.add(wrong(&right), String::new());
        lib.rename(ids[0], "Mine");
        lib.remove(removed);
        let mut saved = serde_json::to_value(&lib).unwrap();
        for stored in saved["builds"].as_array_mut().unwrap() {
            stored.as_object_mut().unwrap().remove("reader");
        }
        saved["trash"][0]["stored"].as_object_mut().unwrap().remove("reader");
        let mut lib: Library = serde_json::from_value(saved).unwrap();
        lib.read_again();
        let build = |id: u64| &lib.get(id).unwrap().build;
        assert_eq!((build(ids[0]), build(ids[1])), (&right, &file));
        assert_eq!((lib.get(ids[0]).unwrap().name(), &lib.trash[0].stored.build), ("Mine".to_owned(), &right));
        // Nothing to read a character from again: the player is told.
        assert!(build(ids[2]).item_sets.is_empty() && lib.get(ids[2]).unwrap().outdated().is_some());
        assert!(lib.get(ids[0]).unwrap().outdated().is_none());
        lib.replace(ids[2], character, String::new());
        assert!(lib.get(ids[2]).unwrap().outdated().is_none());
        // What this version read stays as it is.
        let id = lib.add(wrong(&right), String::new());
        lib.read_again();
        assert!(lib.get(id).unwrap().build.item_sets.is_empty());
    }

    #[test]
    fn library_renames_moves_removes_and_restores() {
        let build = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        let mut lib = Library::default();
        let ids: Vec<u64> = (0..3).map(|i| lib.add(Build { name: format!("Build {i}"), ..build.clone() }, String::new())).collect();
        let poe2 = lib.add(parse_build_file(&fixture("titan_warrior.build")).unwrap(), String::new());
        let order = |lib: &Library| lib.builds.iter().filter(|b| b.build.game == Game::Poe1).map(|b| b.id).collect::<Vec<_>>();
        assert_eq!(order(&lib), vec![ids[2], ids[1], ids[0]]);
        // Moving skips the other game's builds and stops at the ends.
        assert!(lib.move_by(ids[2], 1, false));
        assert_eq!(order(&lib), vec![ids[1], ids[2], ids[0]]);
        assert!(!lib.move_by(ids[1], -1, false), "only the other game's build is above it");
        assert!(!lib.move_by(ids[0], 1, false));
        assert_eq!(lib.builds.iter().filter(|b| b.id == poe2).count(), 1);
        // In a folder's list, a build moves past the builds it is shown with.
        lib.set_folder(ids[1], "Bossing");
        lib.set_folder(ids[0], "Bossing");
        assert!(lib.move_by(ids[1], 1, true));
        assert_eq!(order(&lib), vec![ids[0], ids[2], ids[1]], "swapped with the next build of the folder, not the one between");
        assert!(!lib.move_by(ids[0], -1, true));
        assert!(!lib.move_by(ids[2], 1, true), "alone in its (empty) folder");
        assert!(lib.move_by(ids[2], 1, false), "the whole list still moves one place");
        assert_eq!(order(&lib), vec![ids[0], ids[1], ids[2]]);
        // A name of the user's wins; the build's own name again clears it.
        lib.rename(ids[0], "  Mine  ");
        assert_eq!(lib.get(ids[0]).unwrap().name(), "Mine");
        lib.rename(ids[0], "Build 0");
        assert_eq!(lib.get(ids[0]).unwrap().title, None);
        // Removing is undone in place, the active mark with it.
        let before = order(&lib);
        let active = lib.active[0];
        let gone = active.unwrap();
        assert!(lib.remove(gone));
        assert!(lib.active(Game::Poe1).is_none());
        assert!(lib.get(gone).is_none());
        // Ids are not reused while the build can still come back.
        let fresh = lib.add(Build { name: "Fresh".into(), ..build.clone() }, String::new());
        assert_ne!(fresh, gone);
        lib.remove(fresh);
        assert_eq!(lib.restore(), Some(fresh));
        lib.remove(fresh);
        lib.trash.pop();
        assert_eq!(lib.restore(), Some(gone));
        assert_eq!(order(&lib), before);
        assert_eq!(lib.active, [active, Some(poe2)]);
        assert_eq!(lib.restore(), None);
        // The library file reads back as it was written, trash included.
        lib.remove(ids[0]);
        let text = serde_json::to_string(&lib).unwrap();
        let back: Library = serde_json::from_str(&text).unwrap();
        assert_eq!(back.builds.len(), lib.builds.len());
        assert_eq!(back.trash.len(), 1);
        assert_eq!(back.active, lib.active);
        // A library written before folders and names existed still loads.
        let old: Library = serde_json::from_str(&format!(r#"{{"builds":[{{"id":4,"build":{},"origin":""}}],"active":[4,null]}}"#, serde_json::to_string(&build).unwrap())).unwrap();
        assert_eq!(old.active(Game::Poe1).map(|b| b.id), Some(4));
    }

    #[test]
    fn an_id_is_never_given_twice() {
        let build = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        let mut lib = Library::default();
        let first = lib.add(build.clone(), String::new());
        // Removed and pushed out of the trash: its id still does not come back, even after a reload.
        lib.remove(first);
        lib.trash.clear();
        let lib2: Library = serde_json::from_str(&serde_json::to_string(&lib).unwrap()).unwrap();
        let mut lib = lib2;
        assert!(lib.add(build, String::new()) > first);
    }

    #[test]
    fn folders_differing_only_in_case_are_listed_once() {
        let build = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        let mut lib = Library::default();
        for f in ["Leveling", "leveling", "Leveling", "Bossing"] {
            let id = lib.add(build.clone(), String::new());
            lib.set_folder(id, f);
        }
        assert_eq!(lib.folders(Game::Poe1), ["Bossing", "Leveling"]);
        assert_eq!(lib.builds.iter().filter(|b| b.folder == "Leveling").count(), 3, "filed under the folder's own spelling");
    }

    #[test]
    fn import_to_library_to_tree_summary() {
        // Imported as the user pastes it, saved, read back, then laid out on its tree.
        let build = BuildFetcher::new(&sextant_net::trade::ClientConfig::default()).unwrap().fetch(&fixture("pob_real_cospri_coc_clusters_3_13.xml")).unwrap();
        let mut lib = Library::default();
        let id = lib.add(build, String::new());
        let lib: Library = serde_json::from_str(&serde_json::to_string(&lib).unwrap()).unwrap();
        let stored = lib.active(Game::Poe1).unwrap();
        assert_eq!(stored.id, id);
        let tree = tree(Game::Poe1, "poe1_3.13.0_clusters_trimmed.json");
        let shown = Shown::default();
        let (spec, _) = tree_spec(&stored.build, &shown);
        let alloc = stored.build.allocation_in(spec, &tree);
        let layout = sextant_core::tree::TreeLayout::new(&tree, &alloc);
        assert!(!layout.summary.keystones.is_empty() || !layout.summary.notables.is_empty());
        assert!(!layout.clusters.is_empty(), "the build socketed cluster jewels");
        let view = super::super::tree::tree_view(&stored.build, spec, &tree, "3.13.0");
        let titles: Vec<&str> = view.lists.iter().map(|l| l.title.as_str()).collect();
        assert!(titles.contains(&"Notables") && titles.contains(&"Cluster jewels"), "{titles:?}");
        let listed = |title: &str| view.lists.iter().find(|l| l.title == title).map(|l| l.rows.len()).unwrap_or(0);
        assert_eq!(listed("Keystones"), layout.summary.keystones.len());
        assert_eq!(listed("Notables"), layout.summary.notables.len());
        assert_eq!(listed("Cluster notables"), layout.summary.cluster_notables.len());
        assert_eq!(listed("Jewels"), layout.summary.jewels.len());
        assert_eq!(listed("Cluster jewels"), layout.clusters.len());
        // The Build tab shows the same stage.
        let v = build_view_with(&stored.build, &shown, None);
        assert_eq!(v.spec, spec);
        assert_eq!(v.trees.len(), stored.build.trees.len());
    }

    fn levelled() -> Build {
        let gem = |name: &str| Gem { name: name.into(), enabled: true, ..Default::default() };
        let group = |label: &str, gems: Vec<Gem>| SkillGroup { label: label.into(), enabled: true, active: true, gems, ..Default::default() };
        let mut b = parse_pob_xml(&fixture("pob_poe1.xml")).unwrap();
        b.skill_groups = vec![
            group("Early", vec![gem("Splitting Steel"), gem("Chance to Bleed Support")]),
            group("Middle", vec![gem("Lacerate"), gem("Chance to Bleed Support"), gem("Maim Support")]),
            group("Late", vec![gem("Lacerate"), gem("Brutality Support")]),
        ];
        let set = |title: &str, range: Option<(u32, u32)>, groups: Vec<usize>, active: bool| SkillSet { id: None, title: title.into(), active, level_range: range, groups };
        b.extras.skill_sets = vec![set("Level 1-11", Some((1, 11)), vec![0], false), set("Level 12-37", Some((12, 37)), vec![1], false), set("Maps", Some((38, 100)), vec![2], true)];
        b
    }

    #[test]
    fn the_skill_set_follows_the_character_level() {
        let b = levelled();
        let at = |level: Option<u32>, chosen: Option<usize>| skill_set(&b, &Shown { level, skill_set: chosen, ..Default::default() });
        // With no level known, the author's active set.
        assert_eq!(at(None, None), (2, false));
        assert_eq!(at(Some(5), None), (0, true));
        assert_eq!(at(Some(12), None), (1, true));
        assert_eq!(at(Some(90), None), (2, true));
        // A set picked by hand wins over the level.
        assert_eq!(at(Some(5), Some(2)), (2, false));
        assert_eq!(at(Some(5), Some(9)), (0, true));
        // The view shows that set's groups and says the level chose it.
        let v = build_view_with(&b, &Shown { level: Some(20), ..Default::default() }, None);
        assert_eq!(v.skill_set, 1);
        assert_eq!(v.skill_sets.len(), 3);
        assert_eq!(v.skill_sets[1].0, "Level 12-37");
        assert!(v.skill_sets[1].1.contains("12"), "{:?}", v.skill_sets[1]);
        assert_eq!(v.skills.len(), 1);
        assert_eq!(v.skills[0].gems.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), vec!["Lacerate", "Chance to Bleed Support", "Maim Support"]);
        assert_eq!(v.level, Some(20));
        assert!(v.level_note.contains("20"), "{}", v.level_note);
        let picked = build_view_with(&b, &Shown { level: Some(20), skill_set: Some(0), ..Default::default() }, None);
        assert_eq!(picked.skill_set, 0);
        assert!(picked.level_note.starts_with("Showing the sets you picked"), "{}", picked.level_note);
    }

    #[test]
    fn upcoming_gems_follow_the_level() {
        let b = levelled();
        // A gem counts from the first set that has it: the bleed support is not new at 12.
        assert_eq!(upcoming_gems(&b, 10, None), vec!["Lacerate (level 12)".to_owned(), "Maim Support (level 12)".to_owned()]);
        assert_eq!(upcoming_gems(&b, 12, None), vec!["Lacerate".to_owned(), "Maim Support".to_owned()]);
        assert_eq!(upcoming_gems(&b, 36, None), vec!["Brutality Support (level 38)".to_owned()]);
        assert!(upcoming_gems(&b, 50, None).is_empty());
        let v = build_view_with(&b, &Shown { level: Some(36), ..Default::default() }, None);
        assert_eq!(v.upcoming, vec!["Brutality Support (level 38)".to_owned()]);
        assert!(build_view_with(&b, &Shown::default(), None).upcoming.is_empty(), "nothing is claimed without a level");
    }

    #[test]
    fn upcoming_gems_come_from_level_ranges() {
        let gem = |name: &str, from: u32| Gem { name: name.into(), id: None, level: None, quality: 0, support: false, enabled: true, note: None, level_range: Some((from, 100)), ..Default::default() };
        let mut b = parse_build_file(&fixture("titan_warrior.build")).unwrap();
        b.skill_groups = vec![SkillGroup { label: String::new(), set: None, active: true, slot: None, enabled: true, main: true, gems: vec![gem("Boneshatter", 1), gem("Leap Slam", 10), gem("Earthquake", 11), gem("Hammer of the Gods", 41)], level_range: None, ..Default::default() }];
        assert_eq!(upcoming_gems(&b, 10, None), vec!["Leap Slam".to_owned(), "Earthquake (level 11)".to_owned()]);
        assert!(upcoming_gems(&b, 20, None).is_empty());
    }

    #[test]
    fn picks_the_set_for_the_level_then_the_authors() {
        let none = [None, None, None];
        assert_eq!(pick(None, &none, None, Some(1)), (1, false));
        assert_eq!(pick(Some(2), &none, None, Some(1)), (2, false));
        assert_eq!(pick(Some(9), &none, None, None), (2, false));
        assert_eq!(pick(None, &[], Some(4), None), (0, false));
        // The narrowest range that holds the level.
        let ranges = [Some((1, 100)), Some((30, 40)), None];
        assert_eq!(level_index(&ranges, 35), Some(1));
        assert_eq!(level_index(&ranges, 50), Some(0));
        assert_eq!(pick(None, &ranges, Some(35), Some(2)), (1, true));
        // Titles that mean the same levels leave it to the author.
        let titled = |titles: &[&str], level, active| {
            let ranges = sextant_core::build::title_level_ranges(titles, Game::Poe1);
            titles[pick(None, &ranges, Some(level), Some(active)).0].to_owned()
        };
        assert_eq!(titled(&["Leveling", "Early Maps", "Endgame"], 95, 2), "Endgame");
        assert_eq!(titled(&["Leveling", "Early Maps", "Endgame"], 95, 0), "Early Maps");
        assert_eq!(titled(&["Leveling", "Early Maps", "Endgame"], 20, 2), "Leveling");
        assert_eq!(titled(&["Act 1-5", "Mapping", "Final (Mageblood)"], 98, 2), "Final (Mageblood)");
        assert_eq!(titled(&["Budget", "50+ div", "Mageblood"], 93, 2), "Mageblood");
        assert_eq!(level_index(&none, 35), None);
    }

    #[test]
    fn gem_details_keep_what_the_source_says() {
        let mut b = levelled();
        b.extras.skill_sets.clear();
        b.skill_groups.truncate(1);
        let g = &mut b.skill_groups[0];
        g.include_in_full_dps = true;
        g.main = true;
        g.gems[0].quality_id = Some("Alternate1".into());
        g.gems[0].count = Some(2);
        g.gems[0].enabled = true;
        g.gems[1].enabled = false;
        let v = build_view(&b, None);
        let sk = &v.skills[0];
        assert!(sk.main);
        assert!(sk.tags.iter().any(|t| t == "in full DPS"), "{:?}", sk.tags);
        assert!(sk.gems[0].0.contains("Anomalous"), "{:?}", sk.gems[0]);
        assert!(sk.gems[0].0.contains("×2"), "{:?}", sk.gems[0]);
        // A gem the author switched off is still listed, and says so.
        assert_eq!(sk.gems.len(), 2);
        assert!(sk.gems[1].1.contains("off") || sk.gem_details[1].iter().any(|d| d.contains("off")), "{:?} {:?}", sk.gems[1], sk.gem_details[1]);
    }

    #[test]
    fn an_export_says_what_it_wrote() {
        let b = parse_pob_xml(&fixture("pob_poe2.xml")).unwrap();
        let tree = tree(Game::Poe2, "poe2_pob_0_5_trimmed.json");
        let export = sextant_core::build::to_build_file_with(&b, Some(&tree)).unwrap();
        let v = export_view(std::path::Path::new("/games/BuildPlanner/Example.build"), &export, None);
        assert!(v.ok);
        assert!(v.headline.contains("/games/BuildPlanner/Example.build"));
        let count = |label: &str| v.counts.iter().find(|(k, _)| k == label).map(|(_, n)| n.clone());
        assert_eq!(count("Passives written"), Some(export.passives.to_string()));
        assert_eq!(count("Skills written"), Some(export.skills.to_string()));
        assert_eq!(count("Passives left out").is_some(), export.skipped_passives > 0);
        assert_eq!(count("Supports left out").is_some(), export.skipped_supports > 0);
        assert_eq!(v.assumed, export.assumed);
        assert_eq!(v.omitted, export.omitted);
        // Without the tree the passives cannot be translated, and the report says why.
        let bare = sextant_core::build::to_build_file_with(&b, None).unwrap();
        let v = export_view(std::path::Path::new("x.build"), &bare, Some("The passive tree data could not be loaded".into()));
        assert!(v.omitted.last().unwrap().starts_with("The passive tree data"));
        assert!(v.omitted.len() > bare.omitted.len());
        // A real file written to a folder reports the same numbers.
        let dir = std::env::temp_dir().join(format!("sextant-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (path, written) = write_build_file_with(&dir, &b, Some(&tree), None).unwrap();
        assert_eq!((written.passives, written.skills, written.skipped_passives), (export.passives, export.skills, export.skipped_passives));
        let back = parse_build_file(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.game, Game::Poe2);
        let listed = planner_build_files(&[sextant_net::PlannerDir { path: dir.clone(), origin: sextant_net::PlannerOrigin::Chosen, exists: true }]);
        assert_eq!(listed.len(), 1);
        assert!(listed[0].build.is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_export_writes_the_sets_on_screen() {
        let mut b = levelled();
        b.item_sets = vec![Default::default(), Default::default()];
        b.item_sets[1].active = true;
        let shown = Shown { set: Some(0), skill_set: Some(1), ..Default::default() };
        let out = with_shown_active(&b, &shown);
        assert_eq!(out.item_sets.iter().map(|s| s.active).collect::<Vec<_>>(), vec![true, false]);
        assert_eq!(out.extras.skill_sets.iter().map(|s| s.active).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(out.skill_groups.iter().map(|g| g.active).collect::<Vec<_>>(), vec![false, true, false]);
        // Nothing else of the build changes.
        assert_eq!(out.skill_groups.len(), b.skill_groups.len());
        assert_eq!(out.trees.len(), b.trees.len());
    }

    #[test]
    fn passive_points_by_level() {
        let poe1 = |level| points_at(Game::Poe1, level, None);
        assert_eq!([1, 11, 12, 40, 68, 100].map(poe1), [0, 10, 11 + 2, 39 + 7 + 1, 67 + 24, 99 + 24]);
        // Helping a bandit costs the point that killing all three gives.
        assert_eq!(points_at(Game::Poe1, 100, Some("Kill all")), 123);
        assert_eq!(["Alira", "Kraityn", "Oak"].map(|b| points_at(Game::Poe1, 100, Some(b))), [122; 3]);
        // The official tree states the same total.
        let tree = PassiveTree::from_json(Game::Poe1, include_str!("../../../../testdata/tree/poe1_3.30.0_trimmed.json")).unwrap();
        assert_eq!(tree.points().unwrap().total, poe1(100));

        let poe2 = |level| points_at(Game::Poe2, level, None);
        assert_eq!([1, 9, 10, 40, 64, 100].map(poe2), [0, 8, 9 + 2, 39 + 10, 63 + 24, 99 + 24]);
        // As many as the sheet of campaign rewards lists (a build without the wiki sheets has none).
        if let Some(sheet) = sextant_core::sheets::sheet(Game::Poe2, "permanent-bonuses") {
            let books = sheet.rows.iter().filter(|r| r.cells.iter().any(|c| c == "+2 Weapon Set Passive Skill Points")).count();
            assert_eq!(2 * books as u32, poe2(100) - 99);
        }
    }

    /// Answers each request with the next canned body.
    #[derive(Default)]
    struct Canned(std::sync::Mutex<Vec<(u16, Vec<u8>)>>, std::sync::Mutex<Vec<String>>);

    impl sextant_net::Transport for Canned {
        fn execute(&self, req: &sextant_net::HttpRequest) -> Result<sextant_net::HttpResponse, NetError> {
            let b = self.execute_bytes(req, u64::MAX)?;
            Ok(sextant_net::HttpResponse { status: b.status, headers: b.headers, body: String::from_utf8_lossy(&b.body).into_owned() })
        }

        fn execute_bytes(&self, req: &sextant_net::HttpRequest, _max: u64) -> Result<sextant_net::HttpBytes, NetError> {
            self.1.lock().unwrap().push(req.url.clone());
            let mut left = self.0.lock().unwrap();
            if left.is_empty() {
                return Err(NetError::InvalidInput("nothing canned".into()));
            }
            let (status, body) = left.remove(0);
            Ok(sextant_net::HttpBytes { status, headers: Vec::new(), body })
        }
    }

    #[test]
    fn what_the_importer_explains_is_shown_as_written() {
        // A poe.ninja character page whose snapshot the index does not name.
        let canned = std::sync::Arc::new(Canned::default());
        canned.0.lock().unwrap().push((200, br#"{"economyLeagues":[],"buildLeagues":[{"name":"Dawn","url":"dawn"}]}"#.to_vec()));
        let fetcher = BuildFetcher::with_transport(canned.clone(), "");
        let err = fetcher.fetch("https://poe.ninja/poe2/builds/dawn/character/Some-1234/Zap").unwrap_err();
        let shown = net_text(&err);
        assert!(shown.starts_with("poe.ninja does not say which snapshot"), "{shown}");
        assert!(shown.ends_with("use the page's Path of Building export and paste that link or code instead"), "{shown}");
        assert!(!shown.contains("invalid input"), "{shown}");
        assert_eq!(canned.1.lock().unwrap().len(), 1, "no guess is requested");
        // A refused session says what to do and never what the session was.
        assert!(net_text(&NetError::SessionExpired).contains("Sign in again"));
    }

    #[test]
    fn a_session_id_never_reaches_a_message() {
        let secret = Secret::new("0123456789abcdef0123456789abcdef");
        let text = scrub("GET https://www.pathofexile.com/x failed with cookie POESESSID=0123456789abcdef0123456789abcdef".into(), &secret);
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert!(text.contains("(session)"));
        assert_eq!(scrub("plain".into(), &secret), "plain");
        assert_eq!(scrub("plain".into(), &Secret::new("")), "plain");
    }

    #[test]
    fn the_source_and_the_rest_of_the_file_are_shown() {
        let mut b = parse_pob_xml(&fixture("pob_real_occultist_vortex_3_13.xml")).unwrap();
        b.link = Some("https://pobb.in/AbCd".into());
        let v = build_view(&b, None);
        assert!(v.can_refresh);
        assert_eq!(v.link, "https://pobb.in/AbCd");
        assert!(v.source.iter().any(|(_, val)| val.contains("pobb.in")), "{:?}", v.source);
        assert_eq!(v.other.len(), b.extras.other.len());
        // A pasted code has nowhere to be refreshed from.
        b.link = None;
        assert!(!build_view(&b, None).can_refresh);
    }

    #[test]
    fn popular_builds_follow_the_league_being_played() {
        let leagues = sextant_net::builds::parse_build_index(Game::Poe1, &fixture("ninja_poe1_build_index_state.json")).unwrap();
        let (rows, note) = meta_rows(&leagues, "no such league").unwrap();
        assert!(!rows.is_empty() && rows.len() <= META_ROWS);
        assert!(note.starts_with("poe.ninja · "));
        assert!(rows[0].url.starts_with("https://poe.ninja/poe1/builds/"));
    }

    /// poe.ninja's PoE2 build index as served on 8 December 2026, between challenge leagues:
    /// Standard and the old challenge leagues have no statistics, only private leagues do.
    #[test]
    fn popular_builds_never_come_from_a_private_league() {
        let leagues = sextant_net::builds::parse_build_index(Game::Poe2, &fixture("ninja_poe2_build_index_state_between_leagues.json")).unwrap();
        assert!(leagues.iter().any(|l| l.league == "Full Release Stallathon (PL88398)" && !l.entries.is_empty()));
        // Neither the league being played nor any other public league has numbers: say so.
        for playing in ["Standard", "", "Forbidden Rites"] {
            let (rows, note) = meta_rows(&leagues, playing).unwrap();
            assert!(rows.is_empty(), "{playing}: {rows:?}");
            assert!(!note.contains("PL8") && note.contains("no build statistics"), "{note}");
        }
        assert!(meta_rows(&leagues, "Standard").unwrap().1.contains("for Standard or any other public league"));
        // Someone playing in that private league sees its own numbers.
        let (rows, note) = meta_rows(&leagues, "Full Release Stallathon (PL88398)").unwrap();
        assert!(!rows.is_empty());
        assert_eq!(note, "poe.ninja · Full Release Stallathon (PL88398) · 1,553 characters");
        // Once a public league has numbers it is the one shown, and the note says why.
        let mut with_public = leagues.clone();
        let rites = with_public.iter_mut().find(|l| l.league == "Forbidden Rites").unwrap();
        rites.entries = leagues.iter().find(|l| l.league == "Full Release Stallathon (PL88398)").unwrap().entries.clone();
        let (rows, note) = meta_rows(&with_public, "Standard").unwrap();
        assert!(rows[0].url.starts_with("https://poe.ninja/poe2/builds/forbiddenrites"));
        assert_eq!(note, "poe.ninja · Forbidden Rites · 124,083 characters (no statistics for Standard)");
        assert!(meta_rows(&[], "Standard").is_none());
    }

    #[test]
    fn popular_builds_prefer_the_softcore_challenge_league() {
        let leagues = sextant_net::builds::parse_build_index(Game::Poe2, &fixture("ninja_poe2_build_index_state.json")).unwrap();
        let (_, note) = meta_rows(&leagues, "Forbidden Rites").unwrap();
        assert!(note.starts_with("poe.ninja · Forbidden Rites · "), "{note}");
        // Standard has no row in this index: the busiest softcore challenge league stands in.
        let (_, note) = meta_rows(&leagues, "Standard").unwrap();
        assert!(note.starts_with("poe.ninja · Runes of Aldur · 124,121 characters (no statistics for Standard)"), "{note}");
    }

    #[test]
    fn a_pasted_code_is_not_mistaken_for_a_file() {
        let (text, origin) = read_input("eNrtVE1v2zAM").unwrap();
        assert_eq!(text, "eNrtVE1v2zAM");
        assert!(origin.is_empty());
        let (_, origin) = read_input("https://pobb.in/abc").unwrap();
        assert_eq!(origin, "https://pobb.in/abc");
        assert!(read_input("/no/such/file.build").is_err());
    }

    #[test]
    fn a_file_link_from_a_file_manager_is_read() {
        assert_eq!(file_url_path("/home/u/My%20Builds/x%2By.build", false), "/home/u/My Builds/x+y.build");
        assert_eq!(file_url_path("localhost/home/u/a.build", false), "/home/u/a.build");
        assert_eq!(file_url_path("/home/u/caf%C3%A9.build", false), "/home/u/café.build");
        // A stray percent sign is kept as it is.
        assert_eq!(file_url_path("/home/u/100%.build", false), "/home/u/100%.build");
        assert_eq!(file_url_path("/C:/Users/u/My%20Builds/a.build", true), "C:/Users/u/My Builds/a.build");
        assert_eq!(file_url_path("/C:/Users/u/a.build", false), "/C:/Users/u/a.build");
        let dir = std::env::temp_dir().join(format!("sextant-file-link-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("My Builds")).unwrap();
        std::fs::write(dir.join("My Builds/a.build"), "{}").unwrap();
        let link = format!("file://{}/My%20Builds/a.build", dir.display());
        assert_eq!(read_input(&link).unwrap().0, "{}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod solved_exile {
    /// The opening of the share page as it was actually served (the `ref` object comes before
    /// the code, and the script runs on after the object).
    #[test]
    fn reads_the_page_shape_seen_in_the_wild() {
        let code = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds/pob_poe2.code.txt")).unwrap();
        let page = format!(
            r#"<html><body><script>window.__SE_SHARED_BUILD__={{"ref":{{"kind":"short","slug":"abc1234"}},"code":"{}","name":"Spark Stormweaver","handle":"someone","gameId":"poe2","ruleset":"sc","summary":{{"className":"Stormweaver","level":92,"life":1800,"es":7200,"mana":900,"dps":1234567,"ehp":41000,"mainSkill":"Spark","skills":["Spark"],"uniques":[],"patch":"0.3"}}}};['/_next/static/chunks/a.js'].forEach(function(s){{}})</script></body></html>"#,
            code.trim()
        );
        let b = sextant_core::build::parse_solved_exile_page(&page, Some("https://app.solvedexile.com/b/abc1234")).unwrap();
        assert_eq!(b.game, sextant_core::Game::Poe2);
        assert_eq!(b.name, "Spark Stormweaver");
        assert_eq!(b.author.as_deref(), Some("someone"));
        assert!(!b.skill_groups.is_empty());
        assert!(!b.summary.is_empty());
    }
}
