//! "Is this an upgrade?": the inspected item against what the active build wears in the same
//! slot, stat by stat (see [`sextant_core::compare`]).

use sextant_core::compare::{CompareStat, SlotComparison, StatDiff, compare_with_set, has_slot};
use sextant_core::{Game, ParsedItem};

use super::Engine;
use super::build::{item_set, rarity};
use super::reference::Reference;
use crate::ui::model::{CompareRow, CompareSlotView, CompareView, Tone};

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
        let view = self.compare_for(&item);
        self.ui.update_panel(move |s| {
            if s.generation == generation {
                s.compare = view;
            }
        });
    }

    fn compare_for(&mut self, item: &ParsedItem) -> CompareView {
        let game: Game = item.game;
        if !has_slot(item) {
            return CompareView::default();
        }
        let Some(data) = self.g(game).data.clone() else { return CompareView::default() };
        let reference = self.reference(game);
        let shown = self.build_shown(game);
        let Some(stored) = self.builds.library.active(game) else { return CompareView::default() };
        let b = &stored.build;
        let (set, _) = item_set(b, &shown);
        let Some(gear) = b.item_sets.get(set) else { return CompareView::default() };
        let mut name = stored.name();
        if b.item_sets.len() > 1 && !gear.title.trim().is_empty() {
            name = format!("{name} · {}", gear.title.trim());
        }
        let found = compare_with_set(item, gear, &data, reference.as_deref().map(Reference::table));
        compare_view(name, &found, reference.is_some())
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
    fn an_empty_slot_is_said() {
        let v = compare_view("Level 90 Deadeye".into(), &[], true);
        assert!(v.slots.is_empty() && v.note.contains("nothing"));
    }
}
