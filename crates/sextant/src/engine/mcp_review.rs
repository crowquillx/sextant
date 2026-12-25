//! The tools of `sextant mcp` for improving a character: which builds are saved, how one differs
//! from a better version of it, and what an item would do to it in Path of Building.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use sextant_core::Game;
use sextant_core::build::{Build, BuildItem, BuildSource, SkillGroup};
use sextant_core::compare::{clipboard_text, item_class_line};
use sextant_core::modref::ModTable;
use sextant_core::tree::{NodeKind, TreeLayout};
use sextant_pob::stats::Unit;
use sextant_pob::{Baseline, Comparison, Pob, StatChange, Stats, locate};

use super::build::{Library, Shown, Stored, class_line, gem_name, item_set, shown_groups, skill_set, stored_source, tree_spec};
use super::compare::{pob_number, pob_source};
use super::mcp_tools::{Args, Sources, ToolResult, game_id, named_build, which_build};
use super::tree::stage_allocation;

/// How long Path of Building may sit unused before its process is stopped.
const POB_IDLE: Duration = Duration::from_secs(10 * 60);
/// Longer than Path of Building's own limits for starting, loading and comparing together.
const POB_ANSWER: Duration = Duration::from_secs(5 * 60);
/// Characters further apart in level than this are not a fair comparison.
const LEVEL_GAP: u32 = 8;

// ---- Path of Building ----------------------------------------------------------------------------

type Answer = Result<(Baseline, Option<Comparison>), String>;

struct Question {
    game: Game,
    dir: Option<PathBuf>,
    build: String,
    /// The item and the slot to try it in; `None` asks for the build's numbers alone.
    item: Option<(String, Option<String>)>,
    answer: Sender<Answer>,
}

/// Path of Building, run for the tools on a thread of its own: its process ends with the thread
/// that started it, and every tool call has a thread that is gone when it is answered.
#[derive(Default)]
pub struct PobDesk {
    line: std::sync::Mutex<Option<Sender<Question>>>,
}

impl PobDesk {
    pub fn ask(&self, game: Game, dir: Option<PathBuf>, build: String, item: Option<(String, Option<String>)>) -> Answer {
        let (answer, reply) = channel();
        {
            let mut line = self.line.lock().unwrap_or_else(|e| e.into_inner());
            let question = Question { game, dir, build, item, answer };
            let unsent = match line.as_ref() {
                Some(tx) => tx.send(question).err().map(|e| e.0),
                None => Some(question),
            };
            if let Some(question) = unsent {
                let (tx, rx) = channel();
                std::thread::Builder::new().name("sextant-mcp-pob".into()).spawn(move || run_pob(&rx)).map_err(|e| format!("Path of Building could not be started: {e}"))?;
                let _ = tx.send(question);
                *line = Some(tx);
            }
        }
        reply.recv_timeout(POB_ANSWER).map_err(|_| "Path of Building gave no answer.".to_owned())?
    }
}

fn run_pob(rx: &Receiver<Question>) {
    let mut pob: Option<Pob> = None;
    let mut loaded: Option<String> = None;
    loop {
        let q = match rx.recv_timeout(POB_IDLE) {
            Ok(q) => q,
            Err(RecvTimeoutError::Timeout) => {
                if let Some(p) = pob.as_mut() {
                    p.stop();
                }
                loaded = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut kept = false;
        let answer = (|| {
            let install = locate::find(q.game, q.dir.as_deref())
                .into_iter()
                .next()
                .ok_or_else(|| format!("No Path of Building for {} was found on this computer. Install it, or set its folder on the game's page in Sextant's settings.", q.game.label()))?;
            if pob.as_ref().is_none_or(|p| p.install().root != install.root || p.install().game != q.game) {
                if let Some(mut old) = pob.take() {
                    old.stop();
                }
                loaded = None;
                pob = crate::pob::open(install);
            }
            let p = pob.as_mut().ok_or("Path of Building could not be started.")?;
            if loaded.as_deref() != Some(q.build.as_str()) {
                loaded = None;
                p.load_build(&q.build).map_err(|e| e.to_string())?;
                loaded = Some(q.build.clone());
            }
            let base = p.baseline().cloned().unwrap_or_default();
            let compared = match &q.item {
                None => None,
                Some((item, slot)) => Some(p.compare(item, slot.as_deref()).map_err(|e| {
                    kept = matches!(e, sextant_pob::PobError::Pob(_));
                    e.to_string()
                })?),
            };
            Ok((base, compared))
        })();
        if answer.is_err() && !kept {
            // Path of Building itself is gone. An item it only refuses leaves the build loaded.
            loaded = None;
        }
        let _ = q.answer.send(answer);
    }
    if let Some(mut p) = pob {
        p.stop();
    }
}

// ---- the tools -----------------------------------------------------------------------------------

pub fn definitions(build: &Value, game: &Value, item: &Value, read_only: &dyn Fn(bool) -> Value) -> Vec<Value> {
    let mine = json!({ "type": "string", "description": "The player's build: the name of one saved in Sextant (see saved_builds), a Path of Building code or a build link. Defaults to the character imported last in Sextant, else the active build." });
    let mut target = build.clone();
    target["description"] = json!("The better version to compare with: a Path of Building code, a build link (pobb.in, Mobalytics, Maxroll /pob/, poe.ninja/pob, pastebin), a Path of Exile 2 .build file, or the name of a build saved in Sextant.");
    vec![
        json!({
            "name": "saved_builds",
            "title": "Builds and characters saved in Sextant",
            "description": "Lists the builds saved in Sextant, including the player's own characters imported from pathofexile.com, with class, level, where each came from and how long ago. A character is as it was when it was imported: Sextant's MCP server never signs in, so only the player can import it again, on the Build tab.",
            "inputSchema": { "type": "object", "properties": { "game": game }, "additionalProperties": false },
            "annotations": read_only(false)
        }),
        json!({
            "name": "compare_builds",
            "title": "Compare a character with a better build",
            "description": "Sets the player's build beside a target (a guide or a stronger version) and lists what differs: main numbers and resistances, skill gems and supports, gear slot by slot, tree jewels, keystones, notables and the configuration behind the numbers. The target's gear, gem and tree stage is the one for the player's level where the guide has stages. Gear of the target comes as item_text to pass on to simulate_item or price_check. Numbers are calculated by the player's own Path of Building when it is installed, else they are the ones saved with each build.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": target,
                    "build": mine,
                    "game": game,
                    "level": { "type": "integer", "minimum": 1, "maximum": 100, "description": "The level to pick the target's stage for. Defaults to the player's build's level." },
                    "stage": { "type": "string", "description": "The target's stage to compare with, by title or number from 1, instead of the one for the level." }
                },
                "required": ["target"],
                "additionalProperties": false
            },
            "annotations": read_only(true)
        }),
        json!({
            "name": "simulate_item",
            "title": "What an item would do to the character",
            "description": "Equips an item on the player's build in their own Path of Building and returns what changes for the whole character in each slot it fits: damage, life, effective hit pool, resistances, attributes and more. This is the real test of an upgrade. As when an item is pasted into Path of Building, quality below 20% counts as 20%. Nothing is saved. It needs Path of Building installed, and a build that came from it or a character imported in Sextant. The first call takes several seconds.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_text": item,
                    "build": mine,
                    "game": game,
                    "slot": { "type": "string", "description": "Only try this slot, by Path of Building's name: Ring 1, Weapon 1, Body Armour… Defaults to every slot the item fits." }
                },
                "required": ["item_text"],
                "additionalProperties": false
            },
            "annotations": read_only(false)
        }),
    ]
}

/// The prompts offered to the player (`prompts/list`).
pub fn prompts() -> Vec<Value> {
    vec![json!({
        "name": "review_character",
        "title": "Review my character",
        "description": "Compare your character with a better build, test the upgrades in Path of Building and rank them by what they give for their price.",
        "arguments": [
            { "name": "target", "description": "A link or code of the build to compare with (pobb.in, Mobalytics, Maxroll /pob/…)", "required": true },
            { "name": "character", "description": "Your build's name in Sextant, or a Path of Building code. Leave out for the character imported last.", "required": false },
            { "name": "budget", "description": "What you can spend, such as “5 divine”", "required": false }
        ]
    })]
}

/// The text of a prompt; `None` when there is none of that name.
pub fn prompt(name: &str, args: &Map<String, Value>) -> Option<Result<Value, String>> {
    if name != "review_character" {
        return None;
    }
    let arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let Some(target) = arg("target") else { return Some(Err("“target” is required: a link or code of the build to compare with.".into())) };
    let who = arg("character").map_or_else(|| "my character (the one imported last in Sextant)".to_owned(), |c| format!("my build “{c}”"));
    let budget = arg("budget").map_or_else(|| "I have not set a budget: say what each upgrade costs.".to_owned(), |b| format!("My budget is {b}."));
    let text = format!(
        "Review {who} against this better version of the build: {target}\n\n{budget}\n\n\
         1. Call saved_builds. If my character was imported more than a day ago, tell me, and go on with it.\n\
         2. Call compare_builds. Check that the stage it picked suits my level, and that the main skill and configuration of both sides match; say so if they do not, because the damage numbers are then not comparable.\n\
         3. Look for problems first: resistances under their cap, missing supports, unmet attributes, low life or effective hit pool.\n\
         4. For the gear that differs most, call simulate_item with the target's item_text, and with cheaper items that have the modifiers that matter. Keep only what helps, and check that no resistance or attribute falls short.\n\
         5. Call price_check for the few best candidates only: the trade site limits searches.\n\
         6. Answer with a short ranked list: what to change, what it gives in numbers, what it costs. Put free changes (gems, supports, passives) first. Say which numbers Path of Building calculated and which are your own judgement."
    );
    Some(Ok(json!({ "description": "Review a character against a better build", "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] })))
}

fn hours_since(at: u64) -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(at) / 3600
}

fn is_character(s: &Stored) -> bool {
    s.origin.starts_with("character:")
}

pub(super) fn saved_builds(src: &dyn Sources, a: &Args) -> ToolResult {
    let only = a.text("game")?.is_some().then(|| a.game(src)).transpose()?;
    let library = src.library();
    let rows: Vec<Value> = library
        .builds
        .iter()
        .filter(|s| only.is_none_or(|g| s.build.game == g))
        .map(|s| {
            let b = &s.build;
            json!({
                "name": s.name(),
                "game": game_id(b.game),
                "class": class_line(b),
                "level": b.level,
                "source": stored_source(s),
                "own_character": is_character(s),
                "active": library.active[b.game as usize] == Some(s.id),
                "imported_hours_ago": (s.added > 0).then(|| hours_since(s.added)),
                "path_of_building_can_load_it": pob_document(b, &Shown::default()).is_some(),
            })
        })
        .collect();
    let mut out = json!({ "builds": rows });
    if rows_empty(&out) {
        out["note"] = json!("No build is saved. The player can import their character or a build on Sextant's Build tab, or you can pass a Path of Building code or link to the other tools.");
    }
    Ok(out)
}

fn rows_empty(v: &Value) -> bool {
    v["builds"].as_array().is_none_or(Vec::is_empty)
}

/// The player's build: the one named, else the character imported last, else the active build.
fn my_build(src: &dyn Sources, a: &Args) -> Result<(Build, String), String> {
    if a.text("build")?.is_none() {
        let library: Library = src.library();
        let game = a.game(src)?;
        if let Some(s) = library.builds.iter().filter(|s| s.build.game == game && is_character(s)).max_by_key(|s| s.added) {
            return Ok((s.build.clone(), s.name()));
        }
    }
    which_build(src, a)
}

/// The build as Path of Building loads it, with what is shown made active: its own document, or
/// the character as the official site gave it. `None` when it is neither.
pub(super) fn pob_document(b: &Build, shown: &Shown) -> Option<String> {
    match b.pob_code() {
        Some(_) => super::compare::pob_xml(b, item_set(b, shown).0, shown),
        None => b.extras.site.clone(),
    }
}

fn change(c: &StatChange) -> Value {
    let mut v = json!({ "stat": c.label, "before": pob_number(c.unit, c.before), "after": pob_number(c.unit, c.after), "better": c.better() });
    // A percentage of a percentage only confuses.
    if let Some(p) = c.percent().filter(|_| matches!(c.unit, Unit::Dps | Unit::Count | Unit::PerSecond)) {
        v["percent"] = json!((p * 10.0).round() / 10.0);
    }
    v
}

pub(super) fn simulate_item(src: &dyn Sources, a: &Args) -> ToolResult {
    let text = a.required("item_text")?;
    let slot = a.text("slot")?.map(|s| s.trim().to_owned());
    let (build, name) = my_build(src, a)?;
    let document = pob_document(&build, &Shown::default()).ok_or_else(|| {
        format!("Path of Building cannot load “{name}”: it needs a build that came from Path of Building, or a character imported by this version of Sextant (import an older one again on the Build tab).")
    })?;
    let (base, compared) = src.pob(build.game, document, Some((text.to_owned(), slot)))?;
    let cmp = compared.ok_or("Path of Building did not compare the item.")?;
    let slots: Vec<Value> = cmp
        .changes()
        .iter()
        .map(|(s, changes)| json!({ "slot": s.slot, "replaces": s.replaces, "changes": changes.iter().map(change).collect::<Vec<_>>() }))
        .collect();
    let mut out = json!({
        "game": game_id(build.game),
        "build": name,
        "item": cmp.item,
        "main_skill": base.main_skill,
        "calculated_by": pob_source(&base.pob_version),
        "slots": slots,
    });
    let mut notes = Vec::new();
    if cmp.slots.is_empty() {
        notes.push("Path of Building compares this item in no slot (flasks, gems and the like).".to_owned());
    }
    notes.extend(site_note(&build));
    if !notes.is_empty() {
        out["notes"] = json!(notes);
    }
    Ok(out)
}

/// What Path of Building has to assume about a character that came without a configuration.
fn site_note(b: &Build) -> Option<String> {
    (b.pob_code().is_none() && b.extras.site.is_some()).then(|| {
        "This character came from the official site, which gives no configuration: Path of Building picked the main skill itself and assumes no charges, buffs or boss. Damage is good for before and after, not as an absolute number or against a guide's.".to_owned()
    })
}

// ---- comparing -----------------------------------------------------------------------------------

/// Where `wanted` is among `titles`: by title, else by number from 1.
fn stage_index(titles: &[&str], wanted: &str) -> Option<usize> {
    let wanted = wanted.trim();
    titles.iter().position(|t| t.trim().eq_ignore_ascii_case(wanted)).or_else(|| wanted.parse::<usize>().ok()?.checked_sub(1).filter(|i| *i < titles.len()))
}

fn title(t: &str, i: usize) -> String {
    if t.trim().is_empty() { format!("Stage {}", i + 1) } else { t.trim().to_owned() }
}

struct Side<'a> {
    build: &'a Build,
    name: String,
    shown: Shown,
    table: Option<&'a ModTable>,
}

/// A gem's name without the word that only some sources add to supports.
fn plain(name: &str) -> String {
    name.trim().strip_suffix(" Support").unwrap_or(name.trim()).to_owned()
}

#[derive(Clone, Default)]
struct Skill {
    level: Option<u32>,
    quality: u32,
    supports: BTreeSet<String>,
}

impl Side<'_> {
    fn groups(&self) -> Vec<&SkillGroup> {
        shown_groups(self.build, skill_set(self.build, &self.shown).0).into_iter().filter(|g| g.enabled).collect()
    }

    /// Every active skill with its supports; the best linked one when a skill is there twice.
    fn skills(&self) -> BTreeMap<String, Skill> {
        let mut out: BTreeMap<String, Skill> = BTreeMap::new();
        for g in self.groups() {
            let gems: Vec<_> = g.gems.iter().filter(|x| x.enabled).collect();
            let supports: BTreeSet<String> = gems.iter().filter(|x| x.support).map(|x| plain(gem_name(x, self.table))).collect();
            for x in gems.iter().filter(|x| !x.support) {
                let entry = out.entry(plain(gem_name(x, self.table)));
                let skill = Skill { level: x.level, quality: x.quality, supports: supports.clone() };
                match entry {
                    std::collections::btree_map::Entry::Vacant(v) => {
                        v.insert(skill);
                    }
                    std::collections::btree_map::Entry::Occupied(mut o) if o.get().supports.len() < supports.len() => {
                        o.insert(skill);
                    }
                    std::collections::btree_map::Entry::Occupied(_) => {}
                }
            }
        }
        out
    }

    fn main_skill(&self) -> Option<String> {
        let groups = self.groups();
        let g = groups.iter().find(|g| g.main)?;
        let active: Vec<_> = g.gems.iter().filter(|x| !x.support && x.enabled).collect();
        let at = g.main_active_skill.map_or(0, |n| (n as usize).saturating_sub(1));
        active.get(at).or(active.first()).map(|x| plain(gem_name(x, self.table)))
    }

    fn gear(&self) -> &[(String, BuildItem)] {
        self.build.item_sets.get(item_set(self.build, &self.shown).0).map_or(&[], |s| s.slots.as_slice())
    }

    fn jewels(&self) -> Vec<&BuildItem> {
        self.build.trees.get(tree_spec(self.build, &self.shown).0).map(|t| t.jewels.iter().map(|(_, j)| j).collect()).unwrap_or_default()
    }

    /// The stage of each part, for the answer.
    fn stage(&self) -> Value {
        let b = self.build;
        let mut v = json!({ "name": self.name, "class": class_line(b), "level": b.level, "main_skill": self.main_skill() });
        let mut put = |key: &str, at: usize, titles: Vec<&str>| {
            if titles.len() > 1 {
                v[key] = json!({ "used": titles.get(at).map(|t| title(t, at)), "all": titles.iter().enumerate().map(|(i, t)| title(t, i)).collect::<Vec<_>>() });
            }
        };
        put("tree_stage", tree_spec(b, &self.shown).0, b.trees.iter().map(|t| t.title.as_str()).collect());
        put("gear_set", item_set(b, &self.shown).0, b.item_sets.iter().map(|t| t.title.as_str()).collect());
        put("skill_set", skill_set(b, &self.shown).0, b.extras.skill_sets.iter().map(|t| t.title.as_str()).collect());
        v
    }

    fn item(&self, item: &BuildItem) -> Value {
        json!({ "name": item.name, "base": item.base, "rarity": item.rarity, "modifiers": item.mods })
    }

    fn item_text(&self, item: &BuildItem) -> String {
        let class = self.table.and_then(|t| t.base(&item.base)).and_then(|b| item_class_line(self.build.game, &b.item_class));
        clipboard_text(item, class.as_deref())
    }

    /// Keystones, notables and the number of passives taken, or why they could not be read.
    fn passives(&self, src: &dyn Sources) -> Result<Passives, String> {
        let at = tree_spec(self.build, &self.shown).0;
        let spec = self.build.trees.get(at).ok_or("it has no passive tree")?;
        let (tree, _) = src.tree(self.build.game, &spec.version)?;
        let layout = TreeLayout::new(&tree, &stage_allocation(self.build, at, &tree));
        let mut p = Passives::default();
        for n in layout.nodes.iter().filter(|n| n.allocated) {
            match n.kind {
                NodeKind::Keystone => _ = p.keystones.insert(n.name.clone()),
                NodeKind::Notable => _ = p.notables.insert(n.name.clone()),
                NodeKind::AscendancyNotable => _ = p.ascendancy.insert(n.name.clone()),
                _ => {}
            }
            if !n.ascendancy && n.kind != NodeKind::ClassStart {
                p.count += 1;
            }
        }
        Ok(p)
    }
}

#[derive(Default)]
struct Passives {
    keystones: BTreeSet<String>,
    notables: BTreeSet<String>,
    ascendancy: BTreeSet<String>,
    count: usize,
}

/// What only one of two sets holds.
fn differ(mine: &BTreeSet<String>, theirs: &BTreeSet<String>) -> Value {
    json!({ "only_target": theirs.difference(mine).collect::<Vec<_>>(), "only_yours": mine.difference(theirs).collect::<Vec<_>>() })
}

fn skills(mine: &Side, target: &Side) -> Value {
    let (a, b) = (mine.skills(), target.skills());
    let one = |name: &String, s: &Skill| json!({ "skill": name, "level": s.level, "quality": s.quality, "supports": s.supports });
    let shared: Vec<Value> = a
        .iter()
        .filter_map(|(name, x)| {
            let y = b.get(name)?;
            Some(json!({
                "skill": name,
                "your_level": x.level, "target_level": y.level,
                "your_quality": x.quality, "target_quality": y.quality,
                "supports_only_target": y.supports.difference(&x.supports).collect::<Vec<_>>(),
                "supports_only_yours": x.supports.difference(&y.supports).collect::<Vec<_>>(),
            }))
        })
        .collect();
    json!({
        "in_both": shared,
        "only_target": b.iter().filter(|(n, _)| !a.contains_key(*n)).map(|(n, s)| one(n, s)).collect::<Vec<_>>(),
        "only_yours": a.iter().filter(|(n, _)| !b.contains_key(*n)).map(|(n, s)| one(n, s)).collect::<Vec<_>>(),
    })
}

fn gear(mine: &Side, target: &Side) -> Vec<Value> {
    let (a, b) = (mine.gear(), target.gear());
    let find = |set: &'_ [(String, BuildItem)], slot: &str| set.iter().position(|(s, _)| s == slot);
    let mut slots: Vec<&str> = b.iter().map(|(s, _)| s.as_str()).collect();
    slots.extend(a.iter().map(|(s, _)| s.as_str()).filter(|s| find(b, s).is_none()));
    slots
        .into_iter()
        .map(|slot| {
            let (x, y) = (find(a, slot).map(|i| &a[i].1), find(b, slot).map(|i| &b[i].1));
            let same = x.zip(y).is_some_and(|(x, y)| x.name == y.name && x.base == y.base && x.mods == y.mods);
            let mut v = json!({ "slot": slot, "yours": x.map(|i| mine.item(i)) });
            if same {
                v["same"] = json!(true);
                return v;
            }
            v["target"] = y.map_or(Value::Null, |i| {
                let mut t = target.item(i);
                t["item_text"] = json!(target.item_text(i));
                t
            });
            v
        })
        .collect()
}

/// The numbers of both builds side by side as Path of Building calculates them.
fn calculated(mine: &Stats, target: &Stats) -> Vec<Value> {
    mine.fields()
        .into_iter()
        .zip(target.fields())
        .filter(|((_, _, a), (_, _, b))| a.is_some_and(|a| a != 0.0) || b.is_some_and(|b| b != 0.0))
        .map(|((label, unit, a), (_, _, b))| json!({ "stat": label, "yours": a.map(|v| pob_number(unit, v)), "target": b.map(|v| pob_number(unit, v)) }))
        .collect()
}

/// The numbers saved with each build, for the stats either has.
fn saved(mine: &Build, target: &Build) -> Vec<Value> {
    let list = |b: &Build| if b.extras.stats.is_empty() { b.summary.clone() } else { b.extras.stats.clone() };
    let (a, b) = (list(mine), list(target));
    let get = |l: &[(String, String)], k: &str| l.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    let mut names: Vec<&String> = a.iter().chain(&b).map(|(k, _)| k).collect();
    let mut seen = BTreeSet::new();
    names.retain(|n| seen.insert(*n));
    names.into_iter().map(|n| json!({ "stat": n, "yours": get(&a, n), "target": get(&b, n) })).collect()
}

pub(super) fn compare_builds(src: &dyn Sources, a: &Args) -> ToolResult {
    let wanted = a.required("target")?;
    let level = a.number("level", 1..=100)?.map(|l| l as u32);
    let (theirs, their_name) = named_build(src, a, wanted)?;
    // The player's build of the same game, when it is not said which.
    let (mine, my_name) = if a.text("build")?.is_none() && a.text("game")?.is_none() {
        let game = Map::from_iter([("game".to_owned(), json!(game_id(theirs.game)))]);
        my_build(src, &Args(&game))?
    } else {
        my_build(src, a)?
    };
    if mine.game != theirs.game {
        return Err(format!("“{my_name}” is a {} build and the target a {} one.", mine.game.label(), theirs.game.label()));
    }
    let table = src.mod_table(mine.game).ok();
    let level = level.or(mine.level);
    let mut shown = Shown { level, ..Shown::default() };
    if let Some(stage) = a.text("stage")? {
        let trees: Vec<&str> = theirs.trees.iter().map(|t| t.title.as_str()).collect();
        let sets: Vec<&str> = theirs.item_sets.iter().map(|t| t.title.as_str()).collect();
        let skills: Vec<&str> = theirs.extras.skill_sets.iter().map(|t| t.title.as_str()).collect();
        (shown.spec, shown.set, shown.skill_set) = (stage_index(&trees, stage), stage_index(&sets, stage), stage_index(&skills, stage));
        if shown.spec.or(shown.set).or(shown.skill_set).is_none() {
            let mut all: Vec<&str> = trees.into_iter().chain(sets).chain(skills).filter(|t| !t.trim().is_empty()).collect();
            let mut seen = BTreeSet::new();
            all.retain(|t| seen.insert(*t));
            return Err(format!("The target has no stage “{stage}”. Its stages: {}.", all.join(", ")));
        }
    }
    let mine = Side { build: &mine, name: my_name, shown: Shown::default(), table: table.as_deref() };
    let target = Side { build: &theirs, name: their_name, shown, table: table.as_deref() };
    let game = mine.build.game;

    let mut notes: Vec<String> = Vec::new();
    let documents = pob_document(mine.build, &mine.shown).zip(pob_document(target.build, &target.shown));
    let by_pob = match documents {
        Some((x, y)) => src.pob(game, x, None).and_then(|x| Ok((x.0, src.pob(game, y, None)?.0))),
        None => Err("Path of Building can only calculate builds that came from it and characters imported by this version of Sextant.".to_owned()),
    };
    let numbers = match by_pob {
        Ok((x, y)) => {
            if x.main_skill != y.main_skill {
                notes.push(format!("The damage is of different skills: yours of {}, the target's of {}.", x.main_skill.as_deref().unwrap_or("none"), y.main_skill.as_deref().unwrap_or("none")));
            }
            json!({ "calculated_by": pob_source(&x.pob_version), "main_skills": { "yours": x.main_skill, "target": y.main_skill }, "rows": calculated(&x.stats, &y.stats) })
        }
        Err(why) => json!({ "calculated_by": "saved with each build, not calculated now", "why": why, "rows": saved(mine.build, target.build) }),
    };
    notes.extend(site_note(mine.build));
    if let (Some(a), Some(b)) = (mine.build.level, target.build.level)
        && a.abs_diff(b) > LEVEL_GAP
        && shown.spec.is_none()
        && !(tree_spec(target.build, &shown).1 || item_set(target.build, &shown).1)
    {
        notes.push(format!("The target is level {b} and yours {a}, and no stage of the target names your level: treat it as where to go, not as what to have now."));
    }
    if matches!(target.build.source, BuildSource::Mobalytics | BuildSource::BuildFile) {
        notes.push("The target is a guide without a Path of Building code: its items are hints with no exact rolls, and it has no calculated numbers.".to_owned());
    }
    let jewels = |s: &Side| s.jewels().into_iter().map(|j| s.item(j)).collect::<Vec<_>>();
    let passives = match (mine.passives(src), target.passives(src)) {
        (Ok(x), Ok(y)) => json!({
            "your_points": x.count,
            "target_points": y.count,
            "keystones": differ(&x.keystones, &y.keystones),
            "ascendancy": differ(&x.ascendancy, &y.ascendancy),
            "notables": differ(&x.notables, &y.notables),
        }),
        (Err(e), _) => json!({ "error": format!("Your passive tree could not be read: {e}") }),
        (_, Err(e)) => json!({ "error": format!("The target's passive tree could not be read: {e}") }),
    };
    let config = |b: &Build| b.extras.config.iter().map(|(k, v)| format!("{k}: {v}")).collect::<BTreeSet<_>>();
    let mut out = json!({
        "game": game_id(game),
        "yours": mine.stage(),
        "target": target.stage(),
        "numbers": numbers,
        "skills": skills(&mine, &target),
        "gear": gear(&mine, &target),
        "tree_jewels": { "yours": jewels(&mine), "target": jewels(&target) },
        "passives": passives,
        "configuration": differ(&config(mine.build), &config(target.build)),
    });
    if !notes.is_empty() {
        out["notes"] = json!(notes);
    }
    Ok(out)
}
