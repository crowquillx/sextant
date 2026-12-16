//! Sheets built from unmodified copies of [Exile UI](https://github.com/Lailloken/Exile-UI)'s
//! data files (MIT, copyright (c) 2022 Lailloken), commit `9685d011` of 2026-12-13: what the
//! game's own data does not say, or says in words that need explaining.
//!
//! Every builder returns `None` when its file does not have the expected shape, so a
//! broken file costs one sheet, never a panic. Nothing a file holds is left out except
//! where a builder's comment says so; the tests count the source entries against the rows.

use serde_json::{Map, Value};

use super::{Sheet, SheetRow, SheetTone};
use crate::game::Game;

const SOURCE_URL: &str = "https://github.com/Lailloken/Exile-UI";
const COMMIT_NOTE: &str = "Exile UI commit 9685d011 (2026-12-13)";

pub(super) const ANOINTS: &str = include_str!("exile_ui_anoints.json");
pub(super) const RELICS: &str = include_str!("exile_ui_sanctum_relics.json");
pub(super) const RELICS_2: &str = include_str!("exile_ui_sanctum_relics_2.json");
pub(super) const TLDR: &str = include_str!("exile_ui_tldr_tooltips.json");
pub(super) const DROP_TIERS: &str = include_str!("exile_ui_item_drop_tiers.json");
pub(super) const DROP_TIERS_2: &str = include_str!("exile_ui_item_drop_tiers_2.json");

/// The oils of PoE1 by the number Exile UI's recipes use for them, starting at 1
/// (`modules/anoints.ahk`, `vars.anoints.currencies`).
pub(super) const OILS: [&str; 14] = ["Clear", "Sepia", "Amber", "Verdant", "Teal", "Azure", "Indigo", "Violet", "Crimson", "Black", "Opalescent", "Silver", "Golden", "Prismatic"];

fn parse(json: &str) -> Option<Value> {
    serde_json::from_str(json.trim_start_matches('\u{feff}')).ok()
}

/// One line of display text: line breaks and runs of spaces folded into single spaces.
fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|v| v.as_str().map(fold)).collect()
}

fn row(label: impl Into<String>, cells: Vec<String>) -> SheetRow {
    SheetRow { label: label.into(), cells, tone: None, tag: None }
}

/// Which sheet a table becomes and the Exile UI file it was read from.
struct Origin<'a> {
    id: &'a str,
    game: Game,
    title: &'a str,
    file: &'a str,
}

fn sheet(origin: Origin, version_note: String, columns: &[&str], rows: Vec<SheetRow>, notes: &[&str]) -> Option<Sheet> {
    let Origin { id, game, title, file } = origin;
    if rows.is_empty() {
        return None;
    }
    Some(Sheet {
        id: id.to_string(),
        game,
        title: title.to_string(),
        category: String::new(),
        source: format!("Exile UI by Lailloken, {file}"),
        source_url: SOURCE_URL.to_string(),
        license: "MIT".to_string(),
        version_note,
        columns: columns.iter().map(|c| c.to_string()).collect(),
        rows,
        notes: notes.iter().map(|n| n.to_string()).collect(),
    })
}

fn dated(doc: &Map<String, Value>) -> String {
    match doc.get("_timestamp").and_then(Value::as_str) {
        Some(stamp) => format!("Exile UI data of {stamp}; {COMMIT_NOTE}."),
        None => format!("{COMMIT_NOTE}; the file carries no date of its own."),
    }
}

/// `"1, 10, 10"` → `Clear + Black + Black`. `None` when a number is not in `names`.
fn recipe(text: &str, names: &[&str]) -> Option<String> {
    let parts: Option<Vec<&str>> = text.split(',').map(|n| n.trim().parse::<usize>().ok().and_then(|n| names.get(n.checked_sub(1)?).copied())).collect();
    let parts = parts?;
    if parts.is_empty() { None } else { Some(parts.join(" + ")) }
}

/// PoE1 ring anoints: two oils → Blight tower enchantment.
pub(super) fn anoints_ring(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let doc = doc.as_object()?;
    let mut rows = Vec::new();
    for entry in doc.get("rings")?.as_array()? {
        let oils = recipe(entry.get("recipe")?.as_str()?, &OILS)?;
        rows.push(row(strings(entry.get("stats")?)?.join("; "), vec![oils]));
    }
    sheet(Origin { id: "anoints-rings", game: Game::Poe1, title: "Ring anoints (Blight towers)", file: "data/english/anoints.json" }, dated(doc), &["Tower enchantment", "Oils"], rows, &[])
}

/// Relic modifiers of the Forbidden Sanctum (PoE1) or the Trial of the Sekhemas (PoE2).
/// The source maps each modifier text to the short label Exile UI groups it under and,
/// for percentage modifiers, a `%` unit.
pub(super) fn relics(json: &str, game: Game) -> Option<Sheet> {
    let doc = parse(json)?;
    let mut rows = Vec::new();
    for (text, entry) in doc.as_object()? {
        let entry = strings(entry)?;
        let (short, unit) = (entry.first()?.clone(), entry.get(1).cloned().unwrap_or_default());
        let (area, effect) = short.split_once(':').map(|(a, e)| (a.trim().to_string(), e.trim().to_string())).unwrap_or((String::new(), short.clone()));
        let mut r = row(fold(text), vec![effect, area.clone(), unit]);
        r.tag = (!area.is_empty()).then_some(area);
        rows.push(r);
    }
    let (id, title, file, note) = match game {
        Game::Poe1 => ("sanctum-relics", "Sanctum relic modifiers", "data/english/[sanctum] relics.json", "Modifiers relics of the Forbidden Sanctum can have, grouped by what they act on."),
        Game::Poe2 => ("trial-relics", "Trial of the Sekhemas relic modifiers", "data/english/[sanctum] relics 2.json", "Modifiers relics of the Trial of the Sekhemas can have, grouped by what they act on."),
    };
    sheet(Origin { id, game, title, file }, format!("{COMMIT_NOTE}; the file carries no date of its own."), &["Modifier", "Short", "Acts on", "Unit"], rows, &[note, "The source has no table of afflictions or boons."])
}

fn tooltips(json: &str, key: &str) -> Option<Value> {
    parse(json)?.get(key).cloned()
}

/// PoE1 Vaal side area modifiers as Exile UI abbreviates them.
pub(super) fn vaal_side_areas(json: &str) -> Option<Sheet> {
    let entries = tooltips(json, "vaal side areas")?;
    let mut rows = Vec::new();
    for (text, entry) in entries.as_object()? {
        let short = entry.get(0)?.as_str()?.lines().map(fold).collect::<Vec<_>>().join(" / ");
        let group = fold(entry.get(1)?.as_str()?);
        let mut r = row(fold(text), vec![short, group.clone()]);
        r.tone = Some(match group.as_str() {
            "player" => SheetTone::Caution,
            "vessel" => SheetTone::Good,
            _ => SheetTone::Neutral,
        });
        r.tag = Some(group);
        rows.push(r);
    }
    sheet(
        Origin { id: "vaal-side-areas", game: Game::Poe1, title: "Vaal side area modifiers", file: "data/english/TLDR-tooltips.json" },
        format!("{COMMIT_NOTE}; the file carries no date of its own."),
        &["Modifier", "Short", "Affects"],
        rows,
        &["Modifiers shown when entering a Vaal side area, and what its Vaal Vessel can hold. Numbers are left out by the source."],
    )
}

/// Names the source misspells, and what the items are called.
const MISSPELT: [(&str, &str); 1] = [("Horns of Bynden", "Horns of Brynden")];

/// Drop tier of the unique items, as Exile UI's item check labels them.
pub(super) fn drop_tiers(json: &str, game: Game) -> Option<Sheet> {
    let doc = parse(json)?;
    let mut rows = Vec::new();
    for (name, tier) in doc.as_object()? {
        let tier = fold(tier.as_str()?);
        let name = fold(name);
        let name = MISSPELT.iter().find(|(wrong, _)| *wrong == name).map_or(name, |(_, right)| right.to_string());
        let mut r = row(name, vec![tier.clone()]);
        // Can no longer drop: worth a second look before pricing or chasing it.
        r.tone = (tier == "Retired").then_some(SheetTone::Caution);
        r.tag = Some(tier);
        rows.push(r);
    }
    let file = match game {
        Game::Poe1 => "data/global/item drop-tiers.json",
        Game::Poe2 => "data/global/item drop-tiers 2.json",
    };
    sheet(
        Origin { id: "unique-tiers", game, title: "Unique item drop tiers", file },
        format!("{COMMIT_NOTE}; the file carries no date of its own."),
        &["Unique", "Tier"],
        rows,
        &[
            "Labels are Exile UI's own: a T-number for uniques of the general drop pool, otherwise where the unique comes from (League, Boss, Pinnacle, Uber, Recipe, vaal, Limited) or Retired.",
            "Not complete: a unique that is missing here has no label from Exile UI yet.",
        ],
    )
}

/// Every Exile UI sheet of a game except the Betrayal ones, which `sheets.rs` builds.
pub(super) fn all(game: Game) -> Vec<Sheet> {
    let built: Vec<Option<Sheet>> = match game {
        Game::Poe1 => vec![anoints_ring(ANOINTS), relics(RELICS, Game::Poe1), vaal_side_areas(TLDR), drop_tiers(DROP_TIERS, Game::Poe1)],
        Game::Poe2 => vec![relics(RELICS_2, Game::Poe2), drop_tiers(DROP_TIERS_2, Game::Poe2)],
    };
    built.into_iter().flatten().collect()
}
