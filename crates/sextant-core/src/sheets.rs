//! Static reference sheets ("cheat sheets") the overlay can show as tables.
//!
//! None of the game data here was written from memory. Every sheet names where it comes
//! from, under which licence, and which game version or source revision it reflects:
//!
//! * The amulet anoints, essences, timeless jewels, eldritch altars and PoE2 map bosses are
//!   the game's own data, put into tables by `tools/gen_sheets.py` from the passive trees
//!   Grinding Gear Games publishes, RePoE's export and Path of Building
//!   (`sheets/game_data.json`). Run the script again for every new game version.
//! * The Immortal Syndicate (Betrayal) rewards, ring anoints, relic modifiers, Vaal side
//!   areas and unique drop tiers are read from unmodified copies of
//!   [Exile UI](https://github.com/Lailloken/Exile-UI)'s data files (MIT); see the
//!   `exile_ui` submodule.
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
    /// Optional short marker to show beside the row (`choice, can be changed`, …).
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
    /// Licence of the sheet's data (`MIT`, `CC BY-NC-SA 3.0`), or whose it is.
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

/// Tables of the game's own data, written by `tools/gen_sheets.py`.
const GAME_SHEETS: &str = include_str!("sheets/game_data.json");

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

/// The sheets of a file that holds whole tables. One licence for the file goes for all of them.
fn sheets_of(json: &str) -> Vec<Sheet> {
    #[derive(Deserialize)]
    struct SheetFile {
        license: Option<String>,
        sheets: Vec<Sheet>,
    }
    // The embedded files are checked by the tests; a broken one simply yields no sheets.
    let Ok(mut file) = serde_json::from_str::<SheetFile>(json) else { return Vec::new() };
    if let Some(license) = file.license {
        for sheet in &mut file.sheets {
            sheet.license = license.clone();
        }
    }
    file.sheets
}

#[cfg(feature = "wiki-sheets")]
fn wiki_sheets() -> Vec<Sheet> {
    sheets_of(WIKI_SHEETS)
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
        let mut poe2 = Vec::new();
        let exile_ui = Game::ALL.into_iter().flat_map(exile_ui::all);
        for sheet in sheets_of(GAME_SHEETS).into_iter().chain(exile_ui).chain(wiki_sheets()) {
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

    /// The app's own dependency decides whether the wiki sheets, whose licence forbids commercial
    /// use, are built in. Another crate asking for the default features would put them back.
    #[test]
    fn no_other_crate_asks_for_the_wiki_sheets() {
        for name in ["sextant-log", "sextant-net", "sextant-platform"] {
            let manifest = std::fs::read_to_string(format!("{}/../{name}/Cargo.toml", env!("CARGO_MANIFEST_DIR"))).unwrap();
            for line in manifest.lines().filter(|l| l.starts_with("sextant-core")) {
                assert!(line.contains("default-features = false") && !line.contains("wiki-sheets"), "{name}: {line}");
            }
        }
    }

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
                "essences",
                "timeless-keystones",
                "timeless-notables",
                "timeless-sockets",
                "eldritch-altars",
                "anoints-rings",
                "sanctum-relics",
                "vaal-side-areas",
                "unique-tiers",
                "bandits",
                "lab-trials",
                "vendor-recipes"
            ]
        );
        let poe2: Vec<&str> = sheets(Game::Poe2).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(poe2, ["anoints", "maps", "trial-relics", "unique-tiers", "permanent-bonuses"]);
        const WIKI: [&str; 4] = ["bandits", "lab-trials", "vendor-recipes", "permanent-bonuses"];
        // Nothing but the wikis' sheets is under their licence, so a build without the feature has no CC data.
        for s in Game::ALL.iter().flat_map(|g| sheets(*g)).filter(|s| !WIKI.contains(&s.id.as_str())) {
            if s.source.starts_with("Exile UI by Lailloken, data/") {
                assert_eq!((s.license.as_str(), s.source_url.as_str()), ("MIT", "https://github.com/Lailloken/Exile-UI"), "{}", s.id);
            } else if s.source.starts_with("Path of Building Community, ") {
                assert!(s.license == "MIT" && s.source_url.starts_with("https://github.com/PathOfBuildingCommunity/"), "{}", s.id);
            } else {
                assert_eq!(s.license, "© Grinding Gear Games", "{}", s.id);
                assert!(s.version_note.contains(if s.game == Game::Poe1 { "3.30" } else { "1.0" }), "{}: {}", s.id, s.version_note);
            }
        }
        for s in Game::ALL.iter().flat_map(|g| sheets(*g)).filter(|s| WIKI.contains(&s.id.as_str())) {
            assert_eq!(s.license, "CC BY-NC-SA 3.0", "{}", s.id);
            assert!(s.source.contains("Wiki"), "{}", s.id);
            // "Open source" leads to the page that has the numbers of the current version.
            let page = if s.id == "permanent-bonuses" { "https://poe2db.tw/us/Quest" } else { "wiki.net/wiki/" };
            assert!(s.source_url.contains(page), "{}", s.id);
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
        // The three lowest tiers of `SpellDamageOnWeapon` and `SpellDamageOnTwoHandWeapon` in 3.30.
        let vendor = sheet(Game::Poe1, "vendor-recipes").unwrap();
        let spell = vendor.row("Magic weapon with increased Spell Damage").unwrap();
        assert!(spell.cells[1].starts_with("10 to 39% on a one-handed weapon, 18 to 69% on a two-handed one"), "{:?}", spell.cells);
        let bonuses = sheet(Game::Poe2, "permanent-bonuses").unwrap();
        let spirit: Vec<&str> = bonuses.rows.iter().filter(|r| r.cells[2].contains("Spirit")).map(|r| r.cells[2].as_str()).collect();
        assert_eq!(spirit, ["+30 to Spirit", "+30 to Spirit", "+40 to Spirit"]);
        assert_eq!(bonuses.rows.iter().filter(|r| r.cells[2].contains("Resistance") && r.tone == Some(SheetTone::Good)).count(), 4);
        // Version 1.0: two rewards of two points in each of the six acts, no Interludes, and no
        // choice that is final.
        let points = |act: &str| bonuses.rows.iter().filter(|r| r.cells[0] == act && r.cells[2] == "+2 Weapon Set Passive Skill Points").count();
        assert_eq!(["Act 1", "Act 2", "Act 3", "Act 4", "Act 5", "Act 6", "Interlude"].map(points), [2, 2, 2, 2, 2, 2, 0]);
        assert_eq!(bonuses.rows.len(), 29);
        for r in &bonuses.rows {
            let choice = r.cells[2].to_lowercase().contains("one of:");
            assert_eq!((choice, choice.then_some("choice, can be changed")), (r.tone == Some(SheetTone::Neutral), r.tag.as_deref()), "{}", r.label);
        }
        // Every row names an area of the current version, in its act.
        for r in &bonuses.rows {
            assert!(r.cells[0].starts_with("Act ") && !r.cells[1].is_empty(), "{}", r.label);
        }
    }

    fn source(json: &str) -> Value {
        serde_json::from_str(json.trim_start_matches('\u{feff}')).unwrap()
    }

    /// The row of a sheet with this label and first cell.
    fn row<'a>(s: &'a Sheet, label: &str, first: &str) -> &'a SheetRow {
        s.rows.iter().find(|r| r.label == label && r.cells[0] == first).unwrap_or_else(|| panic!("{}: {label} / {first}", s.id))
    }

    #[test]
    fn every_anoint_of_the_passive_trees() {
        let s = sheet(Game::Poe1, "anoints").unwrap();
        assert_eq!((s.rows.len(), s.columns.as_slice()), (472, &["Notable".to_string(), "Oils".into(), "Grants".into()][..]));
        assert_eq!(s.row("Acrimony").unwrap().cells, ["Clear + Black + Black", "+15% to Damage over Time Multiplier"]);
        assert_eq!(s.row("adaptive steel").unwrap().cells[0], "Prismatic + Black + Black");
        assert_eq!(s.row("Acuity").unwrap().cells[1], "6% increased Attack Speed; +100 to Accuracy Rating; 20% increased Accuracy Rating");
        // A sentence the tree wraps over two lines is one sentence.
        assert!(s.row("Longshot").unwrap().cells[1].ends_with("; Projectiles gain Damage as they travel farther, dealing up to 60% increased Damage with Hits to targets"));
        let keystones: Vec<&str> = s.rows.iter().filter(|r| r.tag.as_deref() == Some("keystone")).map(|r| r.label.as_str()).collect();
        assert_eq!(keystones, ["Worship the Blightheart"]);
        for r in &s.rows {
            let oils: Vec<&str> = r.cells[0].split(" + ").collect();
            assert!(oils.len() == 3 && oils.iter().all(|o| exile_ui::OILS.contains(o)) && !r.cells[1].is_empty(), "{}", r.label);
        }

        let rings = sheet(Game::Poe1, "anoints-rings").unwrap();
        assert_eq!(rings.rows.len(), source(exile_ui::ANOINTS)["rings"].as_array().unwrap().len());
        assert_eq!(rings.row("your Chilling Towers deal 25% increased Damage").unwrap().cells, ["Clear + Clear"]);
        assert!(rings.rows.iter().all(|r| r.cells[0].split(" + ").count() == 2));

        // Version 1.0, which renamed the emotions and changed half of the recipes.
        let s = sheet(Game::Poe2, "anoints").unwrap();
        assert_eq!(s.rows.len(), 960);
        for (name, emotions) in [
            ("Arsonist", "Concentrated Liquid Isolation + Diluted Liquid Greed + Liquid Despair"),
            ("Momentum", "Liquid Envy + Diluted Liquid Guilt + Concentrated Liquid Suffering"),
        ] {
            assert_eq!(s.row(name).unwrap().cells[0], emotions);
        }
        assert_eq!(s.row("Acceleration").unwrap().cells[1], "3% increased Movement Speed; 6% increased Skill Speed");
        assert_eq!(s.row("Crystallised Immunities").unwrap().cells[1].rsplit(": ").next(), Some("Chill"));
        // Two passives may share a name: both recipes are there.
        for (name, count) in [("Devastation", 2), ("Strike True", 2)] {
            let recipes: HashSet<&str> = s.rows.iter().filter(|r| r.label == name).map(|r| r.cells[0].as_str()).collect();
            assert_eq!(recipes.len(), count, "{name}");
        }
        // The order counts: no recipe is listed twice, but many use the same three emotions.
        let recipes: Vec<Vec<&str>> = s.rows.iter().map(|r| r.cells[0].split(" + ").collect()).collect();
        assert_eq!(recipes.iter().collect::<HashSet<_>>().len(), 960);
        let sorted: HashSet<Vec<&str>> = recipes.iter().cloned().map(|mut r| { r.sort(); r }).collect();
        assert!(sorted.len() < 300 && s.notes.iter().any(|n| n.starts_with("The order counts")));
        let emotion = |name: &str| {
            let (strength, name) = name.split_once("Liquid ").expect("a liquid emotion");
            ["", "Diluted ", "Concentrated ", "Potent "].contains(&strength) && !name.contains(' ')
        };
        assert!(recipes.iter().all(|r| r.len() == 3 && r.iter().all(|e| emotion(e))));
    }

    #[test]
    fn every_essence_on_every_item() {
        let s = sheet(Game::Poe1, "essences").unwrap();
        assert!(s.version_note.contains("3.30"));
        let names: HashSet<&str> = s.rows.iter().map(|r| r.label.as_str()).collect();
        // Twenty families in five to seven tiers, and the six that have one.
        assert_eq!((names.len(), names.iter().filter(|n| n.starts_with("Essence of ")).count()), (106, 6));
        // Every essence but the one for belts guarantees something on each of the 22 kinds of item.
        let kinds = |cell: &str| {
            let (mut count, mut rest) = (0, cell.to_string());
            for (group, size) in [
                ("One-handed weapons (Axe, Claw, Dagger, Mace, Sceptre, Sword, Wand)", 8),
                ("One-handed melee weapons (Axe, Claw, Dagger, Mace, Sceptre, Sword)", 7),
                ("Two-handed weapons (Axe, Bow, Mace, Staff, Sword)", 5),
                ("Two-handed melee weapons (Axe, Mace, Staff, Sword)", 4),
            ] {
                if rest.contains(group) {
                    count += size;
                    rest = rest.replace(group, "");
                }
            }
            count + rest.split(", ").filter(|k| !k.is_empty()).count()
        };
        for name in &names {
            let on = s.rows.iter().filter(|r| r.label == *name).map(|r| kinds(&r.cells[0])).sum::<usize>();
            assert_eq!(on, if *name == "Essence of Trickery" { 1 } else { 22 }, "{name}");
        }
        let greed: Vec<&SheetRow> = s.rows.iter().filter(|r| r.label == "Deafening Essence of Greed").collect();
        assert!(greed[0].cells[0].starts_with("One-handed weapons (") && greed[0].cells[0].contains("Two-handed weapons ("));
        assert_eq!(greed[0].cells[1], "(4.1-4.4)% of Physical Attack Damage Leeched as Life");
        assert_eq!(row(s, "Deafening Essence of Hatred", "Amulet, Ring").cells[1], "(31-34)% increased Cold Damage");
        assert_eq!(row(s, "Essence of Hysteria", "Boots").tag.as_deref(), Some("by corruption only"));
        assert_eq!(row(s, "Essence of Desolation", "Body Armour").tag, None);
        // The tiers of a family stand together, from weak to strong.
        let anger: Vec<&str> = s.rows.iter().map(|r| r.label.as_str()).filter(|l| l.ends_with(" of Anger")).collect::<Vec<_>>().chunk_by(|a, b| a == b).map(|c| c[0]).collect();
        assert_eq!(anger, ["Muttering", "Weeping", "Wailing", "Screaming", "Shrieking", "Deafening"].map(|t| format!("{t} Essence of Anger")));
    }

    #[test]
    fn timeless_jewel_sheets() {
        let keystones = sheet(Game::Poe1, "timeless-keystones").unwrap();
        assert_eq!(keystones.row("Divine Flesh").unwrap().cells, ["Glorious Vanity", "Xibaqua", "All Damage taken bypasses Energy Shield; 50% of Elemental Damage taken as Chaos Damage; +5% to maximum Chaos Resistance"]);
        assert_eq!(keystones.row("The Traitor").unwrap().cells[..2], ["Brutal Restraint", "Balbala"]);
        assert_eq!(keystones.row("Immortal Ambition").unwrap().cells[..2], ["Glorious Vanity", "Mazcotl"]);
        assert!(keystones.row("Chainbreaker").unwrap().cells[2].starts_with("Mana Recovery from Regeneration is not applied; 1 Rage Regenerated for every 25 Mana Regeneration"));
        // Every conqueror the trade site can search for, except the one whose jewel has no keystone.
        let trade: Value = serde_json::from_str(include_str!("../../../testdata/api/trade_data_stats.json")).unwrap();
        let mut conquerors: Vec<&str> = trade["result"].as_array().unwrap().iter().flat_map(|g| g["entries"].as_array().unwrap()).filter(|e| e["id"].as_str().unwrap().contains(".pseudo_timeless_jewel_")).map(|e| e["text"].as_str().unwrap().rsplit(' ').next().unwrap()).collect();
        conquerors.retain(|c| *c != "Zorath");
        conquerors.sort();
        let mut listed: Vec<&str> = keystones.rows.iter().map(|r| r.cells[1].as_str()).collect();
        listed.sort();
        assert_eq!(listed, conquerors);
        // Those that came with the jewels of 3.7 and went in 3.11.
        let old: Vec<&str> = keystones.rows.iter().filter(|r| r.tag.is_some()).map(|r| r.cells[1].as_str()).collect();
        assert_eq!(old, ["Deshret", "Chitus", "Zerphi", "Kiloava", "Venarius"]);

        let notables = sheet(Game::Poe1, "timeless-notables").unwrap();
        assert_eq!(notables.row("automaton studies").unwrap().cells, ["Glorious Vanity", "(30-40)% increased Armour; (3-4)% additional Physical Damage Reduction"]);
        assert!(notables.rows.iter().any(|r| r.label == "Added to the notable" && r.cells == ["Brutal Restraint, Lethal Pride", "4% increased maximum Life"]));
        assert_eq!(notables.row("Starborn Birth").unwrap().cells, ["Heroic Tragedy", "25% increased Ward"]);
        let of = |jewel: &str| notables.rows.iter().filter(|r| r.cells[0].split(", ").any(|j| j == jewel)).count();
        assert_eq!(["Glorious Vanity", "Lethal Pride", "Brutal Restraint", "Militant Faith", "Elegant Hubris", "Heroic Tragedy"].map(of), [36, 25, 25, 15, 45, 24]);

        // The sockets outside the cluster jewels, each with what the jewel's radius reaches.
        let sockets = sheet(Game::Poe1, "timeless-sockets").unwrap();
        assert_eq!(sockets.rows.len(), 21);
        let agony = sockets.row("Perfect Agony").unwrap();
        assert!(agony.cells[0].starts_with("Burst of Energy; Careful Conservationist") && agony.cells[1] == "Acrobatics; Perfect Agony", "{agony:?}");
        assert_eq!((agony.cells[0].split("; ").count(), agony.tag.as_deref()), (18, Some("83% from the left, 50% from the top")));
        // Anoint-only notables have a place in the tree's file but none on the tree.
        assert!(!sockets.rows.iter().any(|r| r.cells[0].contains("Vengeant Cascade") || r.cells[0].contains("Persistence")));
    }

    #[test]
    fn eldritch_altars_tell_rewards_from_downsides() {
        let s = sheet(Game::Poe1, "eldritch-altars").unwrap();
        assert_eq!(s.columns, ["Applies to", "Modifier", "Altar"]);
        assert_eq!(row(s, "Map boss", "Final Boss drops (2-4) additional Divine Orbs").cells[1], "Eater of Worlds");
        assert_eq!(row(s, "Player", "Take 600 Chaos Damage per second during any Flask Effect").cells[1], "Searing Exarch");
        assert_eq!(row(s, "Player", "(10-20)% increased Rarity of Items found in this Area").cells[1], "Eater of Worlds and Searing Exarch");
        for r in &s.rows {
            let text = &r.cells[0];
            let gives = ["drop", "Duplicated", "Rarity of Items"].iter().any(|w| text.contains(w)) && !text.contains("Ground");
            let expected = if gives { (SheetTone::Good, "reward") } else { (SheetTone::Caution, "downside") };
            assert_eq!((r.tone, r.tag.as_deref()), (Some(expected.0), Some(expected.1)), "{text}");
            // What 3.30 took out.
            assert!(!["Scarab", "Chisel", "increased Quantity"].iter().any(|w| text.contains(w)), "{text}");
        }
    }

    #[test]
    fn poe2_maps_name_the_bosses_of_the_current_version() {
        let s = sheet(Game::Poe2, "maps").unwrap();
        for (area, boss) in [
            ("Academy", "Mortin, the Sworn Guardian"),
            ("Alpine Ridge", "Ignatia, the Flame-Sworn + Gelida, the Frost-Tongue"),
            ("Cenotes", "Bahlak, the Sky Seer"),
            ("Mortuary", "Micata, the Remade"),
            ("Swarm", "Gorian, the Moving Earth"),
            ("The Burning Monolith", "The Arbiter of Ash"),
            ("Twisted Domain", "Xesht, We That Are One"),
        ] {
            assert_eq!(s.row(area).unwrap().cells, [boss], "{area}");
        }
        assert_eq!(s.row("Outlands").unwrap().cells, ["none listed"]);
        // Several layouts with one fight are one row; one name with two fights is two.
        assert_eq!(s.rows.iter().filter(|r| r.label == "Decay").count(), 1);
        assert_eq!(s.rows.iter().filter(|r| r.label == "Precursor Tower").count(), 2);
        assert!(s.rows.windows(2).all(|w| w[0].label <= w[1].label));
        // Nothing to fight, or only left over in the game's files.
        for word in ["Hideout", "Campsite", "Karst", "Terrace", "DNT"] {
            assert!(!s.rows.iter().any(|r| r.label.contains(word) || r.cells[0].contains(word)), "{word}");
        }
        assert!(sheet(Game::Poe1, "maps").is_none());
    }

    #[test]
    fn relics_side_areas_and_tiers() {
        let relics = sheet(Game::Poe1, "sanctum-relics").unwrap();
        assert_eq!(relics.rows.len(), source(exile_ui::RELICS).as_object().unwrap().len());
        let row = relics.row("#% increased resolve recovered").unwrap();
        assert_eq!((row.cells.as_slice(), row.tag.as_deref()), (&["inc. recovery".to_string(), "resolve".to_string(), "%".to_string()][..], Some("resolve")));
        assert_eq!(relics.row("an additional room is revealed on the sanctum map").unwrap().cells, ["revealed room(s)", "", ""]);
        let trial = sheet(Game::Poe2, "trial-relics").unwrap();
        assert_eq!(trial.rows.len(), source(exile_ui::RELICS_2).as_object().unwrap().len());
        assert_eq!(trial.row("+#% to honour resistance").unwrap().cells, ["resistance", "honor", "%"]);

        let vaal = sheet(Game::Poe1, "vaal-side-areas").unwrap();
        assert_eq!(vaal.rows.len(), source(exile_ui::TLDR)["vaal side areas"].as_object().unwrap().len());
        let row = vaal.row("monsters cannot be leeched from").unwrap();
        assert_eq!((row.cells.as_slice(), row.tone), (&["no leech".to_string(), "player".to_string()][..], Some(SheetTone::Caution)));
        assert_eq!(vaal.row("monsters reflect hexes").unwrap().cells[0], "curse immune / hex reflect");
        assert_eq!(vaal.row("vaal vessel contains additional vaal orbs").unwrap().tone, Some(SheetTone::Good));
        assert!(vaal.has_emphasis() && !sheet(Game::Poe1, "timeless-notables").unwrap().has_emphasis());

        for (game, json, count) in [(Game::Poe1, exile_ui::DROP_TIERS, 1377), (Game::Poe2, exile_ui::DROP_TIERS_2, 456)] {
            let tiers = sheet(game, "unique-tiers").unwrap();
            assert_eq!(tiers.rows.len(), source(json).as_object().unwrap().len());
            assert_eq!(tiers.rows.len(), count);
            assert!(tiers.notes.iter().any(|n| n.starts_with("Not complete")));
        }
        let tiers = sheet(Game::Poe1, "unique-tiers").unwrap();
        assert_eq!(tiers.row("Abyssus").unwrap().cells, ["T3"]);
        assert_eq!(tiers.row("Aegis Aurora").unwrap().tag.as_deref(), Some("T2"));
        assert!(tiers.rows.iter().any(|r| r.cells[0] == "Retired" && r.tone == Some(SheetTone::Caution)));
        // Under the name the item has, not the one the source gives it.
        let tiers = sheet(Game::Poe2, "unique-tiers").unwrap();
        assert!(tiers.row("Horns of Brynden").is_some() && tiers.row("Horns of Bynden").is_none());
    }

    #[test]
    fn malformed_data_yields_no_sheet() {
        for json in ["", "nope", "{}", "[]", r#"{"rings":{}}"#, r#"{"vaal side areas":[]}"#] {
            assert!(exile_ui::anoints_ring(json).is_none());
            assert!(exile_ui::vaal_side_areas(json).is_none());
            assert!(sheets_of(json).is_empty());
        }
        for json in ["", "nope", "{}", "[]", r#"{"a":[]}"#, r#"{"a":1}"#] {
            assert!(exile_ui::relics(json, Game::Poe1).is_none(), "{json}");
            assert!(exile_ui::drop_tiers(json, Game::Poe2).is_none(), "{json}");
        }
        // A recipe number outside the list of oils is refused rather than guessed.
        assert!(exile_ui::anoints_ring(r#"{"rings":[{"recipe":"1, 14","stats":["s"]}]}"#).is_some());
        assert!(exile_ui::anoints_ring(r#"{"rings":[{"recipe":"1, 15","stats":["s"]}]}"#).is_none());
        assert!(exile_ui::anoints_ring(r#"{"rings":[{"recipe":"0, 1","stats":["s"]}]}"#).is_none());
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
        assert!(ids(Game::Poe2, "mortin").contains(&("maps".to_string(), "Academy".to_string())));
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
