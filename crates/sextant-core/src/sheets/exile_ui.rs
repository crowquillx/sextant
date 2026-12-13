//! Sheets built from unmodified copies of [Exile UI](https://github.com/Lailloken/Exile-UI)'s
//! data files (MIT, copyright (c) 2022 Lailloken), commit `9fe2da26` of 2026-12-03.
//!
//! Every builder returns `None` when its file does not have the expected shape, so a
//! broken file costs one sheet, never a panic. Nothing a file holds is left out except
//! where a builder's comment says so; the tests count the source entries against the rows.

use serde_json::{Map, Value};

use super::{Sheet, SheetRow, SheetTone};
use crate::game::Game;

const SOURCE_URL: &str = "https://github.com/Lailloken/Exile-UI";
const COMMIT_NOTE: &str = "Exile UI commit 9fe2da26 (2026-12-03)";

pub(super) const ANOINTS: &str = include_str!("exile_ui_anoints.json");
pub(super) const ANOINTS_2: &str = include_str!("exile_ui_anoints_2.json");
pub(super) const ESSENCES: &str = include_str!("exile_ui_essences.json");
pub(super) const TIMELESS: &str = include_str!("exile_ui_timeless_jewels.json");
pub(super) const RELICS: &str = include_str!("exile_ui_sanctum_relics.json");
pub(super) const RELICS_2: &str = include_str!("exile_ui_sanctum_relics_2.json");
pub(super) const MAPS_2: &str = include_str!("exile_ui_maps_2.json");
pub(super) const TLDR: &str = include_str!("exile_ui_tldr_tooltips.json");
pub(super) const DROP_TIERS: &str = include_str!("exile_ui_item_drop_tiers.json");
pub(super) const DROP_TIERS_2: &str = include_str!("exile_ui_item_drop_tiers_2.json");

/// The oils of PoE1 by the number Exile UI's recipes use for them, starting at 1
/// (`modules/anoints.ahk`, `vars.anoints.currencies`).
pub(super) const OILS: [&str; 14] = ["Clear", "Sepia", "Amber", "Verdant", "Teal", "Azure", "Indigo", "Violet", "Crimson", "Black", "Opalescent", "Silver", "Golden", "Prismatic"];

/// The distilled emotions of PoE2 by recipe number, from the same place.
pub(super) const EMOTIONS: [&str; 13] =
    ["Ire", "Guilt", "Greed", "Paranoia", "Envy", "Disgust", "Despair", "Fear", "Suffering", "Isolation", "Melancholy", "Ferocity", "Contempt"];

fn parse(json: &str) -> Option<Value> {
    serde_json::from_str(json.trim_start_matches('\u{feff}')).ok()
}

/// One line of display text: line breaks and runs of spaces folded into single spaces.
fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `alpine ridge` → `Alpine Ridge`. The source spells most names in lower case.
fn title_case(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut start = true;
    for c in text.chars() {
        if start && c.is_alphabetic() {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        start = c.is_whitespace() || c == '-' || c == '(';
    }
    out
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

/// Rows of a `name → {recipe, stats}` object.
fn anoint_rows(entries: &Map<String, Value>, names: &[&str]) -> Option<Vec<SheetRow>> {
    let mut rows = Vec::new();
    for (name, entry) in entries {
        if name.starts_with('_') {
            continue;
        }
        let oils = recipe(entry.get("recipe")?.as_str()?, names)?;
        rows.push(row(fold(name), vec![oils, strings(entry.get("stats")?)?.join("; ")]));
    }
    Some(rows)
}

/// PoE1 amulet anoints: notable → oils and what the notable grants.
pub(super) fn anoints_amulet(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let doc = doc.as_object()?;
    let rows = anoint_rows(doc.get("amulets")?.as_object()?, &OILS)?;
    sheet(
        Origin { id: "anoints", game: Game::Poe1, title: "Amulet anoints", file: "data/english/anoints.json" },
        dated(doc),
        &["Notable", "Oils", "Grants"],
        rows,
        &["Anoint an amulet with the three oils at Cassia to allocate the notable.", "Search by notable, by oil names or by a stat."],
    )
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

/// PoE2 amulet anoints: notable → distilled emotions.
pub(super) fn anoints_poe2(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let doc = doc.as_object()?;
    let rows = anoint_rows(doc, &EMOTIONS)?;
    sheet(
        Origin { id: "anoints", game: Game::Poe2, title: "Amulet anoints", file: "data/english/anoints 2.json" },
        dated(doc),
        &["Notable", "Distilled emotions", "Grants"],
        rows,
        &["Instill an amulet with the three distilled emotions to allocate the notable."],
    )
}

/// PoE1 essences: what each tier of each essence guarantees on each kind of item.
///
/// The source has, per essence, one entry per tier (`_tiers`): a list of item kinds and
/// the list of modifiers in the same order, or `["0"]` where the tier does not exist.
/// Kinds that get the same modifier share a row.
pub(super) fn essences(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let doc = doc.as_object()?;
    let tiers = strings(doc.get("_tiers")?)?;
    let mut rows = Vec::new();
    for (essence, per_tier) in doc {
        if essence.starts_with('_') {
            continue;
        }
        let per_tier = per_tier.as_array()?;
        if per_tier.len() != tiers.len() {
            return None;
        }
        for (tier, entry) in tiers.iter().zip(per_tier) {
            let (kinds, mods) = (strings(entry.get(0)?)?, strings(entry.get(1)?)?);
            if kinds == ["0"] {
                continue;
            }
            if kinds.len() != mods.len() {
                return None;
            }
            let name = format!("{} Essence of {}", title_case(tier), title_case(essence));
            let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
            for (kind, modifier) in kinds.into_iter().zip(mods) {
                match grouped.iter_mut().find(|(m, _)| *m == modifier) {
                    Some((_, kinds)) => kinds.push(kind),
                    None => grouped.push((modifier, vec![kind])),
                }
            }
            rows.extend(grouped.into_iter().map(|(modifier, kinds)| row(name.clone(), vec![kinds.join(", "), modifier])));
        }
    }
    sheet(
        Origin { id: "essences", game: Game::Poe1, title: "Essences", file: "data/english/essences.json" },
        format!("{COMMIT_NOTE}; the file carries no date of its own."),
        &["Essence", "Item", "Guaranteed modifier"],
        rows,
        &["The source lists the twenty upgradeable essences; essences that exist in one tier only (the ones made by corrupting an essence) are not in it.", "Modifier text is in lower case, as in the source."],
    )
}

/// Timeless jewels: the keystone each conqueror's jewel puts in place of the nearest one.
pub(super) fn timeless_keystones(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let jewels = doc.get("jewels")?.as_object()?;
    let mut rows = Vec::new();
    for (jewel, entry) in jewels {
        if jewel == "descriptions" {
            continue;
        }
        for (keystone, lines) in entry.as_object()? {
            if keystone.starts_with('_') {
                continue;
            }
            let lines = strings(lines)?;
            let (conqueror, effect) = lines.split_first()?;
            rows.push(row(title_case(keystone), vec![title_case(jewel), title_case(conqueror), effect.join("; ")]));
        }
    }
    sheet(
        Origin { id: "timeless-keystones", game: Game::Poe1, title: "Timeless jewel keystones", file: "data/english/timeless jewels.json" },
        format!("{COMMIT_NOTE}; Exile UI's seed tables are marked 3.25."),
        &["Keystone", "Jewel", "Conqueror", "Effect"],
        rows,
        &["The conqueror named on the jewel decides which keystone replaces the one in its radius."],
    )
}

/// Timeless jewels: everything a jewel can turn a notable into, with the full text where
/// the short name does not say it all.
pub(super) fn timeless_notables(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let jewels = doc.get("jewels")?.as_object()?;
    let descriptions = jewels.get("descriptions")?.as_object()?;
    let mut rows = Vec::new();
    for (jewel, entry) in jewels {
        if jewel == "descriptions" {
            continue;
        }
        for name in strings(entry.get("_decoder")?)? {
            let detail = match descriptions.get(&name) {
                Some(lines) => strings(lines)?.join("; "),
                // The short form (`maximum life: 4%`) is the whole effect.
                None => String::new(),
            };
            rows.push(row(name, vec![title_case(jewel), detail]));
        }
    }
    sheet(
        Origin { id: "timeless-notables", game: Game::Poe1, title: "Timeless jewel notables", file: "data/english/timeless jewels.json" },
        format!("{COMMIT_NOTE}; Exile UI's seed tables are marked 3.25."),
        &["Result", "Jewel", "Details"],
        rows,
        &[
            "What a notable in the jewel's radius can become; which notable becomes what depends on the jewel's seed.",
            "The per-seed tables (about 30 MB in Exile UI) are not included, so a seed cannot be looked up here.",
        ],
    )
}

/// Timeless jewels: the notables within reach of each jewel socket, named after the
/// keystone next to it.
///
/// Not carried over: the file's flat `notables` list. It names 745 notables, the 286 that
/// appear here and 459 that no socket reaches, and says nothing else about them.
pub(super) fn timeless_sockets(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let mut rows = Vec::new();
    for (socket, entry) in doc.get("sockets")?.as_object()? {
        let position = format!("{}, {}", entry.get("x")?.as_str()?, entry.get("y")?.as_str()?);
        let nodes = strings(entry.get("nodes")?)?;
        rows.push(row(fold(socket), vec![nodes.join("; "), nodes.len().to_string(), position]));
    }
    sheet(
        Origin { id: "timeless-sockets", game: Game::Poe1, title: "Timeless jewel sockets", file: "data/english/timeless jewels.json" },
        format!("{COMMIT_NOTE}; Exile UI's seed tables are marked 3.25."),
        &["Socket (nearest keystone)", "Notables in radius", "Count", "Position on the tree (x, y; 0 to 1)"],
        rows,
        &[],
    )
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

/// PoE2 endgame areas and their bosses.
pub(super) fn maps_poe2(json: &str) -> Option<Sheet> {
    let doc = parse(json)?;
    let mut rows = Vec::new();
    for (id, entry) in doc.get("maps")?.as_object()? {
        let name = title_case(&fold(entry.get("name")?.as_str()?));
        let boss = entry.get("boss").and_then(Value::as_str).map(fold).filter(|b| !b.is_empty());
        let mut r = row(name, vec![boss.as_deref().map(title_case).unwrap_or_else(|| "none listed".to_string()), id.clone()]);
        if boss.is_some() {
            r.tag = Some("boss".to_string());
        }
        rows.push(r);
    }
    rows.sort_by(|a, b| a.label.cmp(&b.label));
    sheet(
        Origin { id: "maps", game: Game::Poe2, title: "Maps and their bosses", file: "data/english/maps 2.json" },
        format!("{COMMIT_NOTE}; the file carries no date of its own."),
        &["Area", "Boss", "Game id"],
        rows,
        &[
            "Boss names are the short ones Exile UI uses; a number after a name (Arbiter2) marks a second version of the fight.",
            "The source has no layout or reward notes, and nothing comparable for Path of Exile 1 maps.",
        ],
    )
}

fn tooltips(json: &str, key: &str) -> Option<Value> {
    parse(json)?.get(key).cloned()
}

/// PoE1 eldritch altar choices as Exile UI abbreviates them. The source lists the lines
/// of each choice without their numbers.
pub(super) fn eldritch_altars(json: &str) -> Option<Sheet> {
    let groups = tooltips(json, "eldritch altars")?;
    let mut rows = Vec::new();
    for (group, target, tone) in [("player", "Player", SheetTone::Caution), ("boss", "Map boss", SheetTone::Neutral), ("minions", "Eldritch minions", SheetTone::Neutral)] {
        for entry in groups.get(group)?.as_array()? {
            let text = entry.get(0)?.as_str()?.lines().map(fold).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ");
            let mut r = row(text, vec![fold(entry.get(1)?.as_str()?), target.to_string()]);
            r.tone = Some(tone);
            r.tag = Some(target.to_lowercase());
            rows.push(r);
        }
    }
    sheet(
        Origin { id: "eldritch-altars", game: Game::Poe1, title: "Eldritch altar modifiers", file: "data/english/TLDR-tooltips.json" },
        format!("{COMMIT_NOTE}; the file carries no date of its own."),
        &["Modifier lines", "Short", "Applies to"],
        rows,
        &["The top half of an altar choice: what the player, the map boss or the eldritch minions get. Numbers are left out by the source."],
    )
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

/// Drop tier of every unique item, as Exile UI's item check labels them.
pub(super) fn drop_tiers(json: &str, game: Game) -> Option<Sheet> {
    let doc = parse(json)?;
    let mut rows = Vec::new();
    for (name, tier) in doc.as_object()? {
        let tier = fold(tier.as_str()?);
        let mut r = row(fold(name), vec![tier.clone()]);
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
        &["Labels are Exile UI's own: a T-number for uniques of the general drop pool, otherwise where the unique comes from (League, Boss, Pinnacle, Uber, Recipe, vaal, Limited) or Retired."],
    )
}

/// Every Exile UI sheet of a game except the Betrayal ones, which `sheets.rs` builds.
pub(super) fn all(game: Game) -> Vec<Sheet> {
    let built: Vec<Option<Sheet>> = match game {
        Game::Poe1 => vec![
            anoints_amulet(ANOINTS),
            anoints_ring(ANOINTS),
            essences(ESSENCES),
            timeless_keystones(TIMELESS),
            timeless_notables(TIMELESS),
            timeless_sockets(TIMELESS),
            relics(RELICS, Game::Poe1),
            eldritch_altars(TLDR),
            vaal_side_areas(TLDR),
            drop_tiers(DROP_TIERS, Game::Poe1),
        ],
        Game::Poe2 => vec![anoints_poe2(ANOINTS_2), relics(RELICS_2, Game::Poe2), maps_poe2(MAPS_2), drop_tiers(DROP_TIERS_2, Game::Poe2)],
    };
    built.into_iter().flatten().collect()
}
