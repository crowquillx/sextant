//! "Is this an upgrade?": the inspected item against what the active build wears in the same
//! slot, stat by stat (see [`sextant_core::compare`]).

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use sextant_core::build::Build;
use sextant_core::compare::{CompareStat, SlotComparison, StatDiff, compare_with_set, has_slot};
use sextant_core::{Game, ParsedItem};
use sextant_pob::stats::Unit;
use sextant_pob::{Comparison, Pob, StatChange, locate};

use super::Engine;
use super::build::{Shown, item_set, rarity, skill_set, tree_spec};
use super::price::Done;
use super::reference::Reference;
use crate::bus::{Bus, Msg};
use crate::ui::model::{CharacterDeltaView, CompareRow, CompareSlotView, CompareView, Tone};

/// How long Path of Building may sit unused before its process is stopped to give the memory back.
const POB_IDLE: Duration = Duration::from_secs(10 * 60);

/// A number as the comparison writes it: `1,187`, `198.1`, `5.00%`.
fn number(stat: CompareStat, value: f64) -> String {
    let text = format!("{:.*}", stat.decimals(), value);
    let (whole, rest) = text.split_once('.').map_or((text.as_str(), ""), |(w, r)| (w, r));
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |d| ("-", d));
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let mut out = format!("{sign}{grouped}");
    if !rest.is_empty() {
        out.push('.');
        out.push_str(rest);
    }
    if stat.percent() {
        out.push('%');
    }
    out
}

fn row(d: &StatDiff) -> CompareRow {
    let shown = |v: Option<f64>| v.map_or_else(|| "?".to_owned(), |v| number(d.stat, v));
    // A change too small to show is no change.
    let change = d.change().filter(|c| number(d.stat, c.abs()) != number(d.stat, 0.0));
    CompareRow {
        label: d.stat.label().to_owned(),
        equipped: shown(d.equipped),
        hovered: shown(d.hovered),
        change: change.map(|c| if c > 0.0 { format!("+{}", number(d.stat, c)) } else { number(d.stat, c) }).unwrap_or_default(),
        tone: match change {
            Some(c) if c > 0.0 => Tone::Good,
            Some(_) => Tone::Bad,
            None => Tone::Neutral,
        },
    }
}

fn slot_view(c: &SlotComparison) -> CompareSlotView {
    let it = &c.item;
    CompareSlotView {
        slot: c.slot.clone(),
        name: it.name.clone(),
        base: if it.base == it.name { String::new() } else { it.base.clone() },
        rarity: rarity(it),
        rows: c.rows.iter().map(row).collect(),
        mods: if c.rows.is_empty() { it.mods.clone() } else { Vec::new() },
        character: None,
    }
}

/// The view of `found`, the item's comparisons with gear set `set` of build `build`.
/// `table_loaded` says whether the game data that tells a build item's base was at hand.
pub fn compare_view(build: String, found: &[SlotComparison], table_loaded: bool) -> CompareView {
    let unknown = found.iter().any(|c| c.rows.iter().any(|d| d.equipped.is_none()));
    let note = if found.is_empty() {
        "Your build has nothing in this item's slot.".to_owned()
    } else if found.iter().all(|c| c.rows.is_empty()) {
        "Nothing to set side by side in numbers: these are your build's modifiers.".to_owned()
    } else if unknown && !table_loaded {
        "The weapon damage and defences of your build's item show once the game's modifier data has downloaded.".to_owned()
    } else if unknown {
        "The game's data does not know the base of your build's item, so its weapon damage and defences are not shown.".to_owned()
    } else {
        String::new()
    };
    CompareView { build, slots: found.iter().map(slot_view).collect(), note }
}

impl Engine {
    /// Puts the inspected item beside the active build's gear, or takes the comparison away.
    pub(super) fn refresh_compare(&mut self) {
        let Some((generation, item)) = self.check.as_ref().map(|c| (c.generation, c.item.clone())) else { return };
        let (view, xml) = self.compare_for(&item);
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.compare = view;
            }
        });
        self.pob_wanted = None;
        if let Some(xml) = xml {
            let job = PobJob::Compare { generation, game: item.game, dir: self.cfg.builds.pob_dir(item.game).map(PathBuf::from), xml, item: item.raw.clone() };
            if self.inspecting {
                self.ask_pob(job);
            } else {
                self.pob_wanted = Some(job);
            }
        }
    }

    /// The Inspect tab was opened: Path of Building is asked about the item now.
    pub(super) fn inspect_open(&mut self, generation: u64) {
        if self.check.as_ref().is_none_or(|c| c.generation != generation) {
            return;
        }
        self.inspecting = true;
        if let Some(job) = self.pob_wanted.take() {
            self.ask_pob(job);
        }
    }

    /// The comparison, and the build as Path of Building should load it (with the gear set and
    /// tree stage shown made its active ones) when Path of Building is to be asked.
    fn compare_for(&mut self, item: &ParsedItem) -> (CompareView, Option<String>) {
        let none = (CompareView::default(), None);
        let game: Game = item.game;
        if !has_slot(item) {
            return none;
        }
        let Some(data) = self.g(game).data.clone() else { return none };
        let reference = self.reference(game);
        let shown = self.build_shown(game);
        let Some(stored) = self.builds.library.active(game) else { return none };
        let b = &stored.build;
        let (set, _) = item_set(b, &shown);
        let Some(gear) = b.item_sets.get(set) else { return none };
        let mut name = stored.name();
        if b.item_sets.len() > 1 && !gear.title.trim().is_empty() {
            name = format!("{name} · {}", gear.title.trim());
        }
        let found = compare_with_set(item, gear, &data, reference.as_deref().map(Reference::table));
        let view = compare_view(name, &found, reference.is_some());
        let xml = (self.cfg.builds.pob_compare && view.slots.iter().any(|s| !s.rows.is_empty())).then(|| super::mcp_review::pob_document(b, &shown)).flatten();
        (view, xml)
    }

    /// Asks Path of Building about the inspected item.
    fn ask_pob(&mut self, job: PobJob) {
        if self.pob.as_ref().is_none_or(|tx| tx.send(job.clone()).is_err()) {
            let (tx, rx) = channel();
            let bus = self.bus.clone();
            super::price::spawn("pob", move || run_pob(&rx, &bus));
            let _ = tx.send(job);
            self.pob = Some(tx);
        }
    }

    /// Stops Path of Building when it is no longer wanted.
    pub(super) fn follow_pob_switch(&mut self) {
        if !self.cfg.builds.pob_compare
            && let Some(tx) = self.pob.take()
        {
            let _ = tx.send(PobJob::Stop);
        }
    }

    /// What Path of Building made of the inspected item.
    pub(super) fn on_pob(&mut self, news: PobNews) {
        let Some(current) = self.check.as_ref().map(|c| c.generation) else { return };
        match news {
            PobNews::Working { generation, version } if generation == current => self.ui.update_panel(move |s| {
                if s.generation == generation {
                    for slot in s.compare.slots.iter_mut().filter(|s| !s.rows.is_empty()) {
                        slot.character = Some(CharacterDeltaView { source: pob_source(&version), rows: Vec::new(), note: "Path of Building is working it out…".into() });
                    }
                }
            }),
            PobNews::Compared { generation, version, result } if generation == current => self.ui.update_panel(move |s| {
                if s.generation == generation {
                    fill_character(&mut s.compare, &version, &result);
                }
            }),
            _ => {}
        }
    }
}

pub(super) fn pob_source(version: &str) -> String {
    if version.is_empty() { "Path of Building".into() } else { format!("Path of Building {version}") }
}

/// Puts Path of Building's numbers on the slots of `view` it compared, or its error on the
/// first slot with numbers.
fn fill_character(view: &mut CompareView, version: &str, result: &Result<Box<Comparison>, String>) {
    for slot in &mut view.slots {
        slot.character = None;
    }
    match result {
        Ok(cmp) => {
            for slot in &mut view.slots {
                if let Some(theirs) = cmp.slots.iter().find(|c| c.slot == slot.slot) {
                    let rows: Vec<CompareRow> = cmp.before.changes(&theirs.after).iter().map(character_row).collect();
                    let note = if rows.is_empty() { "No change to your character.".into() } else { String::new() };
                    slot.character = Some(CharacterDeltaView { source: pob_source(version), rows, note });
                }
            }
        }
        Err(e) => {
            if let Some(slot) = view.slots.iter_mut().find(|s| !s.rows.is_empty()) {
                slot.character = Some(CharacterDeltaView { source: pob_source(version), rows: Vec::new(), note: format!("Path of Building could not work this out: {e}") });
            }
        }
    }
}

/// A whole-character number as the comparison writes it.
pub(super) fn pob_number(unit: Unit, v: f64) -> String {
    match unit {
        Unit::Dps if v.abs() >= 1e6 => format!("{:.2}M", v / 1e6),
        Unit::Dps | Unit::Count if v.abs() >= 1000.0 => grouped(v.round()),
        Unit::Dps | Unit::PerSecond => format!("{v:.1}"),
        Unit::Count => format!("{v:.0}"),
        Unit::Percent => format!("{v:.0}%"),
        Unit::Multiplier => format!("{:+.1}%", (v - 1.0) * 100.0),
    }
}

fn grouped(v: f64) -> String {
    number(CompareStat::Armour, v)
}

fn character_row(c: &StatChange) -> CompareRow {
    let delta = c.delta();
    let change = match c.unit {
        Unit::Dps => c.percent().map_or_else(|| signed(&pob_number(c.unit, delta), delta), |p| format!("{p:+.1}%")),
        Unit::Multiplier => format!("{:+.1}%", delta * 100.0),
        _ => signed(&pob_number(c.unit, delta), delta),
    };
    CompareRow {
        label: c.label.to_owned(),
        equipped: pob_number(c.unit, c.before),
        hovered: pob_number(c.unit, c.after),
        change,
        tone: if c.better() { Tone::Good } else { Tone::Bad },
    }
}

fn signed(text: &str, v: f64) -> String {
    if v > 0.0 && !text.starts_with('+') { format!("+{text}") } else { text.to_owned() }
}

/// The build's Path of Building document with gear set `set` and the tree stage shown made the
/// active ones, and the skill set shown with them, so that Path of Building compares against what
/// the panel shows. `None` for builds
/// that did not come from Path of Building.
pub(super) fn pob_xml(b: &Build, set: usize, shown: &Shown) -> Option<String> {
    let code = b.pob_code()?;
    let mut xml = if code.trim_start().starts_with('<') { code.to_owned() } else { sextant_core::build::decode_pob_code(code.trim()).ok()? };
    if let Some(id) = b.item_sets.get(set).and_then(|s| s.id) {
        xml = set_attribute(&xml, "Items", "activeItemSet", &id.to_string());
    }
    if let Some(id) = b.extras.skill_sets.get(skill_set(b, shown).0).and_then(|s| s.id) {
        xml = set_attribute(&xml, "Skills", "activeSkillSet", &id.to_string());
    }
    if !b.trees.is_empty() {
        let (spec, _) = tree_spec(b, shown);
        xml = set_attribute(&xml, "Tree", "activeSpec", &(spec + 1).to_string());
    }
    Some(xml)
}

/// `xml` with attribute `name` of the first `<tag>` element set to `value` (added when missing).
fn set_attribute(xml: &str, tag: &str, name: &str, value: &str) -> String {
    let open = format!("<{tag}");
    let Some(start) = xml.match_indices(&open).map(|(i, _)| i).find(|&i| xml[i + open.len()..].starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/')) else {
        return xml.to_owned();
    };
    let Some(len) = xml[start..].find('>') else { return xml.to_owned() };
    let element = &xml[start..start + len];
    let key = format!("{name}=\"");
    let at = element.match_indices(&key).map(|(i, _)| i).find(|&i| element[..i].ends_with(char::is_whitespace));
    match at {
        Some(i) => {
            let value_start = start + i + key.len();
            let Some(value_len) = xml[value_start..].find('"') else { return xml.to_owned() };
            format!("{}{value}{}", &xml[..value_start], &xml[value_start + value_len..])
        }
        None => {
            let after = start + open.len();
            format!("{} {name}=\"{value}\"{}", &xml[..after], &xml[after..])
        }
    }
}

/// Work for the Path of Building thread.
#[derive(Clone, Debug)]
pub enum PobJob {
    Compare { generation: u64, game: Game, dir: Option<PathBuf>, xml: String, item: String },
    Stop,
}

/// What the Path of Building thread has to say.
#[derive(Debug)]
pub enum PobNews {
    /// Path of Building is starting or loading the build, which takes seconds.
    Working { generation: u64, version: String },
    Compared { generation: u64, version: String, result: Result<Box<Comparison>, String> },
}

/// The Path of Building thread: one PoB at a time, the build it has loaded, and only the latest
/// question answered when several are waiting.
fn run_pob(rx: &Receiver<PobJob>, bus: &Bus) {
    let mut pob: Option<Pob> = None;
    let mut loaded: Option<String> = None;
    loop {
        let mut job = match rx.recv_timeout(POB_IDLE) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                // The process goes; the next question starts it again.
                if let Some(p) = pob.as_mut() {
                    p.stop();
                }
                loaded = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        while let Ok(next) = rx.try_recv() {
            job = next;
        }
        let PobJob::Compare { generation, game, dir, xml, item } = job else { break };
        let Some(install) = locate::find(game, dir.as_deref()).into_iter().next() else { continue };
        let version = install.version.clone();
        if pob.as_ref().is_none_or(|p| p.install().root != install.root || p.install().game != game) {
            if let Some(mut old) = pob.take() {
                old.stop();
            }
            loaded = None;
            pob = crate::pob::open(install);
        }
        let Some(p) = pob.as_mut() else { continue };
        let post = |news| bus.post(Msg::Done(Done::Pob(news)));
        if loaded.as_deref() != Some(xml.as_str()) {
            post(PobNews::Working { generation, version: version.clone() });
            loaded = None;
            if let Err(e) = p.load_build(&xml) {
                post(PobNews::Compared { generation, version, result: Err(e.to_string()) });
                continue;
            }
            loaded = Some(xml);
        }
        let result = p.compare(&item, None).map(Box::new).map_err(|e| e.to_string());
        if result.is_err() {
            // Loaded again next time, in case the failure took the build with it.
            loaded = None;
        }
        post(PobNews::Compared { generation, version, result });
    }
    if let Some(mut p) = pob {
        p.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_the_game_writes_them() {
        assert_eq!(number(CompareStat::Armour, 1187.0), "1,187");
        assert_eq!(number(CompareStat::Armour, -12345.0), "-12,345");
        assert_eq!(number(CompareStat::TotalDps, 198.06), "198.1");
        assert_eq!(number(CompareStat::CritChance, 5.0), "5.00%");
        assert_eq!(number(CompareStat::FireResistance, 45.0), "45%");
    }

    #[test]
    fn rows_say_what_changes() {
        let r = row(&StatDiff { stat: CompareStat::Life, equipped: Some(92.0), hovered: Some(70.0) });
        assert_eq!((r.equipped.as_str(), r.hovered.as_str(), r.change.as_str(), r.tone), ("92", "70", "-22", Tone::Bad));
        let r = row(&StatDiff { stat: CompareStat::TotalDps, equipped: Some(100.02), hovered: Some(100.04) });
        assert_eq!((r.change.as_str(), r.tone), ("", Tone::Neutral));
        let r = row(&StatDiff { stat: CompareStat::Armour, equipped: None, hovered: Some(164.0) });
        assert_eq!((r.equipped.as_str(), r.change.as_str()), ("?", ""));
        let r = row(&StatDiff { stat: CompareStat::FireResistance, equipped: Some(10.0), hovered: Some(55.0) });
        assert_eq!((r.change.as_str(), r.tone), ("+45%", Tone::Good));
    }

    #[test]
    fn attributes_are_set_or_added_on_the_first_element_only() {
        let xml = r#"<PathOfBuilding><Items activeItemSet="1" useSecondWeaponSet="false"><ItemSet id="1"/></Items><Tree><Spec/></Tree><Items activeItemSet="9"/></PathOfBuilding>"#;
        let out = set_attribute(xml, "Items", "activeItemSet", "3");
        assert!(out.contains(r#"<Items activeItemSet="3" useSecondWeaponSet="false">"#) && out.contains(r#"<Items activeItemSet="9"/>"#), "{out}");
        let out = set_attribute(xml, "Tree", "activeSpec", "2");
        assert!(out.contains(r#"<Tree activeSpec="2"><Spec/>"#), "{out}");
        // `<ItemSet` is not `<Items`.
        let out = set_attribute(r#"<x><ItemSet id="1"/><Items/></x>"#, "Items", "activeItemSet", "1");
        assert_eq!(out, r#"<x><ItemSet id="1"/><Items activeItemSet="1"/></x>"#);
        assert_eq!(set_attribute("<x/>", "Items", "a", "1"), "<x/>");
    }

    #[test]
    fn character_rows_read_like_path_of_building() {
        let dps = StatChange { label: "Combined DPS", unit: Unit::Dps, before: 37_515_247.0, after: 36_490_349.6 };
        let r = character_row(&dps);
        assert_eq!((r.equipped.as_str(), r.hovered.as_str(), r.change.as_str(), r.tone), ("37.52M", "36.49M", "-2.7%", Tone::Bad));
        let life = StatChange { label: "Life", unit: Unit::Count, before: 4961.0, after: 5020.0 };
        let r = character_row(&life);
        assert_eq!((r.equipped.as_str(), r.hovered.as_str(), r.change.as_str(), r.tone), ("4,961", "5,020", "+59", Tone::Good));
        let res = StatChange { label: "Cold resistance", unit: Unit::Percent, before: 75.0, after: 63.0 };
        assert_eq!(character_row(&res).change, "-12%");
        let speed = StatChange { label: "Movement speed", unit: Unit::Multiplier, before: 1.2, after: 1.3 };
        assert_eq!(character_row(&speed).change, "+10.0%");
    }

    #[test]
    fn path_of_building_fills_the_slots_it_compared() {
        use sextant_pob::{SlotComparison as PobSlot, Stats};
        let mut view = CompareView {
            build: "b".into(),
            slots: vec![
                CompareSlotView { slot: "Ring 1".into(), rows: vec![CompareRow::default()], ..Default::default() },
                CompareSlotView { slot: "Ring 2".into(), rows: vec![CompareRow::default()], ..Default::default() },
            ],
            note: String::new(),
        };
        let before = Stats { life: Some(100.0), ..Stats::default() };
        let cmp = Comparison { item: "x".into(), before: before.clone(), slots: vec![PobSlot { slot: "Ring 2".into(), label: "Ring 2".into(), replaces: None, after: Stats { life: Some(150.0), ..Stats::default() } }] };
        fill_character(&mut view, "2.69.1", &Ok(Box::new(cmp)));
        assert!(view.slots[0].character.is_none());
        let ch = view.slots[1].character.as_ref().unwrap();
        assert_eq!((ch.source.as_str(), ch.rows.len(), ch.rows[0].change.as_str()), ("Path of Building 2.69.1", 1, "+50"));
        fill_character(&mut view, "", &Err("it broke".into()));
        assert!(view.slots[0].character.as_ref().unwrap().note.contains("it broke") && view.slots[1].character.is_none());
    }

    #[test]
    fn an_empty_slot_is_said() {
        let v = compare_view("Level 90 Deadeye".into(), &[], true);
        assert!(v.slots.is_empty() && v.note.contains("nothing"));
    }
}

#[cfg(test)]
pub(super) fn compare_with_set_for_bench(item: &ParsedItem, set: &sextant_core::build::ItemSet, data: &sextant_core::GameData, table: &sextant_core::modref::ModTable) -> Vec<SlotComparison> {
    compare_with_set(item, set, data, Some(table))
}
