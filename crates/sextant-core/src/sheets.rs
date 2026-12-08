//! Static reference sheets ("cheat sheets") the overlay can show as tables.
//!
//! None of the game data here was written from memory. Every sheet names where it comes
//! from, under which licence, and which game version or source revision it reflects:
//!
//! * The Immortal Syndicate (Betrayal) rewards, anoints, essences, timeless jewels, relic
//!   modifiers, eldritch altars, Vaal side areas, PoE2 map bosses and unique drop tiers are
//!   read from unmodified copies of [Exile UI](https://github.com/Lailloken/Exile-UI)'s
//!   data files (MIT); see the `exile_ui` submodule.
//! * The other sheets are tables written from pages of the Path of Exile Wiki and the
//!   Path of Exile 2 Wiki, whose text is **CC BY-NC-SA 3.0**. They live in their own
//!   file under that licence (`sheets/wiki_cc_by_nc_sa.json`) and are only compiled in
//!   with the default `wiki-sheets` feature; show [`Sheet::source`] and
//!   [`Sheet::license`] next to them.
//! * The Labyrinth's layout changes every day and is published as images by
//!   poelab.com. It is not scraped; [`lab_url`] gives the page to open in a browser.
//!
//! [`search_sheets`] finds rows across all of them.
//!
//! See `sheets/README.md` and the workspace `NOTICE.md`.

use crate::game::Game;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;

mod exile_ui;
mod search;

pub use search::{SheetHit, search_all_sheets, search_sheets};

/// How a row should be emphasised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetTone {
    /// A plain gain.
    Good,
    /// Nothing special.
    Neutral,
    /// Needs a decision or care (for example a choice that cannot be undone).
    Caution,
}

/// One row of a sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetRow {
    /// Content of the first column.
    pub label: String,
    /// Content of the remaining columns, one per entry of [`Sheet::columns`] after the first.
    pub cells: Vec<String>,
    /// Optional emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<SheetTone>,
    /// Optional short marker to show beside the row (`permanent choice`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
}

/// A reference table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sheet {
    /// Stable identifier, unique within a game (`betrayal`, `bandits`, …).
    pub id: String,
    /// Game the sheet is about.
    pub game: Game,
    /// Title to display.
    pub title: String,
    /// Group to list the sheet under: `Crafting`, `League mechanics`, `Maps`, `Campaign`, `Items`.
    #[serde(default)]
    pub category: String,
    /// Where the data comes from (project or wiki page), for display.
    pub source: String,
    /// Link to the source.
    pub source_url: String,
    /// Licence of the sheet's data (`MIT`, `CC BY-NC-SA 3.0`).
    #[serde(default)]
    pub license: String,
    /// Which game version or source revision the data reflects.
    pub version_note: String,
    /// Column headings, the first one being the heading of the row labels.
    pub columns: Vec<String>,
    /// Rows; every row has `columns.len() - 1` cells.
    pub rows: Vec<SheetRow>,
    /// Remarks to show under the table.
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Copy of Exile UI's `data/english/Betrayal.json` (MIT).
const EXILE_UI_BETRAYAL: &str = include_str!("sheets/exile_ui_betrayal.json");

/// Tables written from wiki pages (CC BY-NC-SA 3.0).
#[cfg(feature = "wiki-sheets")]
const WIKI_SHEETS: &str = include_str!("sheets/wiki_cc_by_nc_sa.json");

/// Syndicate divisions in the order the game shows them, as spelled in the source.
const DIVISIONS: [&str; 4] = ["transportation", "fortification", "research", "intervention"];

fn capitalised(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Display name of a Syndicate member from the source's lower-case key.
fn member_name(key: &str) -> String {
    match key {
        // The source abbreviates this one.
        "it" => "It That Fled".to_string(),
        other => capitalised(other),
    }
}

/// Builds a Betrayal sheet from Exile UI's data: `variant` 0 is the normal game, 1 is
/// Ruthless. Returns `None` when the data does not have the expected shape.
fn betrayal_sheet(json: &str, variant: usize) -> Option<Sheet> {
    let doc: Value = serde_json::from_str(json.trim_start_matches('\u{feff}')).ok()?;
    let members = doc.as_object()?;
    let timestamp = members.get("_timestamp").and_then(Value::as_str).unwrap_or("unknown date");
    let mut rows = Vec::new();
    for (key, member) in members {
        let Some(rewards) = member.get("rewards").and_then(Value::as_object) else { continue };
        let cells: Option<Vec<String>> = DIVISIONS
            .iter()
            .map(|division| {
                let text = rewards.get(*division)?.get(variant)?.as_str()?;
                Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
            })
            .collect();
        rows.push(SheetRow { label: member_name(key), cells: cells?, tone: None, tag: None });
    }
    if rows.is_empty() {
        return None;
    }
    rows.sort_by(|a, b| a.label.cmp(&b.label));
    let ruthless = variant == 1;
    Some(Sheet {
        id: if ruthless { "betrayal-ruthless" } else { "betrayal" }.to_string(),
        game: Game::Poe1,
        title: if ruthless { "Immortal Syndicate rewards (Ruthless)" } else { "Immortal Syndicate rewards" }.to_string(),
        category: String::new(),
        source: "Exile UI by Lailloken, data/english/Betrayal.json".to_string(),
        source_url: "https://github.com/Lailloken/Exile-UI".to_string(),
        license: "MIT".to_string(),
        version_note: format!("Exile UI data of {timestamp}; its changelog describes it as updated for Path of Exile 3.30."),
        columns: std::iter::once("Member".to_string()).chain(DIVISIONS.iter().map(|d| capitalised(d))).collect(),
        rows,
        notes: Vec::new(),
    })
}

#[cfg(feature = "wiki-sheets")]
fn wiki_sheets() -> Vec<Sheet> {
    #[derive(Deserialize)]
    struct WikiFile {
        license: String,
        sheets: Vec<Sheet>,
    }
    match serde_json::from_str::<WikiFile>(WIKI_SHEETS) {
        Ok(file) => file
            .sheets
            .into_iter()
            .map(|mut sheet| {
                sheet.license = file.license.clone();
                sheet
            })
            .collect(),
        // The embedded file is checked by the tests; a broken one simply yields no sheets.
        Err(_) => Vec::new(),
    }
}

#[cfg(not(feature = "wiki-sheets"))]
fn wiki_sheets() -> Vec<Sheet> {
    Vec::new()
}

/// Group of a built-in sheet, by id.
fn category_of(id: &str) -> &'static str {
    match id {
        "anoints" | "anoints-rings" | "essences" | "vendor-recipes" => "Crafting",
        "maps" | "eldritch-altars" | "vaal-side-areas" => "Maps",
        "bandits" | "lab-trials" | "permanent-bonuses" => "Campaign",
        "unique-tiers" => "Items",
        _ => "League mechanics",
    }
}

impl Sheet {
    /// The first row with this label, compared without regard to case.
    pub fn row(&self, label: &str) -> Option<&SheetRow> {
        self.rows.iter().find(|r| r.label.eq_ignore_ascii_case(label))
    }

    /// True when any row carries a tone or a tag, so a view knows to make room for them.
    pub fn has_emphasis(&self) -> bool {
        self.rows.iter().any(|r| r.tone.is_some() || r.tag.is_some())
    }

    /// One line naming source and licence, to show under the sheet:
    /// `Exile UI by Lailloken, data/english/anoints.json (MIT)`.
    pub fn attribution(&self) -> String {
        format!("{} ({})", self.source, self.license)
    }
}

fn all_sheets() -> &'static [Vec<Sheet>; 2] {
    static SHEETS: OnceLock<[Vec<Sheet>; 2]> = OnceLock::new();
    SHEETS.get_or_init(|| {
        let mut poe1: Vec<Sheet> = (0..2).filter_map(|variant| betrayal_sheet(EXILE_UI_BETRAYAL, variant)).collect();
        poe1.extend(exile_ui::all(Game::Poe1));
        let mut poe2 = exile_ui::all(Game::Poe2);
        for sheet in wiki_sheets() {
            match sheet.game {
                Game::Poe1 => poe1.push(sheet),
                Game::Poe2 => poe2.push(sheet),
            }
        }
        for sheet in poe1.iter_mut().chain(poe2.iter_mut()) {
            if sheet.category.is_empty() {
                sheet.category = category_of(&sheet.id).to_string();
            }
        }
        [poe1, poe2]
    })
}

/// The reference sheets of a game, parsed from the embedded data on first use.
pub fn sheets(game: Game) -> &'static [Sheet] {
    let all = all_sheets();
    match game {
        Game::Poe1 => &all[0],
        Game::Poe2 => &all[1],
    }
}

/// The sheet of a game with the given [`Sheet::id`].
pub fn sheet(game: Game, id: &str) -> Option<&'static Sheet> {
    sheets(game).iter().find(|s| s.id == id)
}

/// The four difficulties of the Path of Exile 1 Labyrinth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabDifficulty {
    /// The Labyrinth (after the six trials of Acts 1 to 3).
    Normal,
    /// The Cruel Labyrinth.
    Cruel,
    /// The Merciless Labyrinth.
    Merciless,
    /// The Eternal Labyrinth ("Uber Lab").
    Eternal,
}

impl LabDifficulty {
    /// All difficulties in order.
    pub const ALL: [LabDifficulty; 4] = [LabDifficulty::Normal, LabDifficulty::Cruel, LabDifficulty::Merciless, LabDifficulty::Eternal];

    /// Name to display.
    pub fn label(self) -> &'static str {
        match self {
            LabDifficulty::Normal => "Normal Labyrinth",
            LabDifficulty::Cruel => "Cruel Labyrinth",
            LabDifficulty::Merciless => "Merciless Labyrinth",
            LabDifficulty::Eternal => "Eternal Labyrinth",
        }
    }
}

/// Front page of poelab.com, which publishes the daily Labyrinth layouts.
pub const LAB_HOME_URL: &str = "https://www.poelab.com/";

/// The poelab.com page showing today's layout of a Labyrinth difficulty, to be opened
/// in a browser. Nothing is downloaded from that site by Sextant.
///
/// The permanent links are the ones the MIT-licensed
/// [exile-leveling](https://github.com/HeartofPhos/exile-leveling) project uses
/// (`web/src/components/FragmentStep/Fragment/index.tsx`, commit `d6951db0`). The site
/// refuses automated requests, so they could not be re-checked from here; if one stops
/// working, [`LAB_HOME_URL`] links to all four.
pub fn lab_url(difficulty: LabDifficulty) -> &'static str {
    match difficulty {
        LabDifficulty::Normal => "https://www.poelab.com/gtgax",
        LabDifficulty::Cruel => "https://www.poelab.com/r8aws",
        LabDifficulty::Merciless => "https://www.poelab.com/riikv",
        LabDifficulty::Eternal => "https://www.poelab.com/wfbra",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_sheet_is_well_formed() {
        for game in Game::ALL {
            let mut ids = HashSet::new();
            for s in sheets(game) {
                assert_eq!(s.game, game, "{}", s.id);
                assert!(ids.insert(s.id.as_str()), "duplicate id {}", s.id);
                assert!(!s.id.is_empty() && s.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{}", s.id);
                for (what, text) in [("title", &s.title), ("source", &s.source), ("license", &s.license), ("version note", &s.version_note)] {
                    assert!(!text.trim().is_empty(), "{}: empty {what}", s.id);
                }
                assert!(s.source_url.starts_with("https://"), "{}", s.id);
                assert!(s.columns.len() >= 2 && s.columns.iter().all(|c| !c.trim().is_empty()), "{}", s.id);
                assert!(!s.rows.is_empty(), "{}", s.id);
                for row in &s.rows {
                    assert!(!row.label.trim().is_empty(), "{}", s.id);
                    assert_eq!(row.cells.len(), s.columns.len() - 1, "{}: row {}", s.id, row.label);
                    // The first cell after the label always carries something.
                    assert!(!row.cells[0].trim().is_empty(), "{}: row {}", s.id, row.label);
                    assert!(row.tag.as_ref().is_none_or(|t| !t.trim().is_empty()), "{}: row {}", s.id, row.label);
                    for text in std::iter::once(&row.label).chain(&row.cells) {
                        assert_eq!(text.trim(), text, "{}: stray whitespace in {text:?}", s.id);
                        // No wiki or source markup may leak through.
                        for bad in ["{{", "}}", "[[", "]]", "<br", "\n", "'''"] {
                            assert!(!text.contains(bad), "{}: markup {bad:?} in {text:?}", s.id);
                        }
                    }
                }
                assert!(s.notes.iter().all(|n| !n.trim().is_empty()), "{}", s.id);
                assert!(["Crafting", "League mechanics", "Maps", "Campaign", "Items"].contains(&s.category.as_str()), "{}: category {:?}", s.id, s.category);
                assert_eq!(s.attribution(), format!("{} ({})", s.source, s.license));
            }
        }
    }

    #[test]
    fn betrayal_comes_from_the_exile_ui_data() {
        let s = sheet(Game::Poe1, "betrayal").unwrap();
        assert_eq!(s.columns, ["Member", "Transportation", "Fortification", "Research", "Intervention"]);
        assert_eq!(s.license, "MIT");
        assert!(s.version_note.contains("3.30") && s.version_note.contains("2026-11-18"));
        // The seventeen Syndicate members, alphabetically.
        assert_eq!(s.rows.len(), 17);
        assert!(s.rows.windows(2).all(|w| w[0].label < w[1].label));
        assert!(s.rows.iter().any(|r| r.label == "It That Fled"));
        // Spot checks against the copied file, line breaks folded into spaces.
        let row = |name: &str| s.rows.iter().find(|r| r.label == name).unwrap();
        assert_eq!(row("Aisling").cells, ["double-veiled items", "crafting bench: veiled exalt", "crafting bench: veiled chaos", "trapped chest: unique gloves"]);
        assert_eq!(row("Gravicius").cells[2], "trade 1 div card for a random one");
        assert_eq!(row("Vorici").cells[1], "apply jeweller's / chromes / fusings to your item");

        let ruthless = sheet(Game::Poe1, "betrayal-ruthless").unwrap();
        assert_eq!(ruthless.rows.len(), 17);
        let aisling = ruthless.rows.iter().find(|r| r.label == "Aisling").unwrap();
        assert_eq!(aisling.cells, ["boots", "trapped chest: boots", "timed crafting: boots", "trapped chest: gloves"]);
        assert!(sheet(Game::Poe2, "betrayal").is_none());
    }

    #[test]
    fn malformed_betrayal_data_yields_no_sheet() {
        assert!(betrayal_sheet("nope", 0).is_none());
        assert!(betrayal_sheet("{}", 0).is_none());
        assert!(betrayal_sheet(r#"{"_timestamp":"x","a":{"rewards":{"transportation":["only one"]}}}"#, 0).is_none());
        assert!(betrayal_sheet(EXILE_UI_BETRAYAL, 2).is_none());
        let ok = r#"{"a":{"rewards":{"transportation":["t"],"fortification":["f"],"research":["r\nr"],"intervention":["i"]}}}"#;
        let s = betrayal_sheet(ok, 0).unwrap();
        assert_eq!((s.rows[0].label.as_str(), s.rows[0].cells[2].as_str()), ("A", "r r"));
        assert!(s.version_note.contains("unknown date"));
    }

    #[cfg(feature = "wiki-sheets")]
    #[test]
    fn wiki_sheets_are_present_and_marked_with_their_licence() {
        let poe1: Vec<&str> = sheets(Game::Poe1).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            poe1,
            [
                "betrayal",
                "betrayal-ruthless",
                "anoints",
                "anoints-rings",
                "essences",
                "timeless-keystones",
                "timeless-notables",
                "timeless-sockets",
                "sanctum-relics",
                "eldritch-altars",
                "vaal-side-areas",
                "unique-tiers",
                "bandits",
                "lab-trials",
                "vendor-recipes"
            ]
        );
        let poe2: Vec<&str> = sheets(Game::Poe2).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(poe2, ["anoints", "trial-relics", "maps", "unique-tiers", "permanent-bonuses"]);
        const WIKI: [&str; 4] = ["bandits", "lab-trials", "vendor-recipes", "permanent-bonuses"];
        // Everything that is not from the wikis is MIT, so a build without the feature has no CC data.
        for s in Game::ALL.iter().flat_map(|g| sheets(*g)).filter(|s| !WIKI.contains(&s.id.as_str())) {
            assert_eq!(s.license, "MIT", "{}", s.id);
            assert!(s.source.starts_with("Exile UI by Lailloken, data/") && s.source_url == "https://github.com/Lailloken/Exile-UI", "{}", s.id);
        }
        for s in Game::ALL.iter().flat_map(|g| sheets(*g)).filter(|s| WIKI.contains(&s.id.as_str())) {
            assert_eq!(s.license, "CC BY-NC-SA 3.0", "{}", s.id);
            assert!(s.source.contains("Wiki") && s.source_url.contains("wiki.net/wiki/"), "{}", s.id);
        }
        // The file itself states its licence and attribution.
        let file: Value = serde_json::from_str(WIKI_SHEETS).unwrap();
        assert_eq!(file["license"], "CC BY-NC-SA 3.0");
        assert!(file["attribution"].as_str().unwrap().contains("poewiki.net"));

        let bandits = sheet(Game::Poe1, "bandits").unwrap();
        assert_eq!(bandits.rows.len(), 4);
        assert_eq!(bandits.rows[3].cells[0], "1 Passive Skill Point");
        let trials = sheet(Game::Poe1, "lab-trials").unwrap();
        let per_lab = |lab: &str| trials.rows.iter().filter(|r| r.cells[0] == lab).count();
        assert_eq!((per_lab("Normal"), per_lab("Cruel"), per_lab("Merciless"), per_lab("Eternal")), (6, 3, 3, 6));
        let bonuses = sheet(Game::Poe2, "permanent-bonuses").unwrap();
        let spirit: Vec<&str> = bonuses.rows.iter().filter(|r| r.cells[2].contains("Spirit")).map(|r| r.cells[2].as_str()).collect();
        assert_eq!(spirit, ["+30 to Spirit", "+30 to Spirit", "+40 to Spirit"]);
        assert_eq!(bonuses.rows.iter().filter(|r| r.cells[2].contains("Resistance") && r.tone == Some(SheetTone::Good)).count(), 3);
        assert!(bonuses.rows.iter().any(|r| r.tone == Some(SheetTone::Caution) && r.tag.as_deref() == Some("permanent choice")));
    }

    fn source(json: &str) -> Value {
        serde_json::from_str(json.trim_start_matches('\u{feff}')).unwrap()
    }

    #[test]
    fn anoints_keep_every_source_entry() {
        let src = source(exile_ui::ANOINTS);
        let s = sheet(Game::Poe1, "anoints").unwrap();
        assert_eq!(s.rows.len(), src["amulets"].as_object().unwrap().len());
        assert_eq!(s.rows.len(), 472);
        assert_eq!(s.columns, ["Notable", "Oils", "Grants"]);
        assert!(s.version_note.contains("2026-11-12"));
        // Recipe numbers are positions in Exile UI's oil list, starting at 1.
        assert_eq!(s.row("Acrimony").unwrap().cells, ["Clear + Black + Black", "+15% to Damage-over-Time Multiplier"]);
        assert_eq!(s.row("adaptive steel").unwrap().cells[0], "Prismatic + Black + Black");
        assert_eq!(s.row("Acuity").unwrap().cells[1], "6% increased Attack Speed; +100 to Accuracy; 20% increased Accuracy");
        // Every stat line of every notable is in its row.
        for (name, entry) in src["amulets"].as_object().unwrap() {
            let row = s.row(name.trim()).unwrap();
            for stat in entry["stats"].as_array().unwrap() {
                let stat = stat.as_str().unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(row.cells[1].contains(&stat), "{name}: {stat}");
            }
            assert_eq!(row.cells[0].split(" + ").count(), 3, "{name}");
        }

        let rings = sheet(Game::Poe1, "anoints-rings").unwrap();
        assert_eq!(rings.rows.len(), src["rings"].as_array().unwrap().len());
        assert_eq!(rings.row("your Chilling Towers deal 25% increased Damage").unwrap().cells, ["Clear + Clear"]);
        assert!(rings.rows.iter().all(|r| r.cells[0].split(" + ").count() == 2));

        let src2 = source(exile_ui::ANOINTS_2);
        let poe2 = sheet(Game::Poe2, "anoints").unwrap();
        assert_eq!(poe2.rows.len(), src2.as_object().unwrap().len() - 1);
        assert_eq!(poe2.rows.len(), 873);
        assert_eq!(poe2.row("Abasement").unwrap().cells[0], "Paranoia + Despair + Fear");
        assert_eq!(poe2.row("Acceleration").unwrap().cells, ["Fear + Envy + Disgust", "3% increased Movement Speed; 10% increased Skill Speed"]);
        assert!(poe2.version_note.contains("2026-06-22"));
        // A recipe number outside the list is refused rather than guessed.
        assert!(exile_ui::anoints_amulet(r#"{"amulets":{"X":{"recipe":"1, 15, 2","stats":["s"]}}}"#).is_none());
        assert!(exile_ui::anoints_amulet(r#"{"amulets":{"X":{"recipe":"0, 1, 2","stats":["s"]}}}"#).is_none());
        assert!(exile_ui::anoints_poe2("[]").is_none());
    }

    #[test]
    fn essences_keep_every_tier_and_item_kind() {
        let src = source(exile_ui::ESSENCES);
        let s = sheet(Game::Poe1, "essences").unwrap();
        let tiers: Vec<&str> = src["_tiers"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
        assert_eq!(tiers.len(), 7);
        let mut pairs = 0;
        for (essence, per_tier) in src.as_object().unwrap().iter().filter(|(k, _)| !k.starts_with('_')) {
            for (tier, entry) in tiers.iter().zip(per_tier.as_array().unwrap()) {
                let kinds = entry[0].as_array().unwrap();
                if kinds.len() == 1 && kinds[0] == "0" {
                    continue;
                }
                let prefix = format!("{tier} essence of {essence}");
                let rows: Vec<&SheetRow> = s.rows.iter().filter(|r| r.label.eq_ignore_ascii_case(&prefix)).collect();
                for (kind, modifier) in kinds.iter().zip(entry[1].as_array().unwrap()) {
                    let (kind, modifier) = (kind.as_str().unwrap(), modifier.as_str().unwrap());
                    assert!(rows.iter().any(|r| r.cells[1] == modifier && r.cells[0].split(", ").any(|k| k == kind)), "{prefix}: {kind} / {modifier}");
                    pairs += 1;
                }
            }
        }
        assert!(pairs > 700, "{pairs}");
        // Item kinds with the same modifier share a row, so no pair is counted twice.
        assert_eq!(s.rows.iter().map(|r| r.cells[0].split(", ").count()).sum::<usize>(), pairs);
        let anger: Vec<&SheetRow> = s.rows.iter().filter(|r| r.label == "Muttering Essence of Anger").collect();
        assert_eq!(anger.len(), 4);
        assert_eq!(anger[0].cells, ["bow, 2h-melee weapon", "adds (14-20) to (29-33) fire damage"]);
        // Tiers the source marks as missing produce no rows.
        assert!(!s.rows.iter().any(|r| r.label == "Whispering Essence of Anger"));
        assert!(s.rows.iter().any(|r| r.label == "Deafening Essence of Zeal"));
    }

    #[test]
    fn timeless_jewel_sheets() {
        let src = source(exile_ui::TIMELESS);
        let jewels = src["jewels"].as_object().unwrap();
        let keystones = sheet(Game::Poe1, "timeless-keystones").unwrap();
        assert_eq!(keystones.rows.len(), 15);
        assert_eq!(keystones.row("Divine Flesh").unwrap().cells, ["Glorious Vanity", "Xibaqua", "all damage taken bypasses energy shield; 50% of elemental damage taken as chaos damage; +5% to maximum chaos resistance"]);
        assert_eq!(keystones.row("The Traitor").unwrap().cells[..2], ["Brutal Restraint", "Balbala"]);

        let notables = sheet(Game::Poe1, "timeless-notables").unwrap();
        let decoded: usize = jewels.iter().filter(|(k, _)| *k != "descriptions").map(|(_, v)| v["_decoder"].as_array().unwrap().len()).sum();
        assert_eq!(notables.rows.len(), decoded);
        assert_eq!(decoded, 145);
        assert_eq!(notables.row("automaton studies").unwrap().cells, ["Glorious Vanity", "(30-40)% increased armour; (3-4)% additional physical damage reduction"]);
        assert_eq!(notables.row("maximum life: 4%").unwrap().cells, ["Brutal Restraint", ""]);
        // Every description of the source is shown by one of the two sheets.
        for (name, lines) in jewels["descriptions"].as_object().unwrap() {
            let last = lines.as_array().unwrap().last().unwrap().as_str().unwrap();
            let shown = notables.rows.iter().any(|r| r.label == *name && r.cells[1].ends_with(last)) || keystones.rows.iter().any(|r| r.label.eq_ignore_ascii_case(name));
            assert!(shown, "{name}");
        }

        let sockets = sheet(Game::Poe1, "timeless-sockets").unwrap();
        assert_eq!(sockets.rows.len(), src["sockets"].as_object().unwrap().len());
        let acrobatics = sockets.row("Acrobatics").unwrap();
        assert!(acrobatics.cells[0].starts_with("Burst of Energy; Careful Conservationist") && acrobatics.cells[1] == "18" && acrobatics.cells[2] == "0.93, 0.475");
        for (socket, entry) in src["sockets"].as_object().unwrap() {
            let row = sockets.row(socket).unwrap();
            assert_eq!(row.cells[1], entry["nodes"].as_array().unwrap().len().to_string(), "{socket}");
            for node in entry["nodes"].as_array().unwrap() {
                assert!(row.cells[0].contains(node.as_str().unwrap()), "{socket}: {node}");
            }
        }
    }

    #[test]
    fn relics_altars_side_areas_maps_and_tiers() {
        let relics = sheet(Game::Poe1, "sanctum-relics").unwrap();
        assert_eq!(relics.rows.len(), source(exile_ui::RELICS).as_object().unwrap().len());
        let row = relics.row("#% increased resolve recovered").unwrap();
        assert_eq!((row.cells.as_slice(), row.tag.as_deref()), (&["inc. recovery".to_string(), "resolve".to_string(), "%".to_string()][..], Some("resolve")));
        assert_eq!(relics.row("an additional room is revealed on the sanctum map").unwrap().cells, ["revealed room(s)", "", ""]);
        let trial = sheet(Game::Poe2, "trial-relics").unwrap();
        assert_eq!(trial.rows.len(), source(exile_ui::RELICS_2).as_object().unwrap().len());
        assert_eq!(trial.row("+#% to honour resistance").unwrap().cells, ["resistance", "honor", "%"]);

        let tldr = source(exile_ui::TLDR);
        let altars = sheet(Game::Poe1, "eldritch-altars").unwrap();
        let groups = tldr["eldritch altars"].as_object().unwrap();
        assert_eq!(altars.rows.len(), groups.values().map(|g| g.as_array().unwrap().len()).sum::<usize>());
        assert_eq!(altars.rows.len(), 208);
        // Player downsides come first and are marked.
        assert_eq!(altars.rows[0].cells[1], "Player");
        assert!(altars.rows.iter().filter(|r| r.tone == Some(SheetTone::Caution)).count() == groups["player"].as_array().unwrap().len());
        let pdr = altars.rows.iter().find(|r| r.label == "additional physical damage reduction" && r.tag.as_deref() == Some("map boss")).unwrap();
        assert_eq!(pdr.cells, ["additional pdr", "Map boss"]);
        assert!(altars.rows.iter().any(|r| r.label == "to maximum cold resistance; to cold resistance; to maximum lightning resistance; to lightning resistance"));

        let vaal = sheet(Game::Poe1, "vaal-side-areas").unwrap();
        assert_eq!(vaal.rows.len(), tldr["vaal side areas"].as_object().unwrap().len());
        let row = vaal.row("monsters cannot be leeched from").unwrap();
        assert_eq!((row.cells.as_slice(), row.tone), (&["no leech".to_string(), "player".to_string()][..], Some(SheetTone::Caution)));
        assert_eq!(vaal.row("monsters reflect hexes").unwrap().cells[0], "curse immune / hex reflect");
        assert_eq!(vaal.row("vaal vessel contains additional vaal orbs").unwrap().tone, Some(SheetTone::Good));
        assert!(vaal.has_emphasis() && !sheet(Game::Poe1, "anoints").unwrap().has_emphasis());

        let maps = sheet(Game::Poe2, "maps").unwrap();
        assert_eq!(maps.rows.len(), source(exile_ui::MAPS_2)["maps"].as_object().unwrap().len());
        assert_eq!(maps.rows.len(), 141);
        assert_eq!(maps.row("Alpine Ridge").unwrap().cells, ["Beira + Ignagduk", "alpineridge"]);
        assert_eq!(maps.row("Sacred Reservoir").unwrap().cells, ["Azmadi", "caverncity"]);
        let cenotes = maps.row("Cenotes").unwrap();
        assert_eq!((cenotes.cells[0].as_str(), cenotes.tag.as_deref()), ("none listed", None));
        assert_eq!(maps.rows.iter().filter(|r| r.tag.is_some()).count(), 117);
        assert!(maps.rows.windows(2).all(|w| w[0].label <= w[1].label));
        assert!(sheet(Game::Poe1, "maps").is_none());

        for (game, json, count) in [(Game::Poe1, exile_ui::DROP_TIERS, 1377), (Game::Poe2, exile_ui::DROP_TIERS_2, 456)] {
            let tiers = sheet(game, "unique-tiers").unwrap();
            assert_eq!(tiers.rows.len(), source(json).as_object().unwrap().len());
            assert_eq!(tiers.rows.len(), count);
        }
        let tiers = sheet(Game::Poe1, "unique-tiers").unwrap();
        assert_eq!(tiers.row("Abyssus").unwrap().cells, ["T3"]);
        assert_eq!(tiers.row("Aegis Aurora").unwrap().tag.as_deref(), Some("T2"));
        assert!(tiers.rows.iter().any(|r| r.cells[0] == "Retired" && r.tone == Some(SheetTone::Caution)));
    }

    #[test]
    fn malformed_exile_ui_data_yields_no_sheet() {
        for json in ["", "nope", "{}", "[]", r#"{"jewels":{}}"#, r#"{"_tiers":["a"],"anger":[]}"#] {
            assert!(exile_ui::anoints_amulet(json).is_none());
            assert!(exile_ui::anoints_ring(json).is_none());
            assert!(exile_ui::anoints_poe2(json).is_none());
            assert!(exile_ui::essences(json).is_none(), "{json}");
            assert!(exile_ui::timeless_keystones(json).is_none());
            assert!(exile_ui::timeless_notables(json).is_none());
            assert!(exile_ui::timeless_sockets(json).is_none());
            assert!(exile_ui::relics(json, Game::Poe1).is_none());
            assert!(exile_ui::maps_poe2(json).is_none());
            assert!(exile_ui::eldritch_altars(json).is_none());
            assert!(exile_ui::vaal_side_areas(json).is_none());
            assert!(exile_ui::drop_tiers(json, Game::Poe2).is_none());
        }
        // Kinds and modifiers that do not line up are a broken file, not a shorter row.
        assert!(exile_ui::essences(r#"{"_tiers":["a"],"anger":[[["bow","belt"],["x"]]]}"#).is_none());
        assert_eq!(exile_ui::essences(r#"{"_tiers":["a","b"],"anger":[[["0"],["0"]],[["bow","belt"],["x","x"]]]}"#).unwrap().rows[0].cells, ["bow, belt", "x"]);
    }

    #[test]
    fn search_finds_rows_across_sheets() {
        let ids = |game, q: &str| search_sheets(game, q, 50).into_iter().map(|h| (h.sheet_id, h.label)).collect::<Vec<_>>();
        // A notable by name, apostrophe and case optional; the exact label wins.
        let hits = search_sheets(Game::Poe1, "adders touch", 10);
        assert_eq!((hits[0].sheet_id.as_str(), hits[0].label.as_str(), hits[0].column), ("anoints", "Adder's Touch", 0));
        let anoints = sheet(Game::Poe1, "anoints").unwrap();
        assert_eq!(anoints.rows[hits[0].row.unwrap()].label, "Adder's Touch");
        assert_eq!(hits[0].snippet, anoints.row("Adder's Touch").unwrap().cells[0]);
        assert!(hits[0].score > hits.last().unwrap().score || hits.len() == 1);
        // By oils: every word must be in the row.
        let by_oil = search_sheets(Game::Poe1, "prismatic black", 500);
        assert!(by_oil.iter().any(|h| h.label == "Adaptive Steel" && h.column == 1));
        assert!(by_oil.iter().filter(|h| h.sheet_id == "anoints").all(|h| {
            let row = &anoints.rows[h.row.unwrap()];
            let text = format!("{} {} {}", row.label, row.cells[0], row.cells[1]).to_lowercase();
            text.contains("prismatic") && text.contains("black")
        }));
        // Words of the sheet title narrow the search down.
        let essence = ids(Game::Poe1, "essence anger deafening");
        assert!(!essence.is_empty() && essence.iter().all(|(sheet, label)| sheet == "essences" && label == "Deafening Essence of Anger"));
        // Syndicate rewards, a cell hit.
        let hits = search_sheets(Game::Poe1, "veiled exalt", 10);
        assert!(hits.iter().any(|h| h.sheet_id == "betrayal" && h.label == "Aisling" && h.column == 2 && h.snippet == "crafting bench: veiled exalt"));
        // A sheet by its title or category comes ahead of its rows.
        let hits = search_sheets(Game::Poe1, "timeless", 5);
        assert!(hits.len() == 3 && hits.iter().all(|h| h.row.is_none() && h.sheet_id.starts_with("timeless-")));
        let hits = search_sheets(Game::Poe1, "essences", 3);
        assert!(hits[0].row.is_none() && hits[0].sheet_id == "essences" && hits[0].snippet.ends_with(" rows"));
        assert!(search_sheets(Game::Poe1, "crafting", 50).iter().any(|h| h.row.is_none() && h.sheet_id == "essences"));
        // Per game, and both games at once with the asked game first.
        assert_eq!(ids(Game::Poe2, "alpine ridge")[0], ("maps".to_string(), "Alpine Ridge".to_string()));
        assert!(ids(Game::Poe1, "alpine ridge").is_empty());
        let both = search_all_sheets(Game::Poe1, "alpine ridge", 10);
        assert_eq!((both[0].game, both[0].sheet_id.as_str()), (Game::Poe2, "maps"));
        let both = search_all_sheets(Game::Poe2, "headhunter", 10);
        // Headhunter exists in both games: the asked game's row leads, the other game's equal hit follows.
        assert_eq!(both.iter().map(|h| (h.game, h.label.as_str())).collect::<Vec<_>>(), [(Game::Poe2, "Headhunter"), (Game::Poe1, "Headhunter"), (Game::Poe1, "Replica Headhunter")]);
        assert!(both.iter().all(|h| h.sheet_id == "unique-tiers"));
        // A boss finds its map.
        assert!(ids(Game::Poe2, "tor gul").contains(&("maps".to_string(), "Abyss".to_string())));
        // Limits and empty queries.
        assert_eq!(search_sheets(Game::Poe1, "increased", 7).len(), 7);
        assert!(search_sheets(Game::Poe1, "increased", 0).is_empty());
        assert!(search_sheets(Game::Poe1, "  ", 10).is_empty() && search_sheets(Game::Poe1, "zzzqqq", 10).is_empty());
        // Every hit points at a real row.
        for hit in search_sheets(Game::Poe1, "life", 2000) {
            let s = sheet(hit.game, &hit.sheet_id).unwrap();
            if let Some(row) = hit.row {
                assert!(row < s.rows.len() && hit.column < s.columns.len() && s.rows[row].label == hit.label);
            }
        }
    }

    #[test]
    fn sheets_serialise() {
        let s = sheet(Game::Poe1, "betrayal").unwrap();
        let back: Sheet = serde_json::from_str(&serde_json::to_string(s).unwrap()).unwrap();
        assert_eq!(&back, s);
    }

    #[test]
    fn lab_links() {
        let urls: HashSet<&str> = LabDifficulty::ALL.iter().map(|d| lab_url(*d)).collect();
        assert_eq!(urls.len(), 4);
        assert!(urls.iter().all(|u| u.starts_with(LAB_HOME_URL) && u.len() > LAB_HOME_URL.len()));
        assert_eq!(lab_url(LabDifficulty::Eternal), "https://www.poelab.com/wfbra");
        assert_eq!(LabDifficulty::Normal.label(), "Normal Labyrinth");
    }
}
