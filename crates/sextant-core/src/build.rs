//! Character builds from every supported source, reduced to one model.
//!
//! Sources:
//! * Path of Building export codes and XML, for both games ([`parse_pob_code`], [`parse_pob_xml`]);
//! * GGG's PoE2 Build Planner `.build` files ([`parse_build_file`], [`to_build_file`]), as
//!   documented at <https://www.pathofexile.com/developer/docs/game> ("Build Planner (PoE2 only)",
//!   version 1, experimental);
//! * Solved Exile share pages ([`parse_solved_exile_page`]);
//! * poe.ninja character documents ([`parse_ninja_character`]) and the official site's
//!   character API ([`parse_character`], [`parse_character_list`]).
//!
//! Nothing a source says is dropped: what has no field of its own is kept verbatim in the
//! `other` lists ([`BuildExtras::other`], [`Gem::other`], [`SkillGroup::other`], …), and the
//! source document itself in [`BuildExtras::raw`] ([`Build::pob_code`]).
//!
//! With the passive tree data ([`crate::tree::PassiveTree`]) a build's trees become drawable
//! allocations ([`Build::allocation_in`], [`Build::planner_allocation`]) and a Path of Building
//! build can be written as a `.build` file with its passives ([`to_build_file_with`]).
//!
//! Everything here is pure: no file or network access. [`classify`] tells a caller what a pasted
//! string is and, for a link, which single URL has to be downloaded.

use crate::game::Game;
use crate::tree::{Allocation, NodeOverride, PassiveTree, SocketedJewel};
use base64::Engine;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::sync::OnceLock;

/// Largest XML document a Path of Building code may inflate to (zip-bomb guard).
pub const MAX_POB_XML_BYTES: usize = 8 * 1024 * 1024;

/// Largest Path of Building code accepted, in characters.
pub const MAX_POB_CODE_CHARS: usize = 4 * 1024 * 1024;

/// One line naming every source [`classify`] accepts; used in error messages.
pub const SUPPORTED_SOURCES: &str = "a Path of Building code, a PoE 2 .build file, or an HTTPS link to pobb.in, pastebin.com, poe.ninja/pob, \
     poe.ninja/poe2/pob, a poe.ninja character page, maxroll.gg/poe/pob, maxroll.gg/poe2/pob, pob.codes, rentry.co, poedb.tw/pob or app.solvedexile.com/b";

/// Why a build could not be read or written. The `Display` text is meant for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The input was empty.
    Empty,
    /// The input is none of the supported kinds; the text says what is supported.
    Unsupported(String),
    /// A Path of Building code that is not valid base64 / zlib data.
    BadCode(String),
    /// A Path of Building code that inflates past the size limit.
    TooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// Malformed XML, or XML that is not a Path of Building document.
    Xml(String),
    /// Malformed JSON, or JSON that is not a Build Planner document.
    Json(String),
    /// A share page without the expected embedded build.
    Page(String),
    /// The operation does not exist for this game (the Build Planner is PoE2 only).
    WrongGame(String),
    /// The input is a link: it has to be downloaded before it can be parsed.
    NeedsFetch(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::Empty => write!(f, "nothing to import: paste {SUPPORTED_SOURCES}"),
            BuildError::Unsupported(why) => write!(f, "{why}. Supported: {SUPPORTED_SOURCES}"),
            BuildError::BadCode(why) => {
                write!(f, "this is not a valid Path of Building code ({why})")
            }
            BuildError::TooLarge { limit } => {
                write!(
                    f,
                    "the Path of Building code expands to more than {} MB and was refused",
                    limit / (1024 * 1024)
                )
            }
            BuildError::Xml(why) => write!(f, "the Path of Building data could not be read: {why}"),
            BuildError::Json(why) => write!(f, "could not read build data: {why}"),
            BuildError::Page(why) => write!(f, "the share page could not be read: {why}"),
            BuildError::WrongGame(why) => f.write_str(why),
            BuildError::NeedsFetch(url) => {
                write!(f, "this is a link ({url}); it has to be downloaded first")
            }
        }
    }
}

impl std::error::Error for BuildError {}

/// Where a [`Build`] came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildSource {
    /// A Path of Building code or XML document (pasted, or from pobb.in, pastebin, poe.ninja, Maxroll).
    PathOfBuilding,
    /// A Solved Exile share page.
    SolvedExile,
    /// A PoE2 Build Planner `.build` file.
    BuildFile,
}

/// A character build, whatever its source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Build {
    /// Which game the build is for.
    pub game: Game,
    /// Display name. Path of Building data carries none, so those get `Level 90 Deadeye`.
    pub name: String,
    /// Author, when the source names one.
    pub author: Option<String>,
    /// Web page of the build, when known.
    pub link: Option<String>,
    /// Base class (`Ranger`). Empty when the source does not say.
    pub class: String,
    /// Ascendancy (`Deadeye`). For `.build` files this is the game's own id (`Warrior1`).
    pub ascendancy: Option<String>,
    /// Character level.
    pub level: Option<u32>,
    /// Where the build came from.
    pub source: BuildSource,
    /// Free text: Path of Building notes or the `.build` description, without colour codes or markup.
    pub notes: String,
    /// Skill setups, in source order.
    pub skill_groups: Vec<SkillGroup>,
    /// Gear sets, in source order.
    pub item_sets: Vec<ItemSet>,
    /// Passive trees, in source order.
    pub trees: Vec<TreeSpec>,
    /// Headline stats as `(label, formatted value)`, e.g. `("Life", "5,873")`. Empty when the source has none.
    pub summary: Vec<(String, String)>,
    /// Everything else the source says about the character.
    #[serde(default)]
    pub extras: BuildExtras,
}

/// What Path of Building records beyond skills, gear and tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BuildExtras {
    /// The bandit helped (`Alira`), or `Kill all`. Path of Exile only.
    pub bandit: Option<String>,
    /// Major then minor pantheon power. Path of Exile only.
    pub pantheon: Vec<String>,
    /// Every calculated character stat Path of Building saved, in its display order, as
    /// `(label, formatted value)`.
    pub stats: Vec<(String, String)>,
    /// Damage per skill from the "Full DPS" breakdown: `(skill, formatted dps)`.
    pub skill_dps: Vec<(String, String)>,
    /// The main minion's stats.
    pub minion_stats: Vec<(String, String)>,
    /// The assumptions the numbers rest on (the Configuration tab): `(setting, value)`.
    pub config: Vec<(String, String)>,
    /// Modifiers the author typed in by hand (Configuration → Custom Modifiers).
    pub custom_mods: Vec<String>,
    /// Monsters in the spectre library, by game id.
    pub spectres: Vec<String>,
    /// Buffs, combat effects and curses Path of Building 2 counted as active.
    pub buffs: Vec<String>,
    /// Every skill set of the source with its title, in source order. Empty for sources without sets.
    #[serde(default)]
    pub skill_sets: Vec<SkillSet>,
    /// The source document, so it can be handed back unchanged: the Path of Building code
    /// (the pasted one, or the XML encoded by [`encode_pob_code`]), or the `.build` JSON text.
    #[serde(default)]
    pub raw: Option<String>,
    /// Where Path of Building imported the character from (`<Import>`).
    #[serde(default)]
    pub origin: Option<BuildOrigin>,
    /// Game version the build targets (`<Build targetVersion>`).
    #[serde(default)]
    pub target_version: Option<String>,
    /// Every configuration set, not only the active one.
    #[serde(default)]
    pub config_sets: Vec<ConfigSet>,
    /// Items in the Path of Building item list that no slot or tree socket uses.
    #[serde(default)]
    pub spare_items: Vec<BuildItem>,
    /// Everything else in the document that has no field of its own, as `(path, value)`:
    /// `Build.viewMode`, `Import.lastRealm`, `TimelessData.jewelTypeId`, `Party.…`,
    /// `TradeSearchWeights.…`, `Calcs.Input.…`, `TreeView.zoomLevel` and any element this
    /// reader does not know. Nothing of the source is dropped.
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// One Path of Building skill set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillSet {
    /// Path of Building's id of the set.
    pub id: Option<u32>,
    /// Title; `Skill set N` when the source leaves it empty.
    pub title: String,
    /// Whether this is the set active in the source.
    pub active: bool,
    /// Character levels the title names (see [`title_level_range`]).
    pub level_range: Option<(u32, u32)>,
    /// Indexes into [`Build::skill_groups`] of the set's groups.
    pub groups: Vec<usize>,
}

/// `<Import>` of a Path of Building document: the character the build was imported from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildOrigin {
    /// Link the build was imported from (`importLink`); what a refresh downloads again.
    pub link: Option<String>,
    /// Realm (`PC`, `SONY`, `XBOX`).
    pub realm: Option<String>,
    /// League of the character.
    pub league: Option<String>,
    /// SHA-1 of the account name, as Path of Building stores it.
    pub account_hash: Option<String>,
    /// SHA-1 of the character name.
    pub character_hash: Option<String>,
}

/// One set of the Configuration tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConfigSet {
    /// Path of Building's id of the set.
    pub id: Option<u32>,
    /// Title; `Default` when empty.
    pub title: String,
    /// Whether the saved numbers used this set.
    pub active: bool,
    /// `(setting, value)`, labelled as in [`BuildExtras::config`].
    pub inputs: Vec<(String, String)>,
    /// Values Path of Building assumed where the author entered none (`<Placeholder>`).
    pub placeholders: Vec<(String, String)>,
    /// Hand-typed modifiers of this set.
    pub custom_mods: Vec<String>,
}

/// A passive rewritten by a timeless jewel, as old Path of Building versions saved it
/// (`<EditedNodes>`). It applies while a timeless jewel with that seed is socketed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelessEdit {
    /// The jewel's seed (the number in its text).
    pub seed: u32,
    /// The passive.
    pub node: u32,
    /// Its new name, when it gets one.
    pub name: Option<String>,
    /// Its new icon.
    pub icon: Option<String>,
    /// Its new stat lines.
    pub stats: Vec<String>,
    /// Further attributes of the element, verbatim.
    pub other: Vec<(String, String)>,
}

/// A skill with its supports (a Path of Building socket group, or one Build Planner skill).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillGroup {
    /// The group's label, or the name of its first active gem.
    pub label: String,
    /// Title of the skill set the group belongs to; `Some` only when the source has several sets.
    pub set: Option<String>,
    /// Whether the group belongs to the set that is active in the source (always `true` with one set).
    pub active: bool,
    /// Equipment slot the gems are socketed in (`Body Armour`), when known.
    pub slot: Option<String>,
    /// Whether the group is enabled.
    pub enabled: bool,
    /// Whether this is the build's main skill.
    pub main: bool,
    /// Gems in socket order; in `.build` files the skill first, then its supports.
    pub gems: Vec<Gem>,
    /// Character levels `(from, to)` the group is meant for, when the source says.
    pub level_range: Option<(u32, u32)>,
    /// What grants the skill when it is not socketed gems: an item or a passive.
    #[serde(default)]
    pub source: Option<String>,
    /// Path of Exile 2: usable with weapon set 1, with weapon set 2. `None` when not stated.
    #[serde(default)]
    pub weapon_sets: Option<(bool, bool)>,
    /// How many copies of the group the build uses (two rings with the same skill), when not one.
    #[serde(default)]
    pub count: Option<u32>,
    /// Which of the group's active skills is the one calculated, from 1 (`mainActiveSkill`).
    #[serde(default)]
    pub main_active_skill: Option<u32>,
    /// Counted in Path of Building's "Full DPS".
    #[serde(default)]
    pub include_in_full_dps: bool,
    /// Attributes of the source without a field of their own, verbatim.
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// One gem of a [`SkillGroup`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gem {
    /// Display name (`Lightning Arrow`).
    pub name: String,
    /// Game id (`Metadata/Items/Gems/SkillGemLightningArrow`), when known.
    pub id: Option<String>,
    /// Gem level, when the source has one.
    pub level: Option<u32>,
    /// Gem quality in percent.
    pub quality: u32,
    /// Whether this is a support gem.
    pub support: bool,
    /// Whether the gem is enabled.
    pub enabled: bool,
    /// Author's hint for this gem, without markup.
    pub note: Option<String>,
    /// Character levels `(from, to)` the gem is meant for, when the source says.
    pub level_range: Option<(u32, u32)>,
    /// How many of this gem are socketed, when not one.
    #[serde(default)]
    pub count: Option<u32>,
    /// A corrupted gem (Path of Exile 2 records this).
    #[serde(default)]
    pub corrupted: bool,
    /// The minion a minion skill is set to summon.
    #[serde(default)]
    pub minion: Option<String>,
    /// The skill's game id (`skillId`), e.g. `Cyclone`.
    #[serde(default)]
    pub skill_id: Option<String>,
    /// Alternate quality (`Alternate1` is Anomalous, `Alternate2` Divergent, `Alternate3` Phantasmal); `None` for the default.
    #[serde(default)]
    pub quality_id: Option<String>,
    /// Which variant of the gem (`variantId`), e.g. a transfigured or Vaal version.
    #[serde(default)]
    pub variant_id: Option<String>,
    /// Which part of a multi-part skill is calculated, from 1.
    #[serde(default)]
    pub skill_part: Option<u32>,
    /// Stages the calculation assumes.
    #[serde(default)]
    pub stage_count: Option<u32>,
    /// Mines the calculation assumes.
    #[serde(default)]
    pub mine_count: Option<u32>,
    /// Which skill of the chosen minion is calculated, from 1.
    #[serde(default)]
    pub minion_skill: Option<u32>,
    /// Item set the minion wears (animated guardian), by Path of Building's id.
    #[serde(default)]
    pub minion_item_set: Option<u32>,
    /// Attributes of the source without a field of their own, verbatim.
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// A set of equipped items.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemSet {
    /// Set title (`Mapping`); `Default` when the source leaves it empty.
    pub title: String,
    /// Whether this is the set that is active in the source.
    pub active: bool,
    /// `(slot name, item)`. Path of Building slot names (`Body Armour`, `Ring 1`) or, for `.build`
    /// files, the game's inventory ids (`BodyArmour1`, `Ring1`).
    pub slots: Vec<(String, BuildItem)>,
    /// Path of Building's id of the set.
    #[serde(default)]
    pub id: Option<u32>,
    /// Character levels the title names (see [`title_level_range`]).
    #[serde(default)]
    pub level_range: Option<(u32, u32)>,
    /// The set fights with its second weapon set.
    #[serde(default)]
    pub use_second_weapon_set: bool,
    /// Attributes of the source without a field of their own, verbatim.
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// An item of a build.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct BuildItem {
    /// Item name; for normal and magic items the whole name line. Empty for a `.build` slot hint without a unique.
    pub name: String,
    /// Base type; equals `name` for normal and magic items, empty when unknown.
    pub base: String,
    /// `Normal`, `Magic`, `Rare`, `Unique` or `Relic`; empty when unknown.
    pub rarity: String,
    /// Whether the item is a unique.
    pub unique: bool,
    /// Quality in percent, when the source has it.
    pub quality: Option<u32>,
    /// How many of the leading entries of `mods` are implicit modifiers.
    pub implicit_count: usize,
    /// Modifier lines ready for display: only the selected variant, tags removed, ranges resolved.
    pub mods: Vec<String>,
    /// Author's hint for the slot, without markup.
    pub note: Option<String>,
    /// Character levels `(from, to)` the item is meant for, when the source says.
    pub level_range: Option<(u32, u32)>,
    #[serde(default)]
    pub item_level: Option<u32>,
    /// Level needed to wear it.
    #[serde(default)]
    pub level_req: Option<u32>,
    /// Sockets as the game writes them (`R-R-G B`): a dash links two sockets.
    #[serde(default)]
    pub sockets: Option<String>,
    /// `Shaper`, `Elder`, `Fractured`, `Synthesised` and the like.
    #[serde(default)]
    pub influences: Vec<String>,
    #[serde(default)]
    pub corrupted: bool,
    /// Path of Exile 2 runes and soul cores socketed in the item.
    #[serde(default)]
    pub runes: Vec<String>,
    /// Jewel radius, cluster jewel size, limits, catalysts and other facts: `(label, value)`.
    #[serde(default)]
    pub facts: Vec<(String, String)>,
    /// A flask the author marked as in use.
    #[serde(default)]
    pub active: bool,
    /// The item as the source writes it: Path of Building's item text, which Path of Building
    /// and the trade site's "copy item" readers accept.
    #[serde(default)]
    pub raw: Option<String>,
    /// Path of Building's id of the item.
    #[serde(default)]
    pub pob_id: Option<u32>,
    /// Column inside the inventory, for flasks and charms (`.build` `slot_x`).
    #[serde(default)]
    pub slot_x: Option<u32>,
    /// Row inside the inventory (`.build` `slot_y`).
    #[serde(default)]
    pub slot_y: Option<u32>,
    /// Attributes of the source without a field of their own, verbatim (`variant`, `itemPbURL`, …).
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// One passive tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeSpec {
    /// Title (`Endgame`); `Default` when the source leaves it empty.
    pub title: String,
    /// Tree version as the source writes it (`3_25`, `0_1`); empty when unknown.
    pub version: String,
    /// Whether this is the tree that is active in the source.
    pub active: bool,
    /// Number of allocated nodes.
    pub node_count: usize,
    /// Allocated nodes: numeric node ids for Path of Building, `PassiveSkills` ids (`strength89`) for `.build` files.
    pub nodes: Vec<String>,
    /// Author's hints, one `node: text` line per annotated node.
    pub notes: String,
    /// Character levels `(from, to)` the nodes are meant for, when the source says.
    pub level_range: Option<(u32, u32)>,
    /// Weapon set (0 to 2) the nodes belong to, for `.build` files that say.
    pub weapon_set: Option<u32>,
    /// Path of Exile mastery choices as `(mastery node, effect)`, from `<Spec masteryEffects>`.
    #[serde(default)]
    pub mastery_effects: Vec<(u32, u32)>,
    /// Path of Exile 2 attribute choices as `(node, "Strength" | "Dexterity" | "Intelligence")`,
    /// from `<AttributeOverride>`.
    #[serde(default)]
    pub attributes: Vec<(u32, String)>,
    /// Path of Exile 2 passives bound to a weapon set as `(node, set)`, from `<WeaponSetN>`.
    #[serde(default)]
    pub weapon_sets: Vec<(u32, u32)>,
    /// Jewels socketed in the tree as `(socket node, jewel)`.
    #[serde(default)]
    pub jewels: Vec<(u32, BuildItem)>,
    /// Passives replaced by something else (Path of Exile tattoos): `(node, new name, stats)`.
    #[serde(default)]
    pub overrides: Vec<(u32, String, Vec<String>)>,
    /// The author's note on single passives: `(node, text)`.
    #[serde(default)]
    pub node_notes: Vec<(u32, String)>,
    /// Path of Exile bloodline / alternate ascendancy, as Path of Building numbers it (from 1).
    #[serde(default)]
    pub secondary_ascendancy: Option<u32>,
    /// Class of this tree as Path of Building numbers it (the index into the tree's class list).
    /// A stage may use another class or ascendancy than the build as a whole.
    #[serde(default)]
    pub class_id: Option<u32>,
    /// Ascendancy of this tree, from 1 within the class; 0 is none.
    #[serde(default)]
    pub ascend_class_id: Option<u32>,
    /// Path of Building 2: the game's id of the class (`classInternalId`).
    #[serde(default)]
    pub class_internal_id: Option<String>,
    /// Path of Building 2: the game's id of the ascendancy (`ascendancyInternalId`).
    #[serde(default)]
    pub ascendancy_internal_id: Option<String>,
    /// The tree as a link to the official tree page (`<URL>`).
    #[serde(default)]
    pub url: Option<String>,
    /// How cluster-jewel passives are numbered (`clusterHashFormatVersion`); `None` is the old numbering.
    #[serde(default)]
    pub cluster_hash_format: Option<u32>,
    /// Passives rewritten by timeless jewels, for every seed the author looked at.
    #[serde(default)]
    pub timeless_edits: Vec<TimelessEdit>,
    /// `.build` files: where each entry of `nodes` stands in the file's passive list, which is
    /// the order to take them in.
    #[serde(default)]
    pub positions: Vec<usize>,
    /// Attributes of the source without a field of their own, verbatim.
    #[serde(default)]
    pub other: Vec<(String, String)>,
}

/// How the document behind a link is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteFormat {
    /// The body is a Path of Building code.
    PobCode,
    /// The body is a Solved Exile share page (HTML).
    SolvedExilePage,
    /// The body is poe.ninja's JSON for one character ([`parse_ninja_character`]).
    /// [`RemoteBuild::fetch_url`] contains the placeholder [`NINJA_VERSION_PLACEHOLDER`], to be
    /// replaced by the snapshot version of the league (see [`ninja_snapshot_version`]).
    NinjaCharacter,
}

/// Stands in [`RemoteBuild::fetch_url`] for the snapshot version poe.ninja's character API wants.
pub const NINJA_VERSION_PLACEHOLDER: &str = "{version}";

/// The snapshot version of a league in poe.ninja's `index-state` document
/// (`https://poe.ninja/poe1/api/data/index-state`, `…/poe2/api/data/index-state`):
/// `snapshotVersions[].{url, version}`. `league` is the league's URL name (`mercenaries`).
pub fn ninja_snapshot_version(index_state_json: &str, league: &str) -> Option<String> {
    let value: Value = serde_json::from_str(index_state_json).ok()?;
    let versions = value.get("snapshotVersions")?.as_array()?;
    let wanted = league.trim().to_ascii_lowercase();
    versions
        .iter()
        .find(|v| ["url", "snapshotName", "name"].iter().any(|k| v.get(*k).and_then(Value::as_str).is_some_and(|s| s.to_ascii_lowercase() == wanted)))
        .and_then(|v| v.get("version"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// A build link accepted by [`classify`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteBuild {
    /// Host, lower case without `www.` (`pobb.in`).
    pub host: String,
    /// The exact `https` URL to download.
    pub fetch_url: String,
    /// The page a person would open; stored as [`Build::link`].
    pub page_url: String,
    /// What the downloaded body is.
    pub format: RemoteFormat,
}

/// What a pasted string is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildInput {
    /// A Path of Building code (whitespace removed).
    PobCode(String),
    /// A Path of Building XML document.
    PobXml(String),
    /// A Build Planner `.build` JSON document.
    BuildFile(String),
    /// A link to a known build site.
    Remote(RemoteBuild),
}

// ---------------------------------------------------------------------------------------------
// classify
// ---------------------------------------------------------------------------------------------

fn is_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn looks_like_code(s: &str) -> bool {
    s.len() >= 16
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'='))
}

/// Decides what a pasted string is: a Path of Building code or XML document, a `.build` JSON
/// document, or a link to a known build site, for which the exact URL to download is returned.
///
/// Links must be `https` (a link pasted without a scheme is read as `https`), without user info
/// or port, on one of these hosts:
///
/// | pasted | downloaded |
/// |---|---|
/// | `pobb.in/<id>`, `pobb.in/u/<user>/<id>` | `https://pobb.in/<id>/raw` |
/// | `pastebin.com/<id>` | `https://pastebin.com/raw/<id>` |
/// | `poe.ninja/pob/<id>`, `poe.ninja/poe1/pob/<id>` | `https://poe.ninja/poe1/pob/raw/<id>` |
/// | `poe.ninja/poe2/pob/<id>` | `https://poe.ninja/poe2/pob/raw/<id>` |
/// | `maxroll.gg/poe/pob/<id>` | `https://maxroll.gg/poe/api/pob/<id>` |
/// | `maxroll.gg/poe2/pob/<id>` | `https://maxroll.gg/poe2/api/pob/<id>` |
/// | `app.solvedexile.com/b/<slug>` | the same page |
/// | `pob.codes/b/<id>` | `https://api.pob.codes/<id>/raw` |
/// | `pastebinp.com/<id>` | `https://pastebinp.com/raw/<id>` |
/// | `rentry.co/<id>` | `https://rentry.co/paste/<id>/raw` |
/// | `poedb.tw/pob/<id>` | `https://poedb.tw/pob/<id>/raw` |
/// | `poe.ninja/[poe1/\|poe2/]builds/<league>/character/<account>/<character>` | `https://poe.ninja/<game>/api/builds/{version}/character?account=…&name=…&overview=<league>` ([`RemoteFormat::NinjaCharacter`]) |
/// | `pob://<site>/<id>` (Path of Building's own link scheme) | as the site above |
///
/// The poe.ninja and Maxroll endpoints are the ones Path of Building itself downloads from
/// (`BuildSiteTools.lua` of both PoB repositories).
pub fn classify(input: &str) -> Result<BuildInput, BuildError> {
    let s = input.trim().trim_start_matches('\u{feff}').trim();
    if s.is_empty() {
        return Err(BuildError::Empty);
    }
    if s.starts_with('{') {
        return Ok(BuildInput::BuildFile(s.to_string()));
    }
    if s.starts_with('<') {
        return if s.contains("<PathOfBuilding") {
            Ok(BuildInput::PobXml(s.to_string()))
        } else {
            Err(BuildError::Unsupported("this XML is not a Path of Building document".into()))
        };
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") {
        return Err(BuildError::Unsupported("only https links are accepted".into()));
    }
    if let Some(rest) = lower.strip_prefix("https://").map(|_| &s["https://".len()..]) {
        return classify_url(rest).map(BuildInput::Remote);
    }
    // Path of Building's own scheme: pob://pobbin/<id>, pob://poeninja/<id>, …
    if let Some(rest) = lower.strip_prefix("pob:").map(|_| s["pob:".len()..].trim_start_matches(['/', '\\'])) {
        let (site, id) = rest.split_once(['/', '\\']).ok_or_else(|| BuildError::Unsupported("this pob: link names no build".into()))?;
        let id = id.trim_matches(['/', '\\']);
        let host = match site.to_ascii_lowercase().as_str() {
            "pobbin" => "pobb.in",
            "pastebin" => "pastebin.com",
            "pastebinproxy" => "pastebinp.com",
            "poeninja" => "poe.ninja/pob",
            "maxroll" => "maxroll.gg/poe/pob",
            "pobcodes" => "pob.codes/b",
            "rentry" => "rentry.co",
            "poedb" => "poedb.tw/pob",
            other => return Err(BuildError::Unsupported(format!("pob: links to {other} are not supported"))),
        };
        return classify_url(&format!("{host}/{id}")).map(BuildInput::Remote);
    }
    if lower.contains("://") {
        return Err(BuildError::Unsupported("only https links are accepted".into()));
    }
    // A link pasted without its scheme (`pobb.in/abc`): codes never contain a dot.
    if !s.contains(char::is_whitespace)
        && s.contains('.')
        && s.contains('/')
        && let Ok(remote) = classify_url(s)
    {
        return Ok(BuildInput::Remote(remote));
    }
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if looks_like_code(&compact) {
        return Ok(BuildInput::PobCode(compact));
    }
    Err(BuildError::Unsupported("this does not look like a build".into()))
}

/// `rest` is everything after `https://`.
fn classify_url(rest: &str) -> Result<RemoteBuild, BuildError> {
    let bad = |why: &str| BuildError::Unsupported(why.to_string());
    if rest.len() > 512 || rest.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return Err(bad("this link is malformed"));
    }
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') || authority.contains(':') {
        return Err(bad("links with a user name or port are not accepted"));
    }
    let host = authority.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let segs: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // poe.ninja character pages carry account and character names, which may be percent-encoded.
    let is_name = |s: &str| !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'%' | b'.' | b'~'));
    let ninja_character = host == "poe.ninja" && segs.contains(&"character");
    if segs.iter().any(|p| if ninja_character { !is_name(p) } else { !is_id(p) }) {
        return Err(bad("this link is malformed"));
    }
    let remote = |fetch_url: String, page_url: String, format: RemoteFormat| RemoteBuild {
        host: host.clone(),
        fetch_url,
        page_url,
        format,
    };
    let no_build = || bad(&format!("this {host} link does not point at a build"));
    match host.as_str() {
        "pobb.in" => {
            let segs = segs.strip_suffix(&["raw"]).unwrap_or(&segs);
            let id = match segs {
                [id] if *id != "u" && *id != "pob" => (*id).to_string(),
                ["pob", id] => (*id).to_string(),
                ["u", user, id] => format!("u/{user}/{id}"),
                _ => return Err(no_build()),
            };
            Ok(remote(
                format!("https://pobb.in/{id}/raw"),
                format!("https://pobb.in/{id}"),
                RemoteFormat::PobCode,
            ))
        }
        "pastebin.com" => match segs.as_slice() {
            [id] | ["raw", id] if *id != "raw" => Ok(remote(
                format!("https://pastebin.com/raw/{id}"),
                format!("https://pastebin.com/{id}"),
                RemoteFormat::PobCode,
            )),
            _ => Err(no_build()),
        },
        "poe.ninja" if ninja_character => {
            // poe.ninja/builds/<league>/character/<account>/<character> and the same under /poe1, /poe2.
            let (game, league, account, character) = match segs.as_slice() {
                ["builds", league, "character", account, character] | ["poe1", "builds", league, "character", account, character] => ("poe1", *league, *account, *character),
                ["poe2", "builds", league, "character", account, character] => ("poe2", *league, *account, *character),
                _ => return Err(no_build()),
            };
            Ok(remote(
                format!("https://poe.ninja/{game}/api/builds/{NINJA_VERSION_PLACEHOLDER}/character?account={account}&name={character}&overview={league}"),
                format!("https://poe.ninja/{game}/builds/{league}/character/{account}/{character}"),
                RemoteFormat::NinjaCharacter,
            ))
        }
        "pob.codes" | "api.pob.codes" => match segs.as_slice() {
            ["b", id] | [id, "raw"] | [id] if *id != "b" => Ok(remote(format!("https://api.pob.codes/{id}/raw"), format!("https://pob.codes/b/{id}"), RemoteFormat::PobCode)),
            _ => Err(no_build()),
        },
        "pastebinp.com" => match segs.as_slice() {
            [id] | ["raw", id] if *id != "raw" => Ok(remote(format!("https://pastebinp.com/raw/{id}"), format!("https://pastebin.com/{id}"), RemoteFormat::PobCode)),
            _ => Err(no_build()),
        },
        "rentry.co" => match segs.as_slice() {
            [id] | [id, "raw"] | ["paste", id, "raw"] if *id != "paste" => Ok(remote(format!("https://rentry.co/paste/{id}/raw"), format!("https://rentry.co/{id}"), RemoteFormat::PobCode)),
            _ => Err(no_build()),
        },
        "poedb.tw" => match segs.as_slice() {
            ["pob", id] | ["pob", id, "raw"] | [_, "pob", id] | [_, "pob", id, "raw"] => Ok(remote(format!("https://poedb.tw/pob/{id}/raw"), format!("https://poedb.tw/pob/{id}"), RemoteFormat::PobCode)),
            _ => Err(no_build()),
        },
        "poe.ninja" => {
            let (game, id) = match segs.as_slice() {
                ["pob", id] | ["pob", "raw", id] | ["poe1", "pob", id] | ["poe1", "pob", "raw", id] => ("poe1", *id),
                ["poe2", "pob", id] | ["poe2", "pob", "raw", id] => ("poe2", *id),
                _ => return Err(no_build()),
            };
            if id == "raw" {
                return Err(no_build());
            }
            Ok(remote(
                format!("https://poe.ninja/{game}/pob/raw/{id}"),
                format!("https://poe.ninja/{game}/pob/{id}"),
                RemoteFormat::PobCode,
            ))
        }
        "maxroll.gg" => match segs.as_slice() {
            [game @ ("poe" | "poe2"), "pob", id] | [game @ ("poe" | "poe2"), "api", "pob", id] => Ok(remote(
                format!("https://maxroll.gg/{game}/api/pob/{id}"),
                format!("https://maxroll.gg/{game}/pob/{id}"),
                RemoteFormat::PobCode,
            )),
            _ => Err(no_build()),
        },
        "app.solvedexile.com" => match segs.as_slice() {
            ["b", slug] => {
                let url = format!("https://app.solvedexile.com/b/{slug}");
                Ok(remote(url.clone(), url, RemoteFormat::SolvedExilePage))
            }
            _ => Err(no_build()),
        },
        other => Err(bad(&format!("links to {other} are not supported"))),
    }
}

/// Parses anything [`classify`] recognises that needs no download. A link fails with
/// [`BuildError::NeedsFetch`] carrying the URL to download.
pub fn parse_build(input: &str) -> Result<Build, BuildError> {
    match classify(input)? {
        BuildInput::PobCode(code) => parse_pob_code(&code),
        BuildInput::PobXml(xml) => parse_pob_xml(&xml),
        BuildInput::BuildFile(json) => parse_build_file(&json),
        BuildInput::Remote(remote) => Err(BuildError::NeedsFetch(remote.fetch_url)),
    }
}

/// Parses the body downloaded from [`RemoteBuild::fetch_url`] and records the page as the build's link.
pub fn parse_remote(remote: &RemoteBuild, body: &str) -> Result<Build, BuildError> {
    match remote.format {
        RemoteFormat::PobCode => {
            let mut build = parse_pob_code(body)?;
            build.link = Some(remote.page_url.clone());
            Ok(build)
        }
        RemoteFormat::SolvedExilePage => parse_solved_exile_page(body, Some(&remote.page_url)),
        RemoteFormat::NinjaCharacter => parse_ninja_character(body, Some(&remote.page_url)),
    }
}

// ---------------------------------------------------------------------------------------------
// Path of Building
// ---------------------------------------------------------------------------------------------

/// Decodes a Path of Building export code into its XML document.
///
/// The code is base64 of zlib-deflated XML. Both the URL-safe and the standard alphabet are
/// accepted, padding is optional and whitespace is ignored. Fails with [`BuildError::TooLarge`]
/// when the XML would be larger than [`MAX_POB_XML_BYTES`].
pub fn decode_pob_code(code: &str) -> Result<String, BuildError> {
    if code.len() > MAX_POB_CODE_CHARS {
        return Err(BuildError::BadCode("it is far too long".into()));
    }
    let mut cleaned = Vec::with_capacity(code.len());
    for c in code.chars() {
        match c {
            '-' => cleaned.push(b'+'),
            '_' => cleaned.push(b'/'),
            '=' => {}
            c if c.is_whitespace() || c == '\u{feff}' => {}
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => cleaned.push(c as u8),
            c => return Err(BuildError::BadCode(format!("unexpected character {c:?}"))),
        }
    }
    if cleaned.is_empty() {
        return Err(BuildError::Empty);
    }
    let engine = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let deflated = engine
        .decode(&cleaned)
        .map_err(|_| BuildError::BadCode("the text is cut off or not base64".into()))?;
    let mut xml = Vec::new();
    let limit = MAX_POB_XML_BYTES as u64 + 1;
    flate2::read::ZlibDecoder::new(deflated.as_slice())
        .take(limit)
        .read_to_end(&mut xml)
        .map_err(|_| BuildError::BadCode("the data is cut off or not compressed build data".into()))?;
    if xml.len() > MAX_POB_XML_BYTES {
        return Err(BuildError::TooLarge { limit: MAX_POB_XML_BYTES });
    }
    String::from_utf8(xml).map_err(|_| BuildError::BadCode("the decoded data is not text".into()))
}

/// Decodes and parses a Path of Building export code.
pub fn parse_pob_code(code: &str) -> Result<Build, BuildError> {
    let mut build = parse_pob_xml(&decode_pob_code(code)?)?;
    // Hand back exactly what was pasted.
    build.extras.raw = Some(code.chars().filter(|c| !c.is_whitespace() && *c != '\u{feff}').collect());
    Ok(build)
}

fn opt_text(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty() && *s != "None" && *s != "nil")
        .map(str::to_string)
}

fn attr_bool(node: roxmltree::Node<'_, '_>, name: &str, default: bool) -> bool {
    match node.attribute(name) {
        Some("true") => true,
        Some("false") | Some("nil") => false,
        _ => default,
    }
}

fn attr_u32(node: roxmltree::Node<'_, '_>, name: &str) -> Option<u32> {
    node.attribute(name)
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| *v >= 0.0 && *v < 1e9)
        .map(|v| v as u32)
}

/// The attributes of `node` this reader has no field for.
fn other_attributes(node: roxmltree::Node<'_, '_>, known: &[&str]) -> Vec<(String, String)> {
    node.attributes().filter(|a| !known.contains(&a.name())).map(|a| (a.name().to_string(), a.value().to_string())).collect()
}

/// How deep [`dump_element`] follows nested elements. Path of Building nests a few levels; a
/// pasted code nesting thousands would otherwise overflow the stack.
const MAX_DUMP_DEPTH: usize = 16;

/// Records every attribute and text of `node` and its descendants as `(path, value)`.
fn dump_element(node: roxmltree::Node<'_, '_>, path: &str, out: &mut Vec<(String, String)>) {
    dump_element_at(node, path, out, 0);
}

fn dump_element_at(node: roxmltree::Node<'_, '_>, path: &str, out: &mut Vec<(String, String)>, depth: usize) {
    for a in node.attributes() {
        out.push((format!("{path}.{}", a.name()), a.value().to_string()));
    }
    let text: String = node.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>().trim().to_string();
    if !text.is_empty() {
        out.push((path.to_string(), text));
    }
    if depth >= MAX_DUMP_DEPTH {
        return;
    }
    for c in node.children().filter(|c| c.is_element()) {
        dump_element_at(c, &format!("{path}.{}", c.tag_name().name()), out, depth + 1);
    }
}

fn child<'a, 'i>(node: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    node.children().find(|c| c.has_tag_name(name))
}

fn children<'a, 'i: 'a>(node: roxmltree::Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> + 'a {
    node.children().filter(move |c| c.has_tag_name(name))
}

/// Parses a Path of Building XML document. The root element decides the game:
/// `<PathOfBuilding>` is PoE1, `<PathOfBuilding2>` is PoE2.
///
/// Every skill set, item set and tree spec is kept; the ones active in the document are flagged.
/// Item sockets, tree jewels, tattoos, node notes, configuration and every saved stat are read too.
pub fn parse_pob_xml(xml: &str) -> Result<Build, BuildError> {
    let text = xml.trim().trim_start_matches('\u{feff}');
    if text.is_empty() {
        return Err(BuildError::Empty);
    }
    let doc = roxmltree::Document::parse(text).map_err(|e| BuildError::Xml(e.to_string()))?;
    let root = doc.root_element();
    let game = match root.tag_name().name() {
        "PathOfBuilding" => Game::Poe1,
        "PathOfBuilding2" => Game::Poe2,
        other => {
            return Err(BuildError::Xml(format!("expected a <PathOfBuilding> document, found <{other}>")));
        }
    };

    let build_node = child(root, "Build");
    let class = build_node.and_then(|b| opt_text(b.attribute("className"))).unwrap_or_default();
    let ascendancy = build_node.and_then(|b| opt_text(b.attribute("ascendClassName")));
    let level = build_node.and_then(|b| attr_u32(b, "level")).filter(|l| *l > 0);
    let main_group = build_node.and_then(|b| attr_u32(b, "mainSocketGroup")).unwrap_or(1) as usize;
    let summary = build_node.map(pob_summary).unwrap_or_default();

    let (skill_groups, skill_sets) = child(root, "Skills").map(|s| pob_skills(s, main_group, game)).unwrap_or_default();
    let all_items = child(root, "Items").map(pob_item_list).unwrap_or_default();
    // Every slot and jewel socket keeps its own copy of the item it names: a short code that
    // names one huge item from thousands of slots would otherwise run the memory out.
    let sizes = items_by_id(&all_items);
    let copied: usize = root
        .descendants()
        .filter(|n| n.has_tag_name("Slot") || n.has_tag_name("Socket"))
        .filter_map(|n| sizes.get(n.attribute("itemId")?.trim()))
        .map(|item| item_weight(item))
        .fold(0, usize::saturating_add);
    if copied > MAX_ITEM_COPY_BYTES {
        return Err(BuildError::Xml("it puts its items into far more slots than a character has".into()));
    }
    let item_sets = child(root, "Items").map(|i| pob_items(i, &all_items, game)).unwrap_or_default();
    let trees = child(root, "Tree").map(|t| pob_trees(t, &all_items, game)).unwrap_or_default();
    let mut extras = pob_extras(root, build_node);
    extras.skill_sets = skill_sets;
    extras.raw = encode_pob_code(text).ok();
    let used: HashSet<Option<u32>> = item_sets.iter().flat_map(|s| s.slots.iter().map(|(_, i)| i.pob_id)).chain(trees.iter().flat_map(|t| t.jewels.iter().map(|(_, i)| i.pob_id))).collect();
    extras.spare_items = all_items.iter().filter(|(_, item)| !used.contains(&item.pob_id)).map(|(_, item)| item.clone()).collect();
    let notes = child(root, "Notes").and_then(|n| n.text()).map(strip_pob_colors).unwrap_or_default();

    let who = ascendancy.clone().unwrap_or_else(|| class.clone());
    let name = match (level, who.is_empty()) {
        (Some(l), false) => format!("Level {l} {who}"),
        (None, false) => who,
        (Some(l), true) => format!("Level {l} build"),
        (None, true) => "Path of Building build".to_string(),
    };

    Ok(Build {
        game,
        name,
        author: None,
        link: None,
        class,
        ascendancy,
        level,
        source: BuildSource::PathOfBuilding,
        notes,
        skill_groups,
        item_sets,
        trees,
        summary,
        extras,
    })
}

/// `Item:Mageblood` → `Mageblood`; `Tree:12345` → `Passive tree`.
fn skill_source(text: &str) -> String {
    match text.split_once(':') {
        // Path of Building writes `Item:<id>:<name>, <base>`.
        Some(("Item", name)) => {
            let name = name.split_once(':').filter(|(id, _)| !id.is_empty() && id.trim().bytes().all(|b| b.is_ascii_digit())).map_or(name, |(_, n)| n);
            name.split(',').next().unwrap_or(name).trim().to_string()
        }
        Some(("Tree", _)) => "Passive tree".to_string(),
        Some((kind, rest)) if rest.trim().is_empty() => kind.trim().to_string(),
        Some((_, rest)) => rest.trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// A calculated number as Path of Building would show it: whole when large, two decimals when
/// small and fractional.
fn format_number(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v.abs() >= 100.0 || (v - v.round()).abs() < 0.005 {
        return format_stat(v);
    }
    let text = format!("{v:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Stat names Path of Building uses that do not read well when merely split into words.
const STAT_LABELS: &[(&str, &str)] = &[
    ("Str", "Strength"),
    ("Dex", "Dexterity"),
    ("Int", "Intelligence"),
    ("TotalEHP", "Effective hit pool"),
    ("TotalDPS", "Hit DPS"),
    ("TotalDot", "Damage over time"),
    ("TotalDotDPS", "Total DoT DPS"),
    ("CombinedDPS", "Combined DPS"),
    ("FullDPS", "Full DPS"),
    ("Speed", "Attacks / casts per second"),
    ("HitSpeed", "Hits per second"),
    ("CritChance", "Critical hit chance %"),
    ("PreEffectiveCritChance", "Critical hit chance % (before luck)"),
    ("CritMultiplier", "Critical damage multiplier"),
    ("HitChance", "Hit chance %"),
    ("AverageHit", "Average hit"),
    ("AverageDamage", "Average damage"),
    ("AverageBurstDamage", "Average burst damage"),
    ("LifeUnreserved", "Unreserved life"),
    ("LifeUnreservedPercent", "Unreserved life %"),
    ("ManaUnreserved", "Unreserved mana"),
    ("ManaUnreservedPercent", "Unreserved mana %"),
    ("LifeRegenRecovery", "Life regeneration / s"),
    ("ManaRegenRecovery", "Mana regeneration / s"),
    ("EnergyShieldRegenRecovery", "Energy shield regeneration / s"),
    ("LifeLeechGainRate", "Life leech / s"),
    ("ManaLeechGainRate", "Mana leech / s"),
    ("EnergyShieldLeechGainRate", "Energy shield leech / s"),
    ("EffectiveMovementSpeedMod", "Movement speed multiplier"),
    ("BlockChance", "Block chance %"),
    ("SpellBlockChance", "Spell block chance %"),
    ("EffectiveBlockChance", "Block chance % (effective)"),
    ("EffectiveSpellBlockChance", "Spell block chance % (effective)"),
    ("SpellSuppressionChance", "Spell suppression chance %"),
    ("EffectiveSpellSuppressionChance", "Spell suppression chance % (effective)"),
    ("AttackDodgeChance", "Attack dodge chance %"),
    ("SpellDodgeChance", "Spell dodge chance %"),
    ("MeleeEvadeChance", "Evade chance % (melee)"),
    ("ProjectileEvadeChance", "Evade chance % (projectiles)"),
    ("EvadeChance", "Evade chance %"),
    ("PhysicalDamageReduction", "Physical damage reduction %"),
    ("FireResist", "Fire resistance %"),
    ("ColdResist", "Cold resistance %"),
    ("LightningResist", "Lightning resistance %"),
    ("ChaosResist", "Chaos resistance %"),
    ("FireResistOverCap", "Fire resistance over cap %"),
    ("ColdResistOverCap", "Cold resistance over cap %"),
    ("LightningResistOverCap", "Lightning resistance over cap %"),
    ("ChaosResistOverCap", "Chaos resistance over cap %"),
    ("ReqStr", "Strength required"),
    ("ReqDex", "Dexterity required"),
    ("ReqInt", "Intelligence required"),
    ("ReqOmni", "Omniscience required"),
    ("Devotion", "Devotion"),
    ("WithPoisonDPS", "DPS with poison"),
    ("WithBleedDPS", "DPS with bleed"),
    ("WithIgniteDPS", "DPS with ignite"),
    ("WithImpaleDPS", "DPS with impale"),
    ("ImpaleDPS", "Impale DPS"),
    ("BleedDPS", "Bleed DPS"),
    ("IgniteDPS", "Ignite DPS"),
    ("PoisonDPS", "Poison DPS"),
    ("PoisonDamage", "Damage per poison"),
    ("DecayDPS", "Decay DPS"),
    ("CullingDPS", "Culling DPS"),
    ("ReservationDPS", "Reservation DPS"),
    ("TotalPoisonDPS", "Total poison DPS"),
    ("ManaCost", "Mana cost"),
    ("ManaPerSecondCost", "Mana cost / s"),
    ("LifeCost", "Life cost"),
    ("LifePerSecondCost", "Life cost / s"),
    ("AreaOfEffectRadiusMetres", "Area radius (m)"),
    ("Cooldown", "Cooldown (s)"),
    ("SealCooldown", "Seal gain (s)"),
    ("SealMax", "Maximum seals"),
    ("TotemPlacementTime", "Totem placement (s)"),
    ("TrapThrowingTime", "Trap throw (s)"),
    ("MineLayingTime", "Mine throw (s)"),
    ("EnduranceChargesMax", "Maximum endurance charges"),
    ("FrenzyChargesMax", "Maximum frenzy charges"),
    ("PowerChargesMax", "Maximum power charges"),
];

fn stat_label(name: &str) -> String {
    if let Some((_, label)) = STAT_LABELS.iter().find(|(n, _)| *n == name) {
        return (*label).to_string();
    }
    // `Spec:LifeInc`: what the passive tree alone adds, as Path of Building's sidebar shows it.
    if let Some(kind) = name.strip_prefix("Spec:").and_then(|n| n.strip_suffix("Inc")) {
        return format!("{} % increased from the tree", stat_label(kind));
    }
    if let Some(kind) = name.strip_suffix("MaximumHitTaken") {
        return format!("Maximum {} hit taken", split_camel_case(kind).to_lowercase());
    }
    let words = split_camel_case(name);
    let mut out = String::with_capacity(words.len());
    for (i, w) in words.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        // Later words in lower case, except acronyms (DPS, EHP).
        if i > 0 && !(w.len() > 1 && w.chars().all(|c| c.is_ascii_uppercase())) {
            out.push_str(&w.to_lowercase());
        } else {
            out.push_str(w);
        }
    }
    out
}

fn stat_rows(parent: roxmltree::Node<'_, '_>, element: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for n in children(parent, element) {
        let (Some(name), Some(value)) = (opt_text(n.attribute("stat")), n.attribute("value").and_then(|v| v.trim().parse::<f64>().ok())) else { continue };
        if !value.is_finite() || value == 0.0 {
            continue;
        }
        let label = if element == "FullDPSSkill" {
            let mut l = name;
            for extra in [n.attribute("skillPart"), n.attribute("source")].into_iter().flatten().map(str::trim).filter(|e| !e.is_empty()) {
                l.push_str(&format!(" ({extra})"));
            }
            l
        } else {
            stat_label(&name)
        };
        if seen.insert(label.clone()) {
            out.push((label, format_number(value)));
        }
    }
    out
}

/// `conditionEnemyShocked` → `Enemy shocked`; `useFrenzyCharges` → `Frenzy charges`.
fn config_label(name: &str) -> String {
    let trimmed = ["condition", "use", "buff", "misc_", "multiplier"].iter().find_map(|p| name.strip_prefix(p).filter(|r| r.chars().next().is_some_and(|c| c.is_uppercase() || *p == "misc_"))).unwrap_or(name);
    let label = stat_label(trimmed);
    let mut chars = label.chars();
    let label = match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => label,
    };
    if name.starts_with("multiplier") { format!("{label} (count)") } else { label }
}

fn pob_extras(root: roxmltree::Node<'_, '_>, build: Option<roxmltree::Node<'_, '_>>) -> BuildExtras {
    let mut x = BuildExtras::default();
    if let Some(b) = build {
        x.target_version = opt_text(b.attribute("targetVersion"));
        for (name, value) in other_attributes(b, &["className", "ascendClassName", "level", "mainSocketGroup", "bandit", "pantheonMajorGod", "pantheonMinorGod", "targetVersion"]) {
            x.other.push((format!("Build.{name}"), value));
        }
        for el in b.children().filter(|c| c.is_element() && !matches!(c.tag_name().name(), "PlayerStat" | "FullDPSSkill" | "MinionStat" | "Spectre" | "BeastCompanion" | "Buffs")) {
            dump_element(el, &format!("Build.{}", el.tag_name().name()), &mut x.other);
        }
        x.bandit = b.attribute("bandit").map(str::trim).filter(|v| !v.is_empty()).map(|v| if v == "None" { "Kill all".to_string() } else { v.to_string() });
        for god in ["pantheonMajorGod", "pantheonMinorGod"] {
            if let Some(g) = opt_text(b.attribute(god)) {
                x.pantheon.push(split_camel_case(&g));
            }
        }
        x.stats = stat_rows(b, "PlayerStat");
        x.skill_dps = stat_rows(b, "FullDPSSkill");
        x.minion_stats = stat_rows(b, "MinionStat");
        for kind in ["Spectre", "BeastCompanion"] {
            x.spectres.extend(children(b, kind).filter_map(|s| opt_text(s.attribute("id"))).map(|id| split_camel_case(id.rsplit('/').next().unwrap_or(&id))));
        }
        if let Some(buffs) = child(b, "Buffs") {
            for list in ["buffList", "combatList", "curseList"] {
                x.buffs.extend(buffs.attribute(list).unwrap_or_default().split(',').map(str::trim).filter(|v| !v.is_empty()).map(str::to_string));
            }
            x.buffs.dedup();
        }
    }
    if let Some(config) = child(root, "Config") {
        // Newer documents wrap the inputs in sets; the active one is what the numbers used.
        let sets: Vec<roxmltree::Node<'_, '_>> = children(config, "ConfigSet").collect();
        let active = config.attribute("activeConfigSet").unwrap_or("1").trim();
        let holder = sets.iter().find(|s| s.attribute("id").map(str::trim) == Some(active)).or(sets.first()).copied().unwrap_or(config);
        let holders: Vec<roxmltree::Node<'_, '_>> = if sets.is_empty() { vec![config] } else { sets.clone() };
        for (i, set) in holders.iter().enumerate() {
            let mut entry = ConfigSet { id: attr_u32(*set, "id"), title: opt_text(set.attribute("title")).unwrap_or_else(|| "Default".to_string()), active: *set == holder, ..ConfigSet::default() };
            for (element, placeholder) in [("Input", false), ("Placeholder", true)] {
                for input in children(*set, element) {
                    let Some(name) = opt_text(input.attribute("name")) else { continue };
                    if name == "customMods" {
                        entry.custom_mods.extend(input.attribute("string").unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(strip_pob_colors));
                        continue;
                    }
                    let value = if let Some(b) = input.attribute("boolean") {
                        if b.trim() == "true" { "yes".to_string() } else { "no".to_string() }
                    } else if let Some(n) = input.attribute("number").and_then(|n| n.trim().parse::<f64>().ok()) {
                        format_number(n)
                    } else if let Some(t) = input.attribute("string") {
                        strip_pob_colors(t)
                    } else {
                        continue;
                    };
                    if placeholder { entry.placeholders.push((config_label(&name), value)) } else { entry.inputs.push((config_label(&name), value)) }
                }
            }
            for block in children(*set, "CustomModifierBlock").filter(|b| attr_bool(*b, "enabled", true)) {
                entry.custom_mods.extend(block.text().unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(strip_pob_colors));
            }
            for (name, value) in other_attributes(*set, &["id", "title", "activeConfigSet"]) {
                x.other.push((format!("Config[{}].{name}", i + 1), value));
            }
            x.config_sets.push(entry);
        }
        for input in children(holder, "Input") {
            let Some(name) = opt_text(input.attribute("name")) else { continue };
            if name == "customMods" {
                x.custom_mods.extend(input.attribute("string").unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(strip_pob_colors));
                continue;
            }
            // The bandit and pantheon are reported on their own.
            if matches!(name.as_str(), "bandit" | "pantheonMajorGod" | "pantheonMinorGod") {
                continue;
            }
            let value = if let Some(b) = input.attribute("boolean") {
                if b.trim() == "true" { "yes".to_string() } else { "no".to_string() }
            } else if let Some(n) = input.attribute("number").and_then(|n| n.trim().parse::<f64>().ok()) {
                format_number(n)
            } else if let Some(t) = opt_text(input.attribute("string")) {
                let t = strip_pob_colors(&t);
                if t.chars().all(|c| c.is_ascii_uppercase() || c == '_') { t.replace('_', " ").to_lowercase() } else { t }
            } else {
                continue;
            };
            x.config.push((config_label(&name), value));
        }
        for block in children(holder, "CustomModifierBlock").filter(|b| attr_bool(*b, "enabled", true)) {
            x.custom_mods.extend(block.text().unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(strip_pob_colors));
        }
    }
    if let Some(import) = child(root, "Import") {
        let origin = BuildOrigin {
            link: opt_text(import.attribute("importLink")),
            realm: opt_text(import.attribute("lastRealm")),
            league: opt_text(import.attribute("lastLeague")),
            account_hash: opt_text(import.attribute("lastAccountHash")),
            character_hash: opt_text(import.attribute("lastCharacterHash")),
        };
        if origin != BuildOrigin::default() {
            x.origin = Some(origin);
        }
    }
    // Attributes of the containers, and every element without a reader of its own.
    for (tag, known) in [("Skills", &["activeSkillSet"][..]), ("Items", &["activeItemSet", "useSecondWeaponSet"][..]), ("Tree", &["activeSpec"][..]), ("Config", &["activeConfigSet"][..])] {
        if let Some(el) = child(root, tag) {
            for (name, value) in other_attributes(el, known) {
                x.other.push((format!("{tag}.{name}"), value));
            }
        }
    }
    for (name, value) in other_attributes(root, &[]) {
        x.other.push((format!("PathOfBuilding.{name}"), value));
    }
    for el in root.children().filter(|c| c.is_element() && !matches!(c.tag_name().name(), "Build" | "Skills" | "Items" | "Tree" | "Notes" | "Config")) {
        dump_element(el, el.tag_name().name(), &mut x.other);
    }
    x
}

/// Thousands separators for a whole number.
fn group_thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    if n < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn format_stat(v: f64) -> String {
    if v.is_finite() && v.abs() < 9e18 {
        group_thousands(v.round() as i64)
    } else {
        "0".to_string()
    }
}

fn pob_summary(build: roxmltree::Node<'_, '_>) -> Vec<(String, String)> {
    let stat = |name: &str| -> Option<f64> {
        children(build, "PlayerStat")
            .find(|n| n.attribute("stat") == Some(name))
            .and_then(|n| n.attribute("value"))
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let mut out = Vec::new();
    let mut push = |label: &str, value: Option<f64>, keep_zero: bool, suffix: &str| {
        if let Some(v) = value
            && (keep_zero || v.round() != 0.0)
        {
            out.push((label.to_string(), format!("{}{suffix}", format_stat(v))));
        }
    };
    push("Life", stat("Life"), true, "");
    push("Energy Shield", stat("EnergyShield"), false, "");
    push("Mana", stat("Mana"), false, "");
    push("Spirit", stat("Spirit"), false, "");
    push("Effective HP", stat("TotalEHP"), false, "");
    let dps = ["FullDPS", "CombinedDPS", "TotalDPS", "TotalDotDPS"]
        .iter()
        .filter_map(|s| stat(s))
        .find(|v| v.round() != 0.0);
    push("DPS", dps, false, "");
    for (label, name) in [
        ("Fire Res", "FireResist"),
        ("Cold Res", "ColdResist"),
        ("Lightning Res", "LightningResist"),
        ("Chaos Res", "ChaosResist"),
    ] {
        push(label, stat(name), true, "%");
    }
    out
}

fn pob_gem(node: roxmltree::Node<'_, '_>) -> Gem {
    let id = opt_text(node.attribute("gemId"));
    let skill_id = node.attribute("skillId").unwrap_or_default().trim();
    let name_spec = node.attribute("nameSpec").unwrap_or_default().trim();
    let support = id.as_deref().is_some_and(|i| i.contains("SupportGem")) || skill_id.starts_with("Support") || name_spec.ends_with(" Support");
    let name = if !name_spec.is_empty() {
        name_spec.to_string()
    } else if let Some(id) = &id {
        gem_name_from_id(id)
    } else if !skill_id.is_empty() {
        let base = skill_id.strip_suffix("Player").unwrap_or(skill_id);
        split_camel_case(base.strip_prefix("Support").filter(|r| !r.is_empty()).unwrap_or(base))
    } else {
        "Unknown gem".to_string()
    };
    Gem {
        name,
        id,
        level: attr_u32(node, "level"),
        quality: attr_u32(node, "quality").unwrap_or(0),
        support,
        enabled: attr_bool(node, "enabled", true),
        level_range: None,
        count: attr_u32(node, "count").filter(|c| *c > 1),
        corrupted: attr_bool(node, "corrupted", false),
        minion: opt_text(node.attribute("skillMinion")).map(|m| split_camel_case(m.rsplit('/').next().unwrap_or(&m))),
        note: opt_text(node.attribute("note")).map(|n| strip_pob_colors(&n)),
        skill_id: opt_text(node.attribute("skillId")),
        quality_id: opt_text(node.attribute("qualityId")).filter(|q| q != "Default"),
        variant_id: opt_text(node.attribute("variantId")),
        skill_part: attr_u32(node, "skillPart"),
        stage_count: attr_u32(node, "skillStageCount"),
        mine_count: attr_u32(node, "skillMineCount"),
        minion_skill: attr_u32(node, "skillMinionSkill"),
        minion_item_set: attr_u32(node, "skillMinionItemSet"),
        other: other_attributes(
            node,
            &[
                "gemId", "skillId", "nameSpec", "level", "quality", "enabled", "count", "corrupted", "skillMinion", "note", "qualityId", "variantId", "skillPart",
                "skillStageCount", "skillMineCount", "skillMinionSkill", "skillMinionItemSet",
            ],
        ),
    }
}

fn pob_skills(skills: roxmltree::Node<'_, '_>, main_group: usize, game: Game) -> (Vec<SkillGroup>, Vec<SkillSet>) {
    // Old documents have <Skill> directly under <Skills>; newer ones wrap them in <SkillSet>.
    let sets: Vec<roxmltree::Node<'_, '_>> = children(skills, "SkillSet").collect();
    let active_id = skills.attribute("activeSkillSet").unwrap_or("1").trim();
    let containers: Vec<(roxmltree::Node<'_, '_>, Option<String>, bool)> = if sets.is_empty() {
        vec![(skills, None, true)]
    } else {
        let several = sets.len() > 1;
        let any_active = sets.iter().any(|s| s.attribute("id").map(str::trim) == Some(active_id));
        sets.iter()
            .enumerate()
            .map(|(i, set)| {
                let active = if any_active {
                    set.attribute("id").map(str::trim) == Some(active_id)
                } else {
                    i == 0
                };
                let title = opt_text(set.attribute("title")).unwrap_or_else(|| format!("Skill set {}", i + 1));
                (*set, several.then_some(title), active)
            })
            .collect()
    };
    let titles: Vec<String> = sets.iter().enumerate().map(|(i, set)| opt_text(set.attribute("title")).unwrap_or_else(|| format!("Skill set {}", i + 1))).collect();
    let ranges = title_level_ranges(&titles.iter().map(String::as_str).collect::<Vec<_>>(), game);
    let mut out = Vec::new();
    let mut set_list: Vec<SkillSet> = Vec::new();
    for (set_index, (container, set, active)) in containers.into_iter().enumerate() {
        let level_range = ranges.get(set_index).copied().flatten();
        if !sets.is_empty() {
            set_list.push(SkillSet { id: attr_u32(container, "id"), title: titles[set_index].clone(), active, level_range, groups: Vec::new() });
        }
        for (index, skill) in children(container, "Skill").enumerate() {
            let gems: Vec<Gem> = children(skill, "Gem").map(pob_gem).collect();
            // Path of Building 2 keeps item-granted skills the author deleted, marked as removed.
            if gems.is_empty() || attr_bool(skill, "removed", false) {
                continue;
            }
            let label = opt_text(skill.attribute("label"))
                .or_else(|| gems.iter().find(|g| !g.support && g.enabled).map(|g| g.name.clone()))
                .or_else(|| gems.iter().find(|g| !g.support).map(|g| g.name.clone()))
                .unwrap_or_else(|| gems[0].name.clone());
            out.push(SkillGroup {
                label,
                set: set.clone(),
                active,
                slot: opt_text(skill.attribute("slot")),
                enabled: attr_bool(skill, "enabled", true),
                // mainSocketGroup counts every <Skill>, including empty ones.
                main: active && index + 1 == main_group,
                gems,
                level_range,
                main_active_skill: attr_u32(skill, "mainActiveSkill"),
                include_in_full_dps: attr_bool(skill, "includeInFullDPS", false),
                other: other_attributes(skill, &["label", "slot", "enabled", "source", "set1", "set2", "groupCount", "mainActiveSkill", "includeInFullDPS", "removed"]),
                source: opt_text(skill.attribute("source")).map(|t| skill_source(&t)),
                weapon_sets: (skill.attribute("set1").is_some() || skill.attribute("set2").is_some()).then(|| (attr_bool(skill, "set1", true), attr_bool(skill, "set2", true))),
                count: attr_u32(skill, "groupCount").filter(|c| *c > 1),
            });
            if let Some(set) = set_list.last_mut() {
                set.groups.push(out.len() - 1);
            }
        }
    }
    (out, set_list)
}

fn title_case_rarity(r: &str) -> String {
    let lower = r.trim().to_ascii_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// Lines Path of Building keeps for its own bookkeeping; never shown as modifiers.
const POB_ITEM_KEYS: &[&str] = &[
    "Variant",
    "Selected Variant",
    "Unique ID",
    "Item Level",
    "LevelReq",
    "Implicits",
    "Sockets",
    "Base ID",
    "League",
    "Source",
    "Upgrade",
    "Requires",
    "Crafted",
    "Prefix",
    "Suffix",
    "Catalyst",
    "CatalystQuality",
    "Talisman Tier",
    "Cluster Jewel Skill",
    "Cluster Jewel Node Count",
    "Radius",
    "Limited to",
    "Armour",
    "ArmourBasePercentile",
    "Evasion",
    "EvasionBasePercentile",
    "Energy Shield",
    "EnergyShieldBasePercentile",
    "Ward",
    "WardBasePercentile",
    "Spirit",
    "SpiritBasePercentile",
    "Rune",
    "Charm Slots",
    "Foil Type",
    "Has Alt Variant",
    "Has Alt Variant Two",
    "Has Alt Variant Three",
    "Has Alt Variant Four",
    "Has Alt Variant Five",
    "Selected Alt Variant",
    "Selected Alt Variant Two",
    "Selected Alt Variant Three",
    "Selected Alt Variant Four",
    "Selected Alt Variant Five",
];

/// Influence and state markers Path of Building writes as bare lines.
const POB_ITEM_FLAGS: &[&str] = &[
    "Shaper Item",
    "Elder Item",
    "Crusader Item",
    "Redeemer Item",
    "Hunter Item",
    "Warlord Item",
    "Searing Exarch Item",
    "Eater of Worlds Item",
    "Synthesised Item",
    "Fractured Item",
    "Veiled Prefix",
    "Veiled Suffix",
];

/// `Some((key, value))` when the line is a bookkeeping `Key: value` line.
fn pob_item_key(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    POB_ITEM_KEYS.contains(&key.trim_end()).then_some((key.trim_end(), value.trim()))
}

struct TaggedLine<'a> {
    text: &'a str,
    variants: Option<Vec<u32>>,
    range: Option<f64>,
    flag: Option<&'static str>,
}

/// Splits the leading `{tag}` blocks off an item line.
fn split_item_tags(line: &str) -> TaggedLine<'_> {
    let mut rest = line;
    let mut out = TaggedLine {
        text: line,
        variants: None,
        range: None,
        flag: None,
    };
    while let Some(inner) = rest.strip_prefix('{') {
        let Some(end) = inner.find('}') else { break };
        let tag = &inner[..end];
        let (key, value) = tag.split_once(':').unwrap_or((tag, ""));
        match key.trim() {
            "variant" => out.variants = Some(value.split(',').filter_map(|v| v.trim().parse().ok()).collect()),
            "range" => out.range = value.trim().parse::<f64>().ok().filter(|r| r.is_finite()),
            "crafted" => out.flag = Some("crafted"),
            "fractured" => out.flag = Some("fractured"),
            "enchant" => out.flag = Some("enchant"),
            _ => {}
        }
        rest = &inner[end + 1..];
    }
    out.text = rest.trim();
    out
}

fn range_regex() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\((-?\d+(?:\.\d+)?)-(-?\d+(?:\.\d+)?)\)").ok()).as_ref()
}

/// Replaces every `(a-b)` in a modifier line with the value at position `range` (0 = a, 1 = b),
/// rounded to the precision the range is written in.
fn resolve_ranges(line: &str, range: f64) -> String {
    let Some(re) = range_regex() else {
        return line.to_string();
    };
    re.replace_all(line, |caps: &regex::Captures<'_>| {
        let decimals = |s: &str| s.split_once('.').map(|(_, d)| d.len()).unwrap_or(0);
        let (a, b) = (&caps[1], &caps[2]);
        let (Ok(min), Ok(max)) = (a.parse::<f64>(), b.parse::<f64>()) else {
            return caps[0].to_string();
        };
        let places = decimals(a).max(decimals(b)).min(6);
        let scale = 10f64.powi(places as i32);
        let value = ((min + (max - min) * range.clamp(0.0, 1.0)) * scale + 0.5).floor() / scale;
        let text = format!("{value:.places$}");
        if places > 0 {
            text.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            text
        }
    })
    .into_owned()
}

/// Parses the text block of a Path of Building `<Item>`.
fn parse_pob_item(text: &str, ranges: &[(usize, f64)]) -> Option<BuildItem> {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut pos = 0;
    let mut item = BuildItem::default();
    if let Some(rarity) = lines.first().and_then(|l| l.strip_prefix("Rarity:")) {
        item.rarity = title_case_rarity(rarity);
        pos = 1;
    }
    item.unique = matches!(item.rarity.as_str(), "Unique" | "Relic");
    item.name = (*lines.get(pos)?).to_string();
    pos += 1;

    let variant_count = lines.iter().filter(|l| pob_item_key(l).is_some_and(|(k, _)| k == "Variant")).count() as u32;
    let selected = lines
        .iter()
        .find_map(|l| {
            pob_item_key(l)
                .filter(|(k, _)| *k == "Selected Variant")
                .and_then(|(_, v)| v.parse::<u32>().ok())
        })
        // Path of Building falls back to the newest (last) variant.
        .unwrap_or(variant_count);
    let key_value = |key: &str| lines.iter().find_map(|l| pob_item_key(l).filter(|(k, _)| *k == key).map(|(_, v)| v));
    // Items that combine several variants (Forbidden Shako, Precursor's Emblem) also keep the
    // lines of each "alt variant" they have, as Path of Building does.
    let alts: Vec<u32> = ["", " Two", " Three", " Four", " Five"]
        .iter()
        .filter(|n| key_value(&format!("Has Alt Variant{n}")).is_some_and(|v| v.eq_ignore_ascii_case("true")))
        .filter_map(|n| key_value(&format!("Selected Alt Variant{n}"))?.parse::<u32>().ok())
        .collect();
    let wanted = |tagged: &TaggedLine<'_>| tagged.variants.as_ref().is_none_or(|v| variant_count == 0 || v.contains(&selected));
    let wanted_mod = |tagged: &TaggedLine<'_>| wanted(tagged) || tagged.variants.as_ref().is_some_and(|v| alts.iter().any(|a| v.contains(a)));

    // Rare and unique items have a separate base line; a unique with several bases tags each with a variant.
    if matches!(item.rarity.as_str(), "Rare" | "Unique" | "Relic" | "") {
        let mut found = false;
        while let Some(line) = lines.get(pos) {
            if pob_item_key(line).is_some() || POB_ITEM_FLAGS.contains(line) {
                break;
            }
            let tagged = split_item_tags(line);
            if tagged.variants.is_none() {
                if !found && !line.starts_with('{') {
                    item.base = tagged.text.to_string();
                    pos += 1;
                }
                break;
            }
            if wanted(&tagged) && !found {
                item.base = tagged.text.to_string();
                found = true;
            }
            pos += 1;
        }
    } else {
        item.base = item.name.clone();
    }

    let mut implicits_left = 0usize;
    // `<ModRange>` numbers the modifier lines from 1, counting every variant's lines.
    let mut mod_index = 0usize;
    for line in &lines[pos..] {
        if let Some((key, value)) = pob_item_key(line) {
            match key {
                "Implicits" => implicits_left = value.parse().unwrap_or(0),
                "Item Level" => item.item_level = value.parse().ok().filter(|l| *l > 0),
                "LevelReq" => item.level_req = value.parse().ok().filter(|l| *l > 0),
                "Sockets" if !value.is_empty() => item.sockets = Some(value.to_string()),
                "Rune" if !value.is_empty() && value != "None" => item.runes.push(value.to_string()),
                "Radius" | "Limited to" | "Catalyst" | "Talisman Tier" | "Cluster Jewel Skill" | "Cluster Jewel Node Count" | "Charm Slots" | "League" | "Source" | "Upgrade" | "Foil Type"
                    if !value.is_empty() =>
                {
                    let label = match key {
                        "Cluster Jewel Skill" => "Cluster skill",
                        "Cluster Jewel Node Count" => "Cluster passives",
                        "Source" => "Drops from",
                        "Upgrade" => "Upgrades with",
                        other => other,
                    };
                    let value = if key == "Cluster Jewel Skill" { split_camel_case(value.trim_start_matches("affliction_")).replace('_', " ") } else { value.to_string() };
                    item.facts.push((label.to_string(), value));
                }
                "CatalystQuality" if !value.is_empty() => {
                    if let Some(c) = item.facts.iter_mut().find(|(l, _)| l == "Catalyst") {
                        c.1.push_str(&format!(" {value}%"));
                    }
                }
                _ => {}
            }
            continue;
        }
        // Path of Building writes a class restriction without a colon; it is not a modifier.
        if let Some(class) = line.strip_prefix("Requires Class ").map(str::trim).filter(|c| !c.is_empty()) {
            item.facts.push(("Class".to_string(), class.to_string()));
            continue;
        }
        if matches!(*line, "Corrupted" | "Mirrored" | "Split" | "Unidentified" | "Sanctified" | "Desecrated") {
            if *line == "Corrupted" {
                item.corrupted = true;
            } else {
                item.influences.push((*line).to_string());
            }
            continue;
        }
        if let Some(q) = line.strip_prefix("Quality:") {
            item.quality = q.trim().trim_start_matches('+').trim_end_matches('%').parse().ok();
            continue;
        }
        if POB_ITEM_FLAGS.contains(line) {
            let name = line.trim_end_matches(" Item");
            if !name.starts_with("Veiled") && !item.influences.iter().any(|i| i == name) {
                item.influences.push(name.to_string());
            }
            continue;
        }
        mod_index += 1;
        let implicit = implicits_left > 0;
        implicits_left = implicits_left.saturating_sub(1);
        let tagged = split_item_tags(line);
        if tagged.text.is_empty() || !wanted_mod(&tagged) {
            continue;
        }
        let mut text = match tagged.range.or_else(|| ranges.iter().find(|(i, _)| *i == mod_index).map(|(_, r)| *r)) {
            Some(r) => resolve_ranges(tagged.text, r),
            None => tagged.text.to_string(),
        };
        if let Some(flag) = tagged.flag {
            text.push_str(&format!(" ({flag})"));
        }
        if implicit {
            item.implicit_count += 1;
        }
        item.mods.push(text);
    }
    Some(item)
}

/// Every `<Item>` of the document by id, equipped or not.
fn pob_item_list(items: roxmltree::Node<'_, '_>) -> Vec<(String, BuildItem)> {
    children(items, "Item")
        .filter_map(|node| {
            let id = node.attribute("id")?.trim().to_string();
            let text: String = node
                .children()
                .filter(|c| c.is_text())
                .filter_map(|c| c.text())
                .collect::<Vec<_>>()
                .join("\n");
            let ranges: Vec<(usize, f64)> = children(node, "ModRange")
                .filter_map(|r| Some((r.attribute("id")?.trim().parse().ok()?, r.attribute("range")?.trim().parse::<f64>().ok().filter(|v| v.is_finite())?)))
                .collect();
            let mut item = parse_pob_item(&text, &ranges)?;
            item.raw = Some(text.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"));
            item.pob_id = id.parse().ok();
            item.other = other_attributes(node, &["id"]);
            Some((id, item))
        })
        .collect()
}

/// How much item text the slots and sockets of one document may copy between them. A real
/// build copies well under a megabyte.
const MAX_ITEM_COPY_BYTES: usize = 64 * 1024 * 1024;

/// About how many bytes a copy of `item` holds.
fn item_weight(item: &BuildItem) -> usize {
    let text = |v: &[String]| v.iter().map(|l| l.len() + 24).sum::<usize>();
    256 + item.raw.as_ref().map_or(0, String::len) + text(&item.mods) + item.other.iter().map(|(k, v)| k.len() + v.len() + 48).sum::<usize>()
}

/// The items of a document by id; the first of two with the same id wins.
fn items_by_id(parsed: &[(String, BuildItem)]) -> HashMap<&str, &BuildItem> {
    let mut by_id = HashMap::with_capacity(parsed.len());
    for (id, item) in parsed {
        by_id.entry(id.as_str()).or_insert(item);
    }
    by_id
}

fn pob_items(items: roxmltree::Node<'_, '_>, parsed: &[(String, BuildItem)], game: Game) -> Vec<ItemSet> {
    let by_id = items_by_id(parsed);
    let find = |id: &str| by_id.get(id).map(|item| (*item).clone());
    let slots_of = |container: roxmltree::Node<'_, '_>| -> Vec<(String, BuildItem)> {
        let mut out: Vec<(String, BuildItem)> = children(container, "Slot")
            .filter_map(|slot| {
                let name = opt_text(slot.attribute("name"))?;
                let id = slot.attribute("itemId")?.trim();
                if id == "0" {
                    return None;
                }
                let mut item = find(id)?;
                item.active = attr_bool(slot, "active", false);
                if let Some(note) = opt_text(slot.attribute("note")) {
                    item.note = Some(strip_pob_colors(&note));
                }
                item.other.extend(other_attributes(slot, &["name", "itemId", "active", "note"]));
                Some((name, item))
            })
            .collect();
        // Abyssal sockets of old documents: `<SocketIdURL nodeId name itemPbURL>` carry no item, only a link.
        for socket in children(container, "SocketIdURL") {
            if let (Some(name), Some(url)) = (opt_text(socket.attribute("name")), opt_text(socket.attribute("itemPbURL")))
                && let Some((_, item)) = out.iter_mut().find(|(s, _)| *s == name)
            {
                item.other.push(("itemPbURL".into(), url));
            }
        }
        // Path of Exile 2 writes the runes of each slot beside the slots.
        for rune in children(container, "RuneSlot") {
            let (Some(slot), Some(name)) = (opt_text(rune.attribute("slotName")), opt_text(rune.attribute("runeName"))) else { continue };
            // `Body Armour Rune 1` belongs to `Body Armour`.
            let owner = slot.split(" Rune").next().unwrap_or(&slot).trim();
            if let Some((_, item)) = out.iter_mut().find(|(s, _)| s == owner)
                && !item.runes.contains(&name)
            {
                item.runes.push(name);
            }
        }
        out.sort_by_key(|(name, _)| slot_order(name));
        out
    };
    let sets: Vec<roxmltree::Node<'_, '_>> = children(items, "ItemSet").collect();
    if sets.is_empty() {
        // Old documents list <Slot> directly under <Items>.
        let slots = slots_of(items);
        return if slots.is_empty() {
            Vec::new()
        } else {
            vec![ItemSet { title: "Default".into(), active: true, slots, use_second_weapon_set: attr_bool(items, "useSecondWeaponSet", false), ..Default::default() }]
        };
    }
    let titles: Vec<String> = sets.iter().map(|s| opt_text(s.attribute("title")).unwrap_or_else(|| "Default".to_string())).collect();
    let ranges = title_level_ranges(&titles.iter().map(String::as_str).collect::<Vec<_>>(), game);
    let active_id = items.attribute("activeItemSet").unwrap_or("1").trim();
    let any_active = sets.iter().any(|s| s.attribute("id").map(str::trim) == Some(active_id));
    sets.iter()
        .enumerate()
        .map(|(i, set)| ItemSet {
            title: opt_text(set.attribute("title")).unwrap_or_else(|| "Default".to_string()),
            active: if any_active {
                set.attribute("id").map(str::trim) == Some(active_id)
            } else {
                i == 0
            },
            slots: slots_of(*set),
            id: attr_u32(*set, "id"),
            level_range: ranges.get(i).copied().flatten(),
            use_second_weapon_set: attr_bool(*set, "useSecondWeaponSet", false),
            other: other_attributes(*set, &["id", "title", "useSecondWeaponSet"]),
        })
        .collect()
}

/// Gear in the order a player reads it; Path of Building writes slots in no order at all.
fn slot_order(name: &str) -> (usize, String) {
    const ORDER: &[&str] = &["Weapon 1", "Weapon 2", "Helmet", "Body Armour", "Gloves", "Boots", "Amulet", "Ring 1", "Ring 2", "Ring 3", "Belt", "Flask", "Charm", "Weapon 1 Swap", "Weapon 2 Swap"];
    let base = name.split(" Abyssal").next().unwrap_or(name);
    let rank = ORDER.iter().position(|o| base == *o).or_else(|| ORDER.iter().position(|o| base.starts_with(o) && !base.contains("Swap"))).unwrap_or(ORDER.len());
    (rank, name.to_string())
}

fn pob_trees(tree: roxmltree::Node<'_, '_>, items: &[(String, BuildItem)], game: Game) -> Vec<TreeSpec> {
    let by_id = items_by_id(items);
    let titles: Vec<String> = children(tree, "Spec").map(|s| opt_text(s.attribute("title")).unwrap_or_else(|| "Default".to_string())).collect();
    let ranges = title_level_ranges(&titles.iter().map(String::as_str).collect::<Vec<_>>(), game);
    let active = tree.attribute("activeSpec").and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1);
    let count = children(tree, "Spec").count();
    let active = if (1..=count).contains(&active) { active } else { 1 };
    children(tree, "Spec")
        .enumerate()
        .map(|(i, spec)| {
            let nodes: Vec<String> = spec
                .attribute("nodes")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_string)
                .collect();
            TreeSpec {
                title: opt_text(spec.attribute("title")).unwrap_or_else(|| "Default".to_string()),
                version: spec.attribute("treeVersion").unwrap_or_default().trim().to_string(),
                active: i + 1 == active,
                node_count: nodes.len(),
                nodes,
                notes: String::new(),
                level_range: ranges.get(i).copied().flatten(),
                weapon_set: None,
                class_id: attr_u32(spec, "classId"),
                ascend_class_id: attr_u32(spec, "ascendClassId"),
                class_internal_id: opt_text(spec.attribute("classInternalId")),
                ascendancy_internal_id: opt_text(spec.attribute("ascendancyInternalId")),
                url: child(spec, "URL").and_then(|u| opt_text(u.text())),
                cluster_hash_format: attr_u32(spec, "clusterHashFormatVersion"),
                timeless_edits: spec
                    .descendants()
                    .filter(|n| n.has_tag_name("EditedNode"))
                    .filter_map(|e| {
                        Some(TimelessEdit {
                            seed: attr_u32(e, "editorSeed")?,
                            node: attr_u32(e, "nodeId")?,
                            name: opt_text(e.attribute("nodeName")),
                            icon: opt_text(e.attribute("icon")),
                            stats: e.text().unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(),
                            other: other_attributes(e, &["editorSeed", "nodeId", "nodeName", "icon"]),
                        })
                    })
                    .collect(),
                positions: Vec::new(),
                other: other_attributes(spec, &["title", "treeVersion", "nodes", "masteryEffects", "secondaryAscendClassId", "classId", "ascendClassId", "classInternalId", "ascendancyInternalId", "clusterHashFormatVersion"]),
                mastery_effects: crate::tree::parse_mastery_effects(spec.attribute("masteryEffects").unwrap_or_default()),
                attributes: spec_attributes(spec),
                weapon_sets: spec_weapon_sets(spec),
                jewels: child(spec, "Sockets")
                    .map(|sockets| {
                        children(sockets, "Socket")
                            .filter_map(|socket| {
                                let node = attr_u32(socket, "nodeId")?;
                                let id = socket.attribute("itemId")?.trim();
                                let item = (*by_id.get(id).filter(|_| id != "0")?).clone();
                                Some((node, item))
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                overrides: spec
                    .descendants()
                    .filter(|n| n.has_tag_name("Override"))
                    .filter_map(|o| {
                        let node = attr_u32(o, "nodeId")?;
                        let name = opt_text(o.attribute("dn"))?;
                        let stats = o.text().unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
                        Some((node, name, stats))
                    })
                    .collect(),
                node_notes: child(spec, "Notes")
                    .map(|notes| {
                        children(notes, "Note")
                            .filter_map(|n| Some((attr_u32(n, "nodeId")?, strip_pob_colors(n.text()?.trim()))))
                            .filter(|(_, text)| !text.is_empty())
                            .collect()
                    })
                    .unwrap_or_default(),
                secondary_ascendancy: attr_u32(spec, "secondaryAscendClassId").filter(|id| *id > 0),
            }
        })
        .collect()
}

fn id_list(text: &str) -> impl Iterator<Item = u32> + '_ {
    text.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok())
}

/// The attribute chosen for each Path of Exile 2 attribute passive. Path of Building 2 writes
/// `<Overrides><AttributeOverride strNodes="1,2" dexNodes="" intNodes="3"/></Overrides>`.
fn spec_attributes(spec: roxmltree::Node<'_, '_>) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for el in spec.descendants().filter(|n| n.has_tag_name("AttributeOverride")) {
        for (attr, name) in [("strNodes", "Strength"), ("dexNodes", "Dexterity"), ("intNodes", "Intelligence")] {
            out.extend(id_list(el.attribute(attr).unwrap_or_default()).map(|id| (id, name.to_string())));
        }
    }
    out
}

/// Passives bound to a weapon set: `<WeaponSet1 nodes="1,2"/>`.
fn spec_weapon_sets(spec: roxmltree::Node<'_, '_>) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for el in spec.children().filter(|n| n.is_element()) {
        let Some(set) = el.tag_name().name().strip_prefix("WeaponSet").and_then(|n| n.parse::<u32>().ok()) else { continue };
        out.extend(id_list(el.attribute("nodes").unwrap_or_default()).map(|id| (id, set)));
    }
    out
}

/// Removes Path of Building colour codes (`^7`, `^xRRGGBB`) from notes.
pub fn strip_pob_colors(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '^' {
            if matches!(chars.get(i + 1), Some('x' | 'X')) && chars.len() >= i + 8 && chars[i + 2..i + 8].iter().all(char::is_ascii_hexdigit) {
                i += 8;
                continue;
            }
            if chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out.replace("\r\n", "\n").trim().to_string()
}

// ---------------------------------------------------------------------------------------------
// Build Planner (.build)
// ---------------------------------------------------------------------------------------------

/// Removes Build Planner markup from an `additional_text`: `<b>{ text }`, `<red>{ text }`,
/// `<rgb(1, 2, 3)>{ text }`, nested or not, become `text`. Braces without a tag are kept.
pub fn strip_markup(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    // One entry per open brace: `true` when it belongs to a tag and is dropped.
    let mut braces: Vec<bool> = Vec::new();
    let mut skip_space = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '<'
            && let Some(len) = chars[i + 1..].iter().take(40).position(|c| *c == '>')
            && chars.get(i + len + 2) == Some(&'{')
            && is_markup_key(&chars[i + 1..i + 1 + len])
        {
            braces.push(true);
            skip_space = true;
            i += len + 3;
            continue;
        }
        match c {
            '{' => {
                braces.push(false);
                out.push(c);
            }
            '}' => match braces.pop() {
                Some(true) => {
                    if out.ends_with(' ') {
                        out.pop();
                    }
                }
                _ => out.push(c),
            },
            ' ' if skip_space => {}
            _ => out.push(c),
        }
        skip_space = false;
        i += 1;
    }
    out.trim().to_string()
}

fn is_markup_key(key: &[char]) -> bool {
    let key: String = key.iter().collect::<String>().trim().to_ascii_lowercase();
    if let Some(args) = key.strip_prefix("rgb(").and_then(|k| k.strip_suffix(')')) {
        return args.chars().all(|c| c.is_ascii_digit() || c == ',' || c == ' ');
    }
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic())
}

/// Splits `LightningArrow` into `Lightning Arrow`.
fn split_camel_case(s: &str) -> String {
    let chars: Vec<char> = s.chars().filter(|c| *c != '_').collect();
    let mut out = String::with_capacity(s.len() + 4);
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && c.is_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push(' ');
            }
        }
        out.push(*c);
    }
    out
}

/// A readable gem name from a game id, for sources that carry ids only:
/// `Metadata/Items/Gems/SkillGemIceShot` becomes `Ice Shot`, `SupportGemFastForward` becomes
/// `Fast Forward`, and a trailing tier word becomes a numeral (`SupportGemBrutalityTwo` is `Brutality II`).
///
/// This is a guess from the id: the game's real name can differ (`Boneshatter`, `Magnified Area I`).
pub fn gem_name_from_id(id: &str) -> String {
    let last = id.trim().rsplit('/').next().unwrap_or_default();
    let stem = ["SkillGem", "SupportGem"]
        .iter()
        .find_map(|p| last.strip_prefix(p))
        .filter(|r| !r.is_empty())
        .unwrap_or(last);
    let name = split_camel_case(stem);
    for (word, numeral) in [(" Two", " II"), (" Three", " III"), (" Four", " IV"), (" Five", " V")] {
        if let Some(head) = name.strip_suffix(word) {
            return format!("{head}{numeral}");
        }
    }
    if name.is_empty() { "Unknown gem".to_string() } else { name }
}

fn is_support_id(id: &str) -> bool {
    id.rsplit('/').next().is_some_and(|last| last.starts_with("SupportGem"))
}

/// `level_interval`: a single level, or an array of levels of which the lowest and highest are kept.
/// The documentation does not say what a single number means; it is kept as `(n, n)` and written back as `n`.
fn level_interval(value: Option<&Value>) -> Option<(u32, u32)> {
    let to_u32 = |v: &Value| v.as_u64().map(|n| n.min(u32::MAX as u64) as u32);
    match value? {
        Value::Array(items) => {
            let levels: Vec<u32> = items.iter().filter_map(to_u32).collect();
            Some((*levels.iter().min()?, *levels.iter().max()?))
        }
        other => to_u32(other).map(|n| (n, n)),
    }
}

fn json_text(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn json_note(obj: &Map<String, Value>) -> Option<String> {
    json_text(obj, "additional_text").map(|t| strip_markup(&t)).filter(|t| !t.is_empty())
}

/// A `string or object` entry of the format: the id, plus the object when there is one.
fn id_entry(value: &Value) -> Option<(String, Option<&Map<String, Value>>)> {
    match value {
        Value::String(id) if !id.trim().is_empty() => Some((id.trim().to_string(), None)),
        Value::Object(obj) => Some((json_text(obj, "id")?, Some(obj))),
        _ => None,
    }
}

fn build_file_gem(value: &Value, support: bool) -> Option<Gem> {
    let (id, obj) = id_entry(value)?;
    Some(Gem {
        name: gem_name_from_id(&id),
        support: support || is_support_id(&id),
        id: Some(id),
        level: None,
        quality: 0,
        enabled: true,
        note: obj.and_then(json_note),
        level_range: obj.and_then(|o| level_interval(o.get("level_interval"))),
        ..Default::default()
    })
}

/// Parses a PoE2 Build Planner `.build` document (a JSON `Build` object, version 1).
///
/// * each skill becomes a [`SkillGroup`] holding the skill and its supports; gem names are derived
///   from the ids with [`gem_name_from_id`];
/// * passives are grouped into one [`TreeSpec`] per distinct `level_interval` / `weapon_set`;
/// * inventory slots become one [`ItemSet`] whose slot names are the `inventory_id`s. `slot_x` and
///   `slot_y` are kept on the item;
/// * `ascendancy` stays the game's id (`Warrior1`); `class` is that id without its number.
///
/// Keys the format does not document are kept in [`BuildExtras::other`]; entries without an id are skipped.
/// The file's passive order is kept in [`TreeSpec::positions`]; see [`Build::planner_allocation`].
pub fn parse_build_file(json: &str) -> Result<Build, BuildError> {
    let text = json.trim().trim_start_matches('\u{feff}');
    if text.is_empty() {
        return Err(BuildError::Empty);
    }
    let value: Value = serde_json::from_str(text).map_err(|e| BuildError::Json(format!("it is not valid JSON ({e})")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| BuildError::Json("it must contain a single Build object".into()))?;
    let name = json_text(obj, "name").ok_or_else(|| BuildError::Json("the build has no \"name\"".into()))?;
    let ascendancy = json_text(obj, "ascendancy");
    let class = ascendancy
        .as_deref()
        .map(|a| a.trim_end_matches(|c: char| c.is_ascii_digit()).to_string())
        .unwrap_or_default();

    let mut skill_groups = Vec::new();
    for entry in obj.get("skills").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let Some(skill) = build_file_gem(entry, false) else {
            continue;
        };
        let mut gems = vec![skill];
        if let Some(supports) = entry.get("support_skills").and_then(Value::as_array) {
            gems.extend(supports.iter().filter_map(|s| build_file_gem(s, true)));
        }
        skill_groups.push(SkillGroup {
            label: gems[0].name.clone(),
            set: None,
            active: true,
            slot: None,
            enabled: true,
            main: false,
            level_range: gems[0].level_range,
            gems,
            ..Default::default()
        });
    }

    let mut other: Vec<(String, String)> = Vec::new();
    let mut unknown = |entry: &Value, path: String, known: &[&str]| {
        for (key, value) in entry.as_object().into_iter().flatten().filter(|(k, _)| !known.contains(&k.as_str())) {
            other.push((format!("{path}.{key}"), value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string())));
        }
    };
    unknown(&value, "build".to_string(), &["name", "author", "link", "description", "ascendancy", "passives", "skills", "inventory_slots"]);
    for (i, entry) in obj.get("skills").and_then(Value::as_array).into_iter().flatten().enumerate() {
        unknown(entry, format!("skills[{i}]"), &["id", "level_interval", "additional_text", "support_skills"]);
        for (j, support) in entry.get("support_skills").and_then(Value::as_array).into_iter().flatten().enumerate() {
            unknown(support, format!("skills[{i}].support_skills[{j}]"), &["id", "level_interval", "additional_text"]);
        }
    }
    for (i, entry) in obj.get("passives").and_then(Value::as_array).into_iter().flatten().enumerate() {
        unknown(entry, format!("passives[{i}]"), &["id", "level_interval", "weapon_set", "additional_text"]);
    }
    for (i, entry) in obj.get("inventory_slots").and_then(Value::as_array).into_iter().flatten().enumerate() {
        unknown(entry, format!("inventory_slots[{i}]"), &["inventory_id", "slot_x", "slot_y", "level_interval", "unique_name", "additional_text"]);
    }

    let mut trees: Vec<TreeSpec> = Vec::new();
    for (position, entry) in obj.get("passives").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default().iter().enumerate() {
        let Some((id, extra)) = id_entry(entry) else {
            continue;
        };
        let level_range = extra.and_then(|o| level_interval(o.get("level_interval")));
        let weapon_set = extra
            .and_then(|o| o.get("weapon_set"))
            .and_then(Value::as_u64)
            .map(|n| n.min(u32::MAX as u64) as u32);
        let index = match trees.iter().position(|t| t.level_range == level_range && t.weapon_set == weapon_set) {
            Some(i) => i,
            None => {
                let mut title = "Passives".to_string();
                if let Some(set) = weapon_set {
                    title.push_str(&format!(", weapon set {}", set + 1));
                }
                match level_range {
                    Some((a, b)) if a == b => title.push_str(&format!(", level {a}")),
                    Some((a, b)) => title.push_str(&format!(", levels {a} to {b}")),
                    None => {}
                }
                trees.push(TreeSpec {
                    title,
                    version: String::new(),
                    active: true,
                    node_count: 0,
                    nodes: Vec::new(),
                    notes: String::new(),
                    level_range,
                    weapon_set,
                    ..Default::default()
                });
                trees.len() - 1
            }
        };
        let tree = &mut trees[index];
        if let Some(note) = extra.and_then(json_note) {
            if !tree.notes.is_empty() {
                tree.notes.push('\n');
            }
            tree.notes.push_str(&format!("{id}: {}", note.replace('\n', " ")));
        }
        tree.nodes.push(id);
        tree.positions.push(position);
        tree.node_count = tree.nodes.len();
    }

    let mut slots = Vec::new();
    for entry in obj
        .get("inventory_slots")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let Some(slot) = entry.as_object() else {
            continue;
        };
        let Some(inventory_id) = json_text(slot, "inventory_id") else {
            continue;
        };
        let unique_name = json_text(slot, "unique_name");
        slots.push((
            inventory_id,
            BuildItem {
                unique: unique_name.is_some(),
                rarity: if unique_name.is_some() { "Unique".to_string() } else { String::new() },
                name: unique_name.unwrap_or_default(),
                note: json_note(slot),
                level_range: level_interval(slot.get("level_interval")),
                slot_x: slot.get("slot_x").and_then(Value::as_u64).map(|v| v as u32),
                slot_y: slot.get("slot_y").and_then(Value::as_u64).map(|v| v as u32),
                ..BuildItem::default()
            },
        ));
    }
    let item_sets = if slots.is_empty() {
        Vec::new()
    } else {
        vec![ItemSet { title: "Build Planner".into(), active: true, slots, ..ItemSet::default() }]
    };

    Ok(Build {
        game: Game::Poe2,
        name,
        author: json_text(obj, "author"),
        link: json_text(obj, "link"),
        class,
        ascendancy,
        level: None,
        source: BuildSource::BuildFile,
        notes: json_text(obj, "description").map(|d| strip_markup(&d)).unwrap_or_default(),
        skill_groups,
        item_sets,
        trees,
        summary: Vec::new(),
        extras: BuildExtras { raw: Some(text.to_string()), other, ..BuildExtras::default() },
    })
}

/// A `.build` document written by [`to_build_file`], with an account of what was left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildFileExport {
    /// The `.build` JSON document.
    pub json: String,
    /// Number of skills written.
    pub skills: usize,
    /// Active skills left out because their game id is unknown.
    pub skipped_skills: usize,
    /// Supports left out because their game id is unknown.
    pub skipped_supports: usize,
    /// Human-readable list of everything left out (skills, passives, slots, ascendancy).
    pub omitted: Vec<String>,
    /// Number of passives written.
    pub passives: usize,
    /// Passives left out (see `omitted` for why).
    pub skipped_passives: usize,
    /// Things written on an assumption GGG's documentation does not confirm.
    pub assumed: Vec<String>,
}

/// PoE2 ascendancy names and the ids the Build Planner expects.
///
/// They are those of GGG's 1.0.0 passive tree export, for when the tree itself is not loaded.
/// Ascendancies missing here are left out of the export.
const POE2_ASCENDANCY_IDS: &[(&str, &str)] = &[
    ("Titan", "Warrior1"),
    ("Warbringer", "Warrior2"),
    ("Smith of Kitava", "Warrior3"),
    ("Deadeye", "Ranger1"),
    ("Pathfinder", "Ranger3"),
    ("Master at Arms", "Duelist1"),
    ("Knight", "Duelist2"),
    ("Assassin", "Shadow1"),
    ("Infiltrator", "Shadow2"),
    ("Stormweaver", "Sorceress1"),
    ("Chronomancer", "Sorceress2"),
    ("Disciple of Varashta", "Sorceress3"),
    ("Infernalist", "Witch1"),
    ("Blood Mage", "Witch2"),
    ("Lich", "Witch3"),
    ("Abyssal Lich", "Witch3b"),
    ("Tactician", "Mercenary1"),
    ("Witchhunter", "Mercenary2"),
    ("Gemling Legionnaire", "Mercenary3"),
    ("Martial Artist", "Monk1"),
    ("Invoker", "Monk2"),
    ("Acolyte of Chayula", "Monk3"),
    ("Amazon", "Huntress1"),
    ("Spirit Walker", "Huntress2"),
    ("Ritualist", "Huntress3"),
    ("Oracle", "Druid1"),
    ("Shaman", "Druid2"),
];

fn ascendancy_id(name: &str) -> Option<String> {
    let name = name.trim();
    let is_id = name.len() >= 2
        && name.ends_with(|c: char| c.is_ascii_digit())
        && name
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .chars()
            .all(|c| c.is_ascii_alphabetic());
    if is_id {
        return Some(name.to_string());
    }
    POE2_ASCENDANCY_IDS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, id)| (*id).to_string())
}

/// The Build Planner inventory id for a slot name: Path of Building's names are mapped
/// (`Body Armour` to `BodyArmour1`), names that already are ids (`Ring2`) pass through.
///
/// `Weapon1`, `BodyArmour1`, `Helm1`, `Gloves1`, `Boots1`, `Belt1`, `Amulet1`, `Ring1` and `Ring2`
/// appear in GGG's example; `Offhand1`, `Weapon2` and `Offhand2` are assumed from the game's
/// `Inventories` table. Flasks and charms are not mapped because they need a `slot_x`.
pub fn inventory_id_for_slot(slot: &str) -> Option<String> {
    let slot = slot.trim();
    let mapped = match slot {
        "Weapon 1" => "Weapon1",
        "Weapon 2" => "Offhand1",
        "Weapon 1 Swap" => "Weapon2",
        "Weapon 2 Swap" => "Offhand2",
        "Helmet" => "Helm1",
        "Body Armour" => "BodyArmour1",
        "Gloves" => "Gloves1",
        "Boots" => "Boots1",
        "Belt" => "Belt1",
        "Amulet" => "Amulet1",
        "Ring 1" => "Ring1",
        "Ring 2" => "Ring2",
        _ => {
            let stem = slot.trim_end_matches(|c: char| c.is_ascii_digit());
            let is_id = stem.len() < slot.len() && !stem.is_empty() && stem.chars().all(|c| c.is_ascii_alphabetic());
            return is_id.then(|| slot.to_string());
        }
    };
    Some(mapped.to_string())
}

fn interval_json(range: Option<(u32, u32)>) -> Option<Value> {
    range.map(|(a, b)| if a == b { json!(a) } else { json!([a, b]) })
}

/// Text that is safe inside `additional_text`: the markup characters are replaced.
fn plain_markup_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '{' | '<' => '(',
            '}' | '>' => ')',
            c => c,
        })
        .collect()
}

fn gem_entry(gem: &Gem, id: &str, supports: Option<Vec<Value>>) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(id));
    if let Some(interval) = interval_json(gem.level_range) {
        obj.insert("level_interval".into(), interval);
    }
    if let Some(note) = gem.note.as_deref().filter(|n| !n.trim().is_empty()) {
        obj.insert("additional_text".into(), json!(plain_markup_text(note)));
    }
    if let Some(supports) = supports.filter(|s| !s.is_empty()) {
        obj.insert("support_skills".into(), Value::Array(supports));
    }
    // The format allows a bare id string when there is nothing else to say.
    if obj.len() == 1 { json!(id) } else { Value::Object(obj) }
}

fn planner_gem_id(gem: &Gem) -> Option<&str> {
    gem.id.as_deref().map(str::trim).filter(|id| id.starts_with("Metadata/Items/Gem"))
}

/// The Build Planner inventory and column for a Path of Building slot. Flasks and charms share
/// the game's flask inventory: flasks in columns 0 and 1, charms after them. That is how the
/// game's character API numbers them (Path of Building 2 `ImportTab.lua`); GGG's Build Planner
/// documentation shows no flask example, so `Flask1` is an inference from its other ids.
fn planner_slot(slot: &str) -> Option<(String, Option<u32>)> {
    let numbered = |prefix: &str| slot.trim().strip_prefix(prefix).and_then(|n| n.trim().parse::<u32>().ok()).filter(|n| *n >= 1);
    if let Some(n) = numbered("Flask ") {
        return Some(("Flask1".to_string(), Some(n - 1)));
    }
    if let Some(n) = numbered("Charm ") {
        return Some(("Flask1".to_string(), Some(n + 1)));
    }
    inventory_id_for_slot(slot).map(|id| (id, None))
}

/// Which sets of a list to write, and with which level range: every set whose title names
/// levels, plus the active set. An active set without levels of its own takes the levels after
/// the last titled set (a build with a "Leveling" set and an untitled final set), or no range
/// when the titled sets already reach level 100.
fn export_stages(ranges: &[Option<(u32, u32)>], active: Option<usize>) -> Vec<(usize, Option<(u32, u32)>)> {
    let mut out: Vec<(usize, Option<(u32, u32)>)> = ranges.iter().enumerate().filter(|(_, r)| r.is_some()).map(|(i, r)| (i, *r)).collect();
    let active = active.filter(|a| *a < ranges.len()).or((!ranges.is_empty()).then_some(0));
    if let Some(a) = active
        && ranges[a].is_none()
    {
        let last = out.iter().filter_map(|(_, r)| r.map(|r| r.1)).max();
        out.push((a, last.filter(|l| *l < 100).map(|l| (l + 1, 100))));
    }
    out.sort_by_key(|(i, r)| (r.map_or(u32::MAX, |r| r.0), *i));
    out
}

/// [`to_build_file_with`] without tree data: the passive tree of a Path of Building build is
/// then left out (and says so), and the ascendancy id comes from a built-in list.
pub fn to_build_file(build: &Build) -> Result<BuildFileExport, BuildError> {
    to_build_file_with(build, None)
}

/// Writes a PoE2 Build Planner `.build` document (version 1) from any PoE2 build.
///
/// * `name`, `author`, `link`, `description` (the notes).
/// * `ascendancy`: the game's id, taken from the tree data (`internalId`) when `tree` is given.
/// * `passives`: for a build read from a `.build` file, its own entries in their order. For any
///   other build, with `tree` given, the numeric node ids are translated through the tree's
///   `stringId`s. The passives are written in an order that can be followed while levelling
///   ([`PassiveTree::levelling_order`]; Path of Building stores no order, so it is derived).
///   Every tree whose title names levels (`Level 1-30`, `Act 2`, `Maps`; see
///   [`title_level_range`]) becomes a stage: its new passives get a `level_interval` from the
///   stage's first level to the last level of the last stage that still has them. Without such
///   titles the active tree is written without intervals. Weapon-set bindings are written as
///   `weapon_set`. The format has no field for the attribute chosen on an attribute passive, so
///   the choice is written as the passive's `additional_text` (as GGG's own example does);
///   [`Build::allocation_in`] reads it back.
/// * `skills`: every skill set whose title names levels, each skill with that `level_interval`;
///   without such titles the active set. Each enabled active gem with a game id carries the
///   group's enabled supports.
/// * `inventory_slots`: every item set whose title names levels, else the active one. Uniques by
///   `unique_name`, other items as a text hint with base and modifiers. Flasks and charms are
///   written with `slot_x`; `slot_x` / `slot_y` read from a `.build` file are written back.
///
/// [`BuildFileExport::omitted`] lists what could not be written and why.
///
/// Fails with [`BuildError::WrongGame`] for a PoE1 build: the planner exists in PoE2 only.
pub fn to_build_file_with(build: &Build, tree: Option<&PassiveTree>) -> Result<BuildFileExport, BuildError> {
    if build.game != Game::Poe2 {
        return Err(BuildError::WrongGame(
            "the in-game Build Planner exists only in Path of Exile 2; this is a Path of Exile 1 build".into(),
        ));
    }
    let tree = tree.filter(|t| t.game() == Game::Poe2);
    let mut omitted = Vec::new();
    let mut assumed = Vec::new();
    let mut root = Map::new();
    let name = build.name.trim();
    root.insert("name".into(), json!(if name.is_empty() { "Imported build" } else { name }));
    if let Some(author) = build.author.as_deref().filter(|a| !a.trim().is_empty()) {
        root.insert("author".into(), json!(author.trim()));
    }
    if let Some(link) = build.link.as_deref().filter(|l| !l.trim().is_empty()) {
        root.insert("link".into(), json!(link.trim()));
    }
    if !build.notes.trim().is_empty() {
        root.insert("description".into(), json!(plain_markup_text(build.notes.trim())));
    }
    if let Some(asc) = build.ascendancy.as_deref().filter(|a| !a.trim().is_empty()) {
        let class = Some(build.class.as_str()).filter(|c| !c.is_empty());
        let from_tree = tree.and_then(|t| t.ascendancy(class, asc).or_else(|| t.ascendancy(None, asc))).and_then(|a| a.internal_id.clone());
        match (from_tree, ascendancy_id(asc)) {
            (Some(id), _) => {
                root.insert("ascendancy".into(), json!(id));
            }
            (None, Some(id)) => {
                if !id.eq_ignore_ascii_case(asc.trim()) && id != "Warrior1" {
                    assumed.push(format!("ascendancy id {id} for {asc} (from a built-in list, not from the tree data)"));
                }
                root.insert("ascendancy".into(), json!(id));
            }
            (None, None) => omitted.push(format!(
                "ascendancy {asc} ({})",
                if tree.is_some() { "the tree data does not list it" } else { "its Build Planner id is only known with the passive tree data loaded" }
            )),
        }
    }

    let mut passives: Vec<Value> = Vec::new();
    let mut skipped_passives = 0usize;
    if build.source == BuildSource::BuildFile {
        let mut entries: Vec<(usize, Value)> = Vec::new();
        for spec in &build.trees {
            let notes: Vec<(&str, &str)> = spec.notes.lines().filter_map(|l| l.split_once(": ")).collect();
            for (i, node) in spec.nodes.iter().enumerate() {
                let mut obj = Map::new();
                obj.insert("id".into(), json!(node));
                if let Some(interval) = interval_json(spec.level_range) {
                    obj.insert("level_interval".into(), interval);
                }
                if let Some(set) = spec.weapon_set {
                    obj.insert("weapon_set".into(), json!(set));
                }
                if let Some((_, note)) = notes.iter().find(|(id, _)| id == node) {
                    obj.insert("additional_text".into(), json!(plain_markup_text(note)));
                }
                let position = spec.positions.get(i).copied().unwrap_or(usize::MAX);
                entries.push((position, if obj.len() == 1 { json!(node) } else { Value::Object(obj) }));
            }
        }
        entries.sort_by_key(|(position, _)| *position);
        passives = entries.into_iter().map(|(_, v)| v).collect();
    } else if let Some(tree) = tree {
        let ranges: Vec<Option<(u32, u32)>> = build.trees.iter().map(|t| t.level_range).collect();
        let chosen: Vec<(usize, Option<(u32, u32)>)> = export_stages(&ranges, build.trees.iter().position(|t| t.active)).into_iter().filter(|(i, _)| !build.trees[*i].nodes.is_empty()).collect();
        let stages: Vec<usize> = chosen.iter().map(|(i, _)| *i).collect();
        let staged = chosen.iter().any(|(_, r)| r.is_some());
        for spec in build.trees.iter().enumerate().filter(|(i, t)| !stages.contains(i) && !t.nodes.is_empty()).map(|(_, t)| t) {
            omitted.push(format!("tree \"{}\" (its title names no levels, so the planner could not tell when it applies)", spec.title));
        }
        let allocs: Vec<Allocation> = stages.iter().map(|i| build.allocation_in(*i, tree)).collect();
        let sets: Vec<HashSet<u32>> = allocs.iter().map(|a| tree.allocated_ids(a).into_iter().collect()).collect();
        let mut written: HashSet<u32> = HashSet::new();
        let mut unknown: HashSet<&str> = HashSet::new();
        for (k, alloc) in allocs.iter().enumerate() {
            let spec = &build.trees[stages[k]];
            unknown.extend(alloc.nodes.iter().filter(|n| tree.resolve_node(n).and_then(|id| tree.node(id)).is_none()).map(String::as_str));
            for step in tree.levelling_order(k.checked_sub(1).map(|p| &allocs[p]), alloc).iter().filter(|s| !s.refund) {
                if !written.insert(step.id) {
                    continue;
                }
                let Some(string_id) = tree.node(step.id).and_then(|n| n.string_id.clone()) else {
                    skipped_passives += 1;
                    continue;
                };
                let mut obj = Map::new();
                obj.insert("id".into(), json!(string_id));
                if staged && let Some((from, _)) = chosen[k].1 {
                    let last = (k..sets.len()).rev().find(|j| sets[*j].contains(&step.id)).unwrap_or(k);
                    let to = if last + 1 == sets.len() { 100 } else { chosen[last].1.map_or(100, |r| r.1) };
                    obj.insert("level_interval".into(), json!([from, to.max(from)]));
                }
                if let Some((_, set)) = alloc.weapon_sets.iter().find(|(id, _)| *id == step.id) {
                    obj.insert("weapon_set".into(), json!(set));
                }
                let mut text: Vec<String> = Vec::new();
                if let Some((_, attribute)) = alloc.attributes.iter().find(|(id, _)| *id == step.id) {
                    text.push(attribute.clone());
                }
                if let Some((_, note)) = spec.node_notes.iter().find(|(id, _)| *id == step.id) {
                    text.push(note.clone());
                }
                if !text.is_empty() {
                    obj.insert("additional_text".into(), json!(plain_markup_text(&text.join("\n"))));
                }
                passives.push(if obj.len() == 1 { json!(string_id) } else { Value::Object(obj) });
            }
        }
        skipped_passives += unknown.len();
        if skipped_passives > 0 {
            omitted.push(if skipped_passives == 1 {
                "1 passive (this tree data has no Build Planner ID for it; the tree version may differ from the build's)".to_owned()
            } else {
                format!("{skipped_passives} passives (this tree data has no Build Planner ID for them; the tree version may differ from the build's)")
            });
        }
    } else if build.trees.iter().any(|t| !t.nodes.is_empty()) {
        skipped_passives = build.trees.iter().find(|t| t.active).or(build.trees.first()).map_or(0, |t| t.nodes.len());
        omitted.push("passive tree (translating node numbers into Build Planner IDs needs the passive tree data, which was not loaded)".to_string());
    }
    let jewels = build.trees.iter().find(|t| t.active).or(build.trees.first()).map_or(0, |t| t.jewels.len());
    if jewels > 0 {
        omitted.push(format!("{jewels} {} socketed in the passive tree (the format has no place for jewels)", if jewels == 1 { "jewel" } else { "jewels" }));
    }
    let passive_count = passives.len();
    if !passives.is_empty() {
        root.insert("passives".into(), Value::Array(passives));
    }

    let mut skills: Vec<Value> = Vec::new();
    let (mut skipped_skills, mut skipped_supports) = (0usize, 0usize);
    let set_ranges: Vec<Option<(u32, u32)>> = build.extras.skill_sets.iter().map(|s| s.level_range).collect();
    let chosen_sets = export_stages(&set_ranges, build.extras.skill_sets.iter().position(|s| s.active));
    // Sources without skill sets: the groups as they are.
    let groups: Vec<(&SkillGroup, Option<(u32, u32)>)> = if build.extras.skill_sets.is_empty() {
        build.skill_groups.iter().filter(|g| g.active && g.enabled).map(|g| (g, g.level_range)).collect()
    } else {
        chosen_sets.iter().flat_map(|(s, range)| build.extras.skill_sets[*s].groups.iter().filter_map(|i| build.skill_groups.get(*i)).map(|g| (g, *range))).filter(|(g, _)| g.enabled).collect()
    };
    for (i, set) in build.extras.skill_sets.iter().enumerate() {
        if !chosen_sets.iter().any(|(s, _)| *s == i) && !set.groups.is_empty() {
            omitted.push(format!("skill set \"{}\" (its title names no levels, so the planner could not tell when it applies)", set.title));
        }
    }
    for (group, group_range) in groups {
        let actives: Vec<&Gem> = group.gems.iter().filter(|g| !g.support && g.enabled).collect();
        let mut supports = Vec::new();
        let mut missing_supports = 0usize;
        for gem in group.gems.iter().filter(|g| g.support && g.enabled) {
            match planner_gem_id(gem) {
                Some(id) => supports.push(gem_entry(gem, id, None)),
                None => {
                    missing_supports += 1;
                    omitted.push(format!("support {} of {} (no game id)", gem.name, group.label));
                }
            }
        }
        if !actives.is_empty() {
            skipped_supports += missing_supports;
        }
        for gem in actives {
            let Some(id) = planner_gem_id(gem) else {
                skipped_skills += 1;
                omitted.push(format!("skill {} (no game id)", gem.name));
                continue;
            };
            let mut gem = gem.clone();
            gem.level_range = gem.level_range.or(group_range);
            let entry = gem_entry(&gem, id, Some(supports.clone()));
            if !skills.contains(&entry) {
                skills.push(entry);
            }
        }
    }
    let skill_count = skills.len();
    if !skills.is_empty() {
        root.insert("skills".into(), Value::Array(skills));
    }

    let mut slots = Vec::new();
    let item_ranges: Vec<Option<(u32, u32)>> = build.item_sets.iter().map(|s| s.level_range).collect();
    let chosen_items = export_stages(&item_ranges, build.item_sets.iter().position(|s| s.active));
    for (i, set) in build.item_sets.iter().enumerate() {
        if !chosen_items.iter().any(|(s, _)| *s == i) && !set.slots.is_empty() {
            omitted.push(format!("item set \"{}\" (its title names no levels, so the planner could not tell when it applies)", set.title));
        }
    }
    for (set_index, set_range) in chosen_items {
        let set = &build.item_sets[set_index];
        for (slot, item) in &set.slots {
            let (inventory_id, column) = if build.source == BuildSource::BuildFile {
                (slot.clone(), None)
            } else {
                match planner_slot(slot) {
                    Some(found) => found,
                    None => {
                        omitted.push(format!("item in slot {slot} (no Build Planner inventory id)"));
                        continue;
                    }
                }
            };
            if column.is_some() && !assumed.iter().any(|a: &String| a.starts_with("flasks and charms")) {
                assumed.push("flasks and charms as inventory Flask1 with slot_x (flasks 0 and 1, charms from 2), as the game's character data numbers them".to_string());
            }
            let mut obj = Map::new();
            obj.insert("inventory_id".into(), json!(inventory_id));
            if let Some(x) = item.slot_x.or(column.filter(|x| *x > 0)) {
                obj.insert("slot_x".into(), json!(x));
            }
            if let Some(y) = item.slot_y {
                obj.insert("slot_y".into(), json!(y));
            }
            if let Some(interval) = interval_json(item.level_range.or(set_range)) {
                obj.insert("level_interval".into(), interval);
            }
            if item.unique && !item.name.trim().is_empty() {
                obj.insert("unique_name".into(), json!(item.name.trim()));
            }
            let text = match item.note.as_deref().filter(|n| !n.trim().is_empty()) {
                Some(note) => Some(note.trim().to_string()),
                None if !item.unique => {
                    let mut lines = Vec::new();
                    let title = if item.base.is_empty() || item.base == item.name { item.name.clone() } else { format!("{} ({})", item.name, item.base) };
                    if !title.trim().is_empty() {
                        lines.push(title);
                    }
                    lines.extend(item.mods.iter().cloned());
                    lines.extend(item.runes.iter().map(|r| format!("Rune: {r}")));
                    (!lines.is_empty()).then(|| lines.join("\n"))
                }
                None => None,
            };
            if let Some(text) = text {
                obj.insert("additional_text".into(), json!(plain_markup_text(&text)));
            }
            let has_content = obj.keys().any(|k| k != "inventory_id" && k != "slot_x" && k != "slot_y");
            let entry = Value::Object(obj);
            if has_content && !slots.contains(&entry) {
                slots.push(entry);
            }
        }
    }
    if !slots.is_empty() {
        root.insert("inventory_slots".into(), Value::Array(slots));
    }
    if build.source != BuildSource::BuildFile && build.skill_groups.iter().any(|g| g.gems.iter().any(|x| x.level.is_some())) {
        omitted.push("gem levels and quality (the format names gems only)".to_string());
    }

    let json = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| BuildError::Json(e.to_string()))?;
    Ok(BuildFileExport {
        json,
        skills: skill_count,
        skipped_skills,
        skipped_supports,
        omitted,
        passives: passive_count,
        skipped_passives,
        assumed,
    })
}

// ---------------------------------------------------------------------------------------------
// Solved Exile
// ---------------------------------------------------------------------------------------------

const SE_MARKER: &str = "__SE_SHARED_BUILD__";

/// Finds the JSON object assigned to `window.__SE_SHARED_BUILD__` in a share page.
fn solved_exile_json(html: &str) -> Result<Value, BuildError> {
    let mut search = html;
    let mut seen = false;
    while let Some(at) = search.find(SE_MARKER) {
        seen = true;
        let after = &search[at + SE_MARKER.len()..];
        let rest = after.trim_start();
        // Skip mentions that are not the assignment (`if (window.__SE_SHARED_BUILD__) ...`, `==`).
        if let Some(value) = rest.strip_prefix('=').filter(|r| !r.starts_with('='))
            && let Some(Ok(parsed)) = serde_json::Deserializer::from_str(value.trim_start()).into_iter::<Value>().next()
            && parsed.is_object()
        {
            return Ok(parsed);
        }
        search = after;
    }
    Err(BuildError::Page(if seen {
        "the embedded build is not valid JSON".to_string()
    } else {
        "it contains no shared build (is this a Solved Exile build link?)".to_string()
    }))
}

fn value_number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().replace(',', "").parse().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn set_summary(summary: &mut Vec<(String, String)>, label: &str, value: String) {
    match summary.iter_mut().find(|(l, _)| l == label) {
        Some(entry) => entry.1 = value,
        None => summary.push((label.to_string(), value)),
    }
}

/// Parses a Solved Exile share page (`https://app.solvedexile.com/b/<slug>`).
///
/// The page embeds `window.__SE_SHARED_BUILD__ = {...};` with a Path of Building `code`, which
/// supplies skills, items and trees. The page's `name`, `handle` (author) and `summary` (life,
/// energy shield, mana, DPS, effective HP, main skill, patch) are laid over it, and `page_url`
/// becomes the build's link.
pub fn parse_solved_exile_page(html: &str, page_url: Option<&str>) -> Result<Build, BuildError> {
    let shared = solved_exile_json(html)?;
    let obj = shared
        .as_object()
        .ok_or_else(|| BuildError::Page("the embedded build is not an object".into()))?;
    let code = json_text(obj, "code").ok_or_else(|| BuildError::Page("the shared build carries no Path of Building code".into()))?;
    let mut build = parse_pob_code(&code)?;
    build.source = BuildSource::SolvedExile;
    build.link = page_url.map(str::trim).filter(|u| !u.is_empty()).map(str::to_string);
    build.author = json_text(obj, "handle");
    if let Some(name) = json_text(obj, "name") {
        build.name = name;
    }
    let empty = Map::new();
    let summary = obj.get("summary").and_then(Value::as_object).unwrap_or(&empty);
    if build.level.is_none() {
        build.level = value_number(summary.get("level")).filter(|l| *l >= 1.0 && *l <= 1000.0).map(|l| l as u32);
    }
    if let Some(class) = json_text(summary, "className") {
        if build.class.is_empty() && build.ascendancy.is_none() {
            build.class = class;
        } else if build.ascendancy.is_none() && !class.eq_ignore_ascii_case(&build.class) {
            build.ascendancy = Some(class);
        }
    }
    for (label, key, keep_zero) in [
        ("Life", "life", true),
        ("Energy Shield", "es", false),
        ("Mana", "mana", false),
        ("Effective HP", "ehp", false),
        ("DPS", "dps", false),
    ] {
        if let Some(v) = value_number(summary.get(key))
            && (keep_zero || v.round() != 0.0)
        {
            set_summary(&mut build.summary, label, format_stat(v));
        }
    }
    if let Some(skill) = json_text(summary, "mainSkill") {
        set_summary(&mut build.summary, "Main Skill", skill);
    }
    if let Some(patch) = json_text(summary, "patch") {
        set_summary(&mut build.summary, "Patch", patch);
    }
    Ok(build)
}

// ---------------------------------------------------------------------------------------------
// Level ranges from titles
// ---------------------------------------------------------------------------------------------

/// Character level at which each Path of Exile act is usually entered; the last entry is maps.
/// These follow the area levels of the campaign and are approximations of a normal playthrough.
const POE1_ACT_START: [u32; 11] = [1, 13, 23, 33, 41, 46, 51, 56, 61, 65, 68];
/// The same for Path of Exile 2: acts 1 to 4, the interludes, then maps.
const POE2_ACT_START: [u32; 6] = [1, 16, 31, 45, 55, 65];

struct TitlePatterns {
    level_range: Regex,
    bare_range: Regex,
    level_single: Regex,
    plus: Regex,
    act: Regex,
}

fn title_patterns() -> Option<&'static TitlePatterns> {
    static P: OnceLock<Option<TitlePatterns>> = OnceLock::new();
    P.get_or_init(|| {
        Some(TitlePatterns {
            level_range: Regex::new(r"\b(?:levels?|lvls?|lv|l)\.?\s*(\d{1,3})\s*(?:-|–|—|~|to|until)\s*(?:levels?|lvls?|lv|l)?\.?\s*(\d{1,3})\b").ok()?,
            bare_range: Regex::new(r"(?:^|[(\[])\s*(\d{1,3})\s*(?:-|–|—|to)\s*(\d{1,3})\s*(?:$|[)\]])").ok()?,
            level_single: Regex::new(r"\b(?:levels?|lvls?|lv)\.?\s*(\d{1,3})\b|\bl(\d{1,3})\b").ok()?,
            plus: Regex::new(r"\b(\d{2,3})\s*\+").ok()?,
            act: Regex::new(r"\b(?:acts?\s*|a)(\d{1,2})(?:\s*(?:-|–|—|to|&|and|\+)\s*(?:acts?\s*|a)?(\d{1,2}))?\b").ok()?,
        })
    })
    .as_ref()
}

/// The character levels a set or tree title names: `(from, to)`, with `to` unknown for titles
/// that only say where they start (`Level 30`, `70+`).
///
/// Understood, in this order: `Level 1-12` / `Lvl 12 to 28` / `L1-12`, a bare `1-12` (alone or
/// in brackets), `Level 30` / `L30`, `70+`, `Act 4` / `Acts 1-3` / `A2`, and the words
/// `Maps` / `Mapping` / `Endgame` / `Late game` / `Final` and `Campaign` / `Leveling`.
/// Acts are turned into levels with the usual level of a first playthrough (Path of Exile:
/// act 1 from level 1, act 2 from 13, … maps from 68; Path of Exile 2: acts from 1, 16, 31, 45,
/// interludes from 55, maps from 65), so those are approximate.
pub fn title_level_range(title: &str, game: Game) -> Option<(u32, Option<u32>)> {
    let t = strip_pob_colors(title).to_lowercase();
    let p = title_patterns()?;
    let num = |c: &regex::Captures<'_>, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
    let maps = if game == Game::Poe1 { 68 } else { 65 };
    for re in [&p.level_range, &p.bare_range] {
        if let Some(c) = re.captures(&t)
            && let (Some(a), Some(b)) = (num(&c, 1), num(&c, 2))
            && a <= b
            && b <= 100
        {
            return Some((a, Some(b)));
        }
    }
    if let Some(c) = p.level_single.captures(&t)
        && let Some(a) = num(&c, 1).or_else(|| num(&c, 2)).filter(|a| *a <= 100)
    {
        return Some((a, None));
    }
    if let Some(a) = p.plus.captures(&t).and_then(|c| num(&c, 1)).filter(|a| *a <= 100) {
        return Some((a, None));
    }
    if game == Game::Poe2 {
        if t.contains("cruel") {
            return Some((45, Some(maps - 1)));
        }
        if t.contains("interlude") {
            return Some((55, Some(maps - 1)));
        }
    }
    if let Some(c) = p.act.captures(&t)
        && let Some(first) = num(&c, 1)
    {
        let last = num(&c, 2).unwrap_or(first);
        let starts: &[u32] = if game == Game::Poe1 { &POE1_ACT_START } else { &POE2_ACT_START[..5] };
        let acts = starts.len() as u32 - 1;
        if first >= 1 && first <= last && last <= acts {
            return Some((starts[first as usize - 1], Some(starts[last as usize] - 1)));
        }
    }
    if ["map", "endgame", "end game", "end-game", "late game", "lategame", "final"].iter().any(|k| t.contains(k)) {
        return Some((maps, Some(100)));
    }
    if ["campaign", "leveling", "levelling"].iter().any(|k| t.contains(k)) || t.trim() == "acts" {
        return Some((1, Some(maps - 1)));
    }
    None
}

/// [`title_level_range`] for the titles of one list of sets. A title that only says where it
/// starts ends one level before the next set starts, or at level 100.
pub fn title_level_ranges(titles: &[&str], game: Game) -> Vec<Option<(u32, u32)>> {
    let parsed: Vec<Option<(u32, Option<u32>)>> = titles.iter().map(|t| title_level_range(t, game)).collect();
    let mut starts: Vec<u32> = parsed.iter().flatten().map(|(f, _)| *f).collect();
    starts.sort_unstable();
    starts.dedup();
    parsed
        .iter()
        .map(|r| {
            let (from, to) = (*r)?;
            let to = to.unwrap_or_else(|| starts.get(starts.partition_point(|f| *f <= from)).map_or(100, |next| next - 1));
            Some((from, to))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Keeping and handing back the source
// ---------------------------------------------------------------------------------------------

/// Encodes a Path of Building XML document as an export code, the way Path of Building does:
/// zlib, then URL-safe base64.
pub fn encode_pob_code(xml: &str) -> Result<String, BuildError> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(xml.as_bytes()).map_err(|e| BuildError::BadCode(e.to_string()))?;
    let deflated = encoder.finish().map_err(|e| BuildError::BadCode(e.to_string()))?;
    Ok(GeneralPurpose::new(&base64::alphabet::URL_SAFE, GeneralPurposeConfig::new()).encode(deflated))
}

fn timeless_seed(item: &BuildItem) -> Option<u32> {
    if !item.base.contains("Timeless Jewel") {
        return None;
    }
    item.mods.iter().find_map(|l| l.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())?.parse().ok())
}

impl Build {
    /// The build as a Path of Building code, for "copy Path of Building code". `None` for builds
    /// that did not come from Path of Building data (a `.build` file has no item text, numeric
    /// passives or calculation settings to make one from).
    pub fn pob_code(&self) -> Option<&str> {
        match self.source {
            BuildSource::PathOfBuilding | BuildSource::SolvedExile => self.extras.raw.as_deref(),
            BuildSource::BuildFile => None,
        }
    }

    /// The source document as it was read: a Path of Building code or the `.build` JSON.
    pub fn source_text(&self) -> Option<&str> {
        self.extras.raw.as_deref()
    }

    /// A key that is equal for two imports of the same build, whatever they are called and
    /// wherever they came from (a pasted code and its pobb.in link give the same key). It covers
    /// what the author chose: game, class, ascendancy, level, skills (with quality variants),
    /// gear, trees (with jewels, tattoos and their notes), notes and configuration; not the name,
    /// link or calculated numbers. "Check for update" relies on it, so what it leaves out is a
    /// change that check does not see. 16 hex digits (FNV-1a, 64 bit); not a security hash.
    pub fn fingerprint(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut feed = |bytes: &[u8]| {
            for b in bytes {
                hash ^= u64::from(*b);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        let item = |i: &BuildItem| format!("{}|{}|{}|{:?}|{:?}|{:?}|{:?}", i.name, i.base, i.mods.join("\n"), i.note, i.quality, i.sockets, i.influences);
        feed(format!("{:?}|{}|{:?}|{:?}", self.game, self.class, self.ascendancy, self.level).as_bytes());
        for g in &self.skill_groups {
            feed(format!("{}|{:?}|{}|{:?}|{:?}", g.label, g.set, g.enabled, g.slot, g.count).as_bytes());
            for gem in &g.gems {
                feed(format!("{}|{:?}|{}|{}|{:?}", gem.name, gem.level, gem.quality, gem.enabled, gem.level_range).as_bytes());
                feed(format!("{:?}|{:?}|{:?}|{}|{:?}|{:?}", gem.quality_id, gem.variant_id, gem.count, gem.corrupted, gem.minion, gem.note).as_bytes());
            }
        }
        for set in &self.item_sets {
            feed(set.title.as_bytes());
            for (slot, i) in &set.slots {
                feed(format!("{slot}|{}", item(i)).as_bytes());
            }
        }
        for tree in &self.trees {
            feed(format!("{}|{}|{:?}|{:?}", tree.title, tree.nodes.join(","), tree.mastery_effects, tree.level_range).as_bytes());
            feed(format!("{:?}|{:?}|{:?}|{:?}|{}|{:?}", tree.attributes, tree.weapon_sets, tree.overrides, tree.node_notes, tree.notes.trim(), tree.secondary_ascendancy).as_bytes());
            for (socket, jewel) in &tree.jewels {
                feed(format!("{socket}|{}", item(jewel)).as_bytes());
            }
        }
        let x = &self.extras;
        feed(format!("{}|{:?}|{:?}|{:?}|{:?}|{:?}", self.notes.trim(), x.bandit, x.pantheon, x.config, x.custom_mods, x.spectres).as_bytes());
        for c in &x.config_sets {
            feed(format!("{}|{:?}|{:?}", c.title, c.inputs, c.custom_mods).as_bytes());
        }
        for i in &x.spare_items {
            feed(item(i).as_bytes());
        }
        format!("{hash:016x}")
    }

    /// Where to download the build again: its page ([`Build::link`]) when that is a link
    /// [`classify`] accepts, else the link Path of Building imported it from.
    pub fn refresh_source(&self) -> Option<RemoteBuild> {
        let remote = |link: &str| match classify(link) {
            Ok(BuildInput::Remote(r)) => Some(r),
            _ => None,
        };
        self.link.as_deref().and_then(remote).or_else(|| self.extras.origin.as_ref()?.link.as_deref().and_then(remote))
    }

    /// What tree `spec` (an index into [`Build::trees`]) allocates, ready for
    /// [`TreeLayout::new`](crate::tree::TreeLayout::new): nodes, class, mastery, attribute and
    /// weapon-set choices, socketed jewels (cluster jewels get their passives built), tattoos, and
    /// the passives rewritten by a socketed timeless jewel where the document recorded them.
    ///
    /// Uses the build's class and ascendancy; [`Build::allocation_in`] also honours a stage that
    /// uses another class and resolves what needs the tree data.
    pub fn allocation(&self, spec: usize) -> Allocation {
        let Some(t) = self.trees.get(spec) else { return Allocation::default() };
        let planner = self.source == BuildSource::BuildFile;
        let mut overrides: Vec<NodeOverride> = t
            .overrides
            .iter()
            .map(|(node, name, stats)| NodeOverride { node: *node, name: name.clone(), stats: stats.clone(), icon: None, source: "Tattoo".to_string() })
            .collect();
        for (_, jewel) in &t.jewels {
            let Some(seed) = timeless_seed(jewel) else { continue };
            for edit in t.timeless_edits.iter().filter(|e| e.seed == seed) {
                overrides.retain(|o| o.node != edit.node);
                overrides.push(NodeOverride {
                    node: edit.node,
                    name: edit.name.clone().unwrap_or_default(),
                    stats: edit.stats.clone(),
                    icon: edit.icon.clone(),
                    source: jewel.name.clone(),
                });
            }
        }
        Allocation {
            nodes: t.nodes.clone(),
            class: (!self.class.is_empty()).then(|| self.class.clone()),
            ascendancy: t.ascendancy_internal_id.clone().or_else(|| self.ascendancy.clone()),
            mastery_effects: t.mastery_effects.clone(),
            attributes: t.attributes.clone(),
            weapon_sets: t.weapon_sets.clone(),
            ordered: planner,
            overrides,
            jewels: t
                .jewels
                .iter()
                .map(|(socket, item)| {
                    let mut lines = item.mods.clone();
                    // Path of Building states the cluster jewel's skill and size outside the modifiers.
                    lines.extend(item.raw.iter().flat_map(|r| r.lines()).filter(|l| l.starts_with("Cluster Jewel ")).map(str::to_string));
                    SocketedJewel { socket: *socket, name: item.name.clone(), base: item.base.clone(), lines }
                })
                .collect(),
            legacy_cluster_ids: !planner && self.game == Game::Poe1 && t.cluster_hash_format.unwrap_or(1) < 2,
            ..Allocation::default()
        }
    }

    /// [`Build::allocation`] with everything that needs the tree data resolved: the class and
    /// ascendancy of this particular stage (`classId` / `ascendClassId`), the bloodline, and for
    /// `.build` files the weapon set of each passive and the attribute its hint text recommends.
    pub fn allocation_in(&self, spec: usize, tree: &PassiveTree) -> Allocation {
        let mut a = self.allocation(spec);
        let Some(t) = self.trees.get(spec) else { return a };
        if let Some(id) = t.class_id
            && let Some(class) = tree.classes().iter().find(|c| c.integer_id == Some(id)).or_else(|| tree.classes().get(id as usize))
        {
            a.class = Some(class.name.clone());
            match t.ascend_class_id {
                Some(0) => a.ascendancy = None,
                Some(n) => {
                    if let Some(asc) = class.ascendancies.get(n as usize - 1) {
                        a.ascendancy = Some(asc.id.clone());
                    }
                }
                None => {}
            }
        }
        if let Some(n) = t.secondary_ascendancy
            && let Some(asc) = tree.alternate_ascendancies().get(n as usize - 1)
        {
            a.secondary_ascendancy = Some(asc.id.clone());
        }
        if self.source == BuildSource::BuildFile {
            let notes: Vec<(&str, &str)> = t.notes.lines().filter_map(|l| l.split_once(": ")).collect();
            for raw in &t.nodes {
                let Some(id) = tree.resolve_node(raw) else { continue };
                if let Some(set) = t.weapon_set.filter(|s| *s > 0) {
                    a.weapon_sets.push((id, set));
                }
                if tree.node(id).is_some_and(|n| n.attribute)
                    && let Some((_, note)) = notes.iter().find(|(n, _)| n == raw)
                    && let Some(attribute) = ["Strength", "Dexterity", "Intelligence"].iter().find(|w| note.contains(*w))
                {
                    a.attributes.push((id, (*attribute).to_string()));
                }
            }
        }
        a
    }

    /// For builds whose trees are level stages of one passive list (`.build` files): everything
    /// to have allocated at `level` (all of it for `None`), in the order the file lists it,
    /// which is the order to take the passives in.
    pub fn planner_allocation(&self, level: Option<u32>, tree: Option<&PassiveTree>) -> Allocation {
        self.planner_merge(|range| match (level, range) {
            (Some(level), Some((from, to))) => from <= level && level <= to,
            _ => true,
        }, tree)
    }

    /// Like [`Build::planner_allocation`], but everything a character of `level` still holds or
    /// takes later: the passives whose level stage ended before `level` are left out.
    pub fn planner_allocation_from(&self, level: u32, tree: Option<&PassiveTree>) -> Allocation {
        self.planner_merge(|range| range.is_none_or(|(_, to)| to >= level), tree)
    }

    fn planner_merge(&self, keep: impl Fn(Option<(u32, u32)>) -> bool, tree: Option<&PassiveTree>) -> Allocation {
        let mut merged = Allocation { ordered: true, ..Allocation::default() };
        let mut entries: Vec<(usize, String)> = Vec::new();
        for (index, t) in self.trees.iter().enumerate() {
            if !keep(t.level_range) {
                continue;
            }
            let a = match tree {
                Some(tree) => self.allocation_in(index, tree),
                None => self.allocation(index),
            };
            if merged.class.is_none() {
                (merged.class, merged.ascendancy) = (a.class, a.ascendancy);
            }
            merged.weapon_sets.extend(a.weapon_sets);
            merged.attributes.extend(a.attributes);
            merged.mastery_effects.extend(a.mastery_effects);
            merged.jewels.extend(a.jewels);
            merged.overrides.extend(a.overrides);
            entries.extend(t.nodes.iter().enumerate().map(|(i, n)| (t.positions.get(i).copied().unwrap_or(usize::MAX), n.clone())));
        }
        entries.sort_by_key(|(position, _)| *position);
        merged.nodes = entries.into_iter().map(|(_, n)| n).collect();
        merged
    }
}

// ---------------------------------------------------------------------------------------------
// Characters from the official site and from poe.ninja
// ---------------------------------------------------------------------------------------------

/// One row of `character-window/get-characters`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterEntry {
    /// Character name.
    pub name: String,
    /// League.
    pub league: String,
    /// Class or ascendancy as the site names it (`Juggernaut`).
    pub class: String,
    /// Level.
    pub level: u32,
    /// The site's class number.
    pub class_id: Option<u32>,
    /// Ascendancy number within the class, 0 for none.
    pub ascendancy_class: Option<u32>,
    /// Realm, when the row has one.
    pub realm: Option<String>,
}

/// Parses the answer of `https://www.pathofexile.com/character-window/get-characters`: a JSON
/// array of characters. The field names are those Path of Building's `ImportTab.lua` reads.
pub fn parse_character_list(json: &str) -> Result<Vec<CharacterEntry>, BuildError> {
    let value: Value = serde_json::from_str(json.trim()).map_err(|e| BuildError::Json(format!("the character list is not valid JSON ({e})")))?;
    if let Some(error) = value.get("error") {
        return Err(BuildError::Json(format!("the site answered with an error: {}", error.get("message").and_then(Value::as_str).unwrap_or("no message"))));
    }
    let list = value.as_array().ok_or_else(|| BuildError::Json("the character list is not a list (is the profile private?)".into()))?;
    Ok(list
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|c| {
            Some(CharacterEntry {
                name: json_text(c, "name")?,
                league: json_text(c, "league").unwrap_or_default(),
                class: json_text(c, "class").unwrap_or_default(),
                level: c.get("level").and_then(Value::as_u64).unwrap_or(0) as u32,
                class_id: c.get("classId").and_then(Value::as_u64).map(|v| v as u32),
                ascendancy_class: c.get("ascendancyClass").and_then(Value::as_u64).map(|v| v as u32),
                realm: json_text(c, "realm"),
            })
        })
        .collect())
}

/// Removes the site's markup from item text: `<<set:MS>><<set:M>><<set:S>>Name` prefixes.
fn site_text(s: &str) -> String {
    let mut out = s.to_string();
    while let (Some(a), Some(b)) = (out.find("<<"), out.find(">>")) {
        if b < a {
            break;
        }
        out.replace_range(a..b + 2, "");
    }
    out.trim().to_string()
}

fn site_lines(item: &Map<String, Value>, key: &str, flag: Option<&str>) -> Vec<String> {
    item.get(key)
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .flat_map(|l| l.split('\n'))
                .map(|l| match flag {
                    Some(flag) => format!("{} ({flag})", site_text(l)),
                    None => site_text(l),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// First value of a named entry in the site's `properties` / `requirements` lists.
fn site_property(item: &Map<String, Value>, list: &str, name: &str) -> Option<String> {
    item.get(list)?.as_array()?.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(name))?.get("values")?.get(0)?.get(0)?.as_str().map(str::to_string)
}

fn site_number(text: Option<String>) -> Option<u32> {
    text?.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())?.parse().ok()
}

/// An item of the official character API as a [`BuildItem`].
fn site_item(item: &Map<String, Value>) -> BuildItem {
    let name = site_text(item.get("name").and_then(Value::as_str).unwrap_or_default());
    let type_line = site_text(item.get("typeLine").and_then(Value::as_str).unwrap_or_default());
    let base = json_text(item, "baseType").map(|b| site_text(&b)).unwrap_or_else(|| type_line.clone());
    let rarity = match item.get("frameType").and_then(Value::as_u64) {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3) => "Unique",
        Some(9 | 10) => "Relic",
        _ => "",
    };
    let flag = |key: &str| item.get(key).and_then(Value::as_bool).unwrap_or(false);
    let mut out = BuildItem {
        name: if name.is_empty() { type_line.clone() } else { name },
        base,
        rarity: rarity.to_string(),
        unique: matches!(rarity, "Unique" | "Relic"),
        quality: site_number(site_property(item, "properties", "Quality")),
        item_level: item.get("ilvl").and_then(Value::as_u64).filter(|l| *l > 0).map(|l| l as u32),
        level_req: site_number(site_property(item, "requirements", "Level")),
        corrupted: flag("corrupted"),
        slot_x: item.get("x").and_then(Value::as_u64).map(|v| v as u32),
        slot_y: item.get("y").and_then(Value::as_u64).map(|v| v as u32),
        ..BuildItem::default()
    };
    // Enchantments and implicits lead, as in Path of Building's item text.
    for (key, mark) in [("enchantMods", Some("enchant")), ("scourgeMods", Some("scourge")), ("implicitMods", None)] {
        out.mods.extend(site_lines(item, key, mark));
    }
    out.implicit_count = out.mods.len();
    for (key, mark) in [
        ("fracturedMods", Some("fractured")),
        ("explicitMods", None),
        ("craftedMods", Some("crafted")),
        ("crucibleMods", Some("crucible")),
        ("mutatedMods", Some("mutated")),
        ("runeMods", Some("rune")),
        ("desecratedMods", Some("desecrated")),
        ("utilityMods", None),
    ] {
        out.mods.extend(site_lines(item, key, mark));
    }
    if let Some(sockets) = item.get("sockets").and_then(Value::as_array).filter(|s| !s.is_empty()) {
        let mut text = String::new();
        let mut last_group = None;
        for socket in sockets {
            let group = socket.get("group").and_then(Value::as_u64);
            if !text.is_empty() {
                text.push(if group == last_group { '-' } else { ' ' });
            }
            text.push_str(socket.get("sColour").and_then(Value::as_str).unwrap_or("?"));
            last_group = group;
        }
        out.sockets = Some(text);
    }
    if let Some(influences) = item.get("influences").and_then(Value::as_object) {
        for (name, on) in influences {
            if on.as_bool() == Some(true) {
                let mut title: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
                title.push_str(&name[name.chars().next().map_or(0, char::len_utf8)..]);
                out.influences.push(title);
            }
        }
    }
    for (key, label) in [("fractured", "Fractured"), ("synthesised", "Synthesised"), ("mirrored", "Mirrored"), ("split", "Split"), ("searing", "Searing Exarch"), ("tangled", "Eater of Worlds")] {
        if flag(key) {
            out.influences.push(label.to_string());
        }
    }
    for entry in item.get("properties").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let (Some(label), Some(value)) = (entry.get("name").and_then(Value::as_str), entry.get("values").and_then(|v| v.get(0)).and_then(|v| v.get(0)).and_then(Value::as_str)) else { continue };
        if label != "Quality" {
            out.facts.push((site_text(label), site_text(value)));
        }
    }
    if flag("identified") || item.get("identified").is_none() {
    } else {
        out.facts.push(("Unidentified".into(), "yes".into()));
    }
    out
}

fn site_slot_name(inventory: &str, x: u32, game: Game, jewel_slots: &[u32]) -> Option<String> {
    Some(match inventory {
        "Weapon" => "Weapon 1".to_string(),
        "Offhand" => "Weapon 2".to_string(),
        "Weapon2" => "Weapon 1 Swap".to_string(),
        "Offhand2" => "Weapon 2 Swap".to_string(),
        "Helm" => "Helmet".to_string(),
        "BodyArmour" => "Body Armour".to_string(),
        "Gloves" | "Boots" | "Amulet" | "Belt" => inventory.to_string(),
        "Ring" => "Ring 1".to_string(),
        "Ring2" => "Ring 2".to_string(),
        "Ring3" => "Ring 3".to_string(),
        "BrequelGrafts" => "Graft 1".to_string(),
        "BrequelGrafts2" => "Graft 2".to_string(),
        // Path of Exile 2 keeps its charms in the flask inventory, after the two flasks.
        "Flask" if game == Game::Poe2 && x > 1 => format!("Charm {}", x - 1),
        "Flask" => format!("Flask {}", x + 1),
        "PassiveJewels" => format!("Jewel {}", jewel_slots.get(x as usize)?),
        _ => return None,
    })
}

/// Builds a [`Build`] from the official site's character API, the way Path of Building's
/// "Import from website" does (`ImportTab.lua`):
///
/// * `items_json`: the answer of `character-window/get-items` (`{items: [...], character: {...}}`).
///   Equipment goes into one item set; the gems socketed in it become one skill group per
///   group of linked sockets.
/// * `passives_json`: the answer of `character-window/get-passive-skills`
///   (`{hashes, hashes_ex, mastery_effects, items, skill_overrides, jewel_data,
///   alternate_ascendancy, specialisations}`). `hashes_ex` are cluster-jewel passives in the
///   game's current numbering; `items` are the jewels, whose `x` indexes `jewel_slots`.
/// * `jewel_slots`: [`PassiveTree::jewel_slots`] of the current tree; without it (empty) the
///   jewels cannot be placed and are kept in [`BuildExtras::spare_items`].
///
/// Either document may be absent. Items in other inventories than the equipment (the bag,
/// the cursor) are left out, as Path of Building does. This reader was written against Path of
/// Building's code, not against live answers: the site needs a logged-in session or a public
/// profile, so it has not been run against the real API.
pub fn parse_character(game: Game, items_json: Option<&str>, passives_json: Option<&str>, jewel_slots: &[u32]) -> Result<Build, BuildError> {
    let parse = |text: &str, what: &str| -> Result<Value, BuildError> {
        let value: Value = serde_json::from_str(text.trim()).map_err(|e| BuildError::Json(format!("the character's {what} are not valid JSON ({e})")))?;
        if value == Value::Bool(false) {
            return Err(BuildError::Json(format!("the site has no {what} for this character (the profile or its characters tab may be private)")));
        }
        if let Some(error) = value.get("error") {
            return Err(BuildError::Json(format!("the site answered with an error: {}", error.get("message").and_then(Value::as_str).unwrap_or("no message"))));
        }
        Ok(value)
    };
    let items = items_json.map(|t| parse(t, "items")).transpose()?;
    let passives = passives_json.map(|t| parse(t, "passives")).transpose()?;
    if items.is_none() && passives.is_none() {
        return Err(BuildError::Empty);
    }
    let empty = Map::new();
    let character = items.as_ref().and_then(|i| i.get("character")).and_then(Value::as_object).unwrap_or(&empty);
    let class_name = json_text(character, "class").unwrap_or_default();
    let level = character.get("level").and_then(Value::as_u64).map(|l| l as u32);
    let mut extras = BuildExtras::default();
    for (key, value) in character {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => continue,
        };
        extras.other.push((format!("character.{key}"), text));
    }
    extras.origin = Some(BuildOrigin { league: json_text(character, "league"), realm: json_text(character, "realm"), ..BuildOrigin::default() });

    let mut slots: Vec<(String, BuildItem)> = Vec::new();
    let mut skill_groups: Vec<SkillGroup> = Vec::new();
    for entry in items.as_ref().and_then(|i| i.get("items")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        let Some(obj) = entry.as_object() else { continue };
        let inventory = obj.get("inventoryId").and_then(Value::as_str).unwrap_or_default();
        let x = obj.get("x").and_then(Value::as_u64).unwrap_or(0) as u32;
        let Some(slot) = site_slot_name(inventory, x, game, jewel_slots).filter(|s| !s.starts_with("Jewel ")) else { continue };
        let item = site_item(obj);
        // Gems by group of linked sockets.
        let socket_groups: Vec<u64> = obj.get("sockets").and_then(Value::as_array).map(|s| s.iter().map(|x| x.get("group").and_then(Value::as_u64).unwrap_or(0)).collect()).unwrap_or_default();
        let mut groups: Vec<(u64, Vec<Gem>)> = Vec::new();
        let mut abyss = 0;
        for socketed in obj.get("socketedItems").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            let Some(s) = socketed.as_object() else { continue };
            if s.get("abyssJewel").and_then(Value::as_bool) == Some(true) {
                abyss += 1;
                slots.push((format!("{slot} Abyssal Socket {abyss}"), site_item(s)));
                continue;
            }
            let name = site_text(s.get("typeLine").and_then(Value::as_str).unwrap_or_default());
            if name.is_empty() {
                continue;
            }
            let group = s.get("socket").and_then(Value::as_u64).and_then(|i| socket_groups.get(i as usize).copied()).unwrap_or(0);
            let gem = Gem {
                support: s.get("support").and_then(Value::as_bool).unwrap_or(false) || name.ends_with(" Support"),
                level: site_number(site_property(s, "properties", "Level")),
                quality: site_number(site_property(s, "properties", "Quality")).unwrap_or(0),
                corrupted: s.get("corrupted").and_then(Value::as_bool).unwrap_or(false),
                enabled: true,
                name,
                ..Gem::default()
            };
            match groups.iter_mut().find(|(g, _)| *g == group) {
                Some((_, gems)) => gems.push(gem),
                None => groups.push((group, vec![gem])),
            }
        }
        for (_, gems) in groups {
            let label = gems.iter().find(|g| !g.support).unwrap_or(&gems[0]).name.clone();
            skill_groups.push(SkillGroup { label, active: true, enabled: true, slot: Some(slot.clone()), gems, ..SkillGroup::default() });
        }
        slots.push((slot, item));
    }
    slots.sort_by_key(|(name, _)| slot_order(name));
    // The main skill is not recorded; the group with the most links is the best guess.
    if let Some(main) = skill_groups.iter_mut().filter(|g| g.gems.iter().any(|x| !x.support)).max_by_key(|g| g.gems.len()) {
        main.main = true;
    }

    let mut trees = Vec::new();
    if let Some(p) = passives.as_ref().and_then(Value::as_object) {
        let ids = |key: &str| -> Vec<String> { p.get(key).and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_u64).map(|n| n.to_string()).collect()).unwrap_or_default() };
        let mut nodes = ids("hashes");
        nodes.extend(ids("hashes_ex"));
        let mut spec = TreeSpec { title: "Imported".into(), active: true, cluster_hash_format: Some(2), ..TreeSpec::default() };
        // `specialisations` (Path of Exile 2): the passives of each weapon set.
        for (key, list) in p.get("specialisations").and_then(Value::as_object).into_iter().flatten() {
            let set = site_number(Some(key.clone())).unwrap_or(0);
            for id in list.as_array().into_iter().flatten().filter_map(Value::as_u64) {
                spec.weapon_sets.push((id as u32, set));
                if !nodes.contains(&id.to_string()) {
                    nodes.push(id.to_string());
                }
            }
        }
        // Masteries: `{"node": effect}`; older answers list `effect << 16 | node` numbers.
        match p.get("mastery_effects") {
            Some(Value::Object(map)) => {
                for (node, effect) in map {
                    if let (Ok(node), Some(effect)) = (node.parse::<u32>(), effect.as_u64().or_else(|| effect.as_str()?.parse().ok()))
                        && effect < 65536
                    {
                        spec.mastery_effects.push((node, effect as u32));
                    }
                }
            }
            Some(Value::Array(list)) => {
                for packed in list.iter().filter_map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok())) {
                    spec.mastery_effects.push(((packed & 0xffff) as u32, (packed >> 16) as u32));
                }
            }
            _ => {}
        }
        spec.mastery_effects.sort_unstable();
        // Tattoos.
        for (node, over) in p.get("skill_overrides").and_then(Value::as_object).into_iter().flatten() {
            let (Ok(node), Some(over)) = (node.parse::<u32>(), over.as_object()) else { continue };
            spec.overrides.push((node, json_text(over, "name").unwrap_or_default(), site_lines(over, "stats", None)));
        }
        spec.secondary_ascendancy = p.get("alternate_ascendancy").and_then(Value::as_u64).filter(|n| *n > 0).map(|n| n as u32);
        if let Some(name) = p.get("alternate_ascendancy").and_then(Value::as_str) {
            spec.other.push(("alternate_ascendancy".into(), name.to_string()));
        }
        for jewel in p.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
            let item = site_item(jewel);
            match jewel.get("x").and_then(Value::as_u64).and_then(|x| jewel_slots.get(x as usize)) {
                Some(socket) => spec.jewels.push((*socket, item)),
                None => extras.spare_items.push(item),
            }
        }
        // What the game says each socketed jewel does (radius, cluster subgraph), kept verbatim.
        for (index, data) in p.get("jewel_data").and_then(Value::as_object).into_iter().flatten() {
            extras.other.push((format!("jewel_data.{index}"), data.to_string()));
        }
        spec.node_count = nodes.len();
        spec.nodes = nodes;
        trees.push(spec);
    }

    let who = if class_name.is_empty() { "character".to_string() } else { class_name.clone() };
    let name = match (json_text(character, "name"), level) {
        (Some(n), _) => n,
        (None, Some(l)) => format!("Level {l} {who}"),
        (None, None) => format!("Imported {who}"),
    };
    Ok(Build {
        game,
        name,
        author: None,
        link: None,
        // The site names the ascendancy when there is one; the tree data tells which class it belongs to.
        class: class_name.clone(),
        ascendancy: None,
        level,
        source: BuildSource::PathOfBuilding,
        notes: String::new(),
        skill_groups,
        item_sets: if slots.is_empty() { Vec::new() } else { vec![ItemSet { title: "Imported".into(), active: true, slots, ..ItemSet::default() }] },
        trees,
        summary: Vec::new(),
        extras,
    })
}

/// Parses poe.ninja's answer for one character (the JSON behind a character page): the
/// Path of Building code it carries (`pathOfBuildingExport`) is the build; name, account and
/// league come from the page's own fields.
pub fn parse_ninja_character(json: &str, page_url: Option<&str>) -> Result<Build, BuildError> {
    let value: Value = serde_json::from_str(json.trim()).map_err(|e| BuildError::Page(format!("poe.ninja's answer is not valid JSON ({e})")))?;
    let obj = value.as_object().ok_or_else(|| BuildError::Page("poe.ninja's answer is not an object".into()))?;
    let code = json_text(obj, "pathOfBuildingExport").ok_or_else(|| BuildError::Page("poe.ninja's answer carries no Path of Building code".into()))?;
    let mut build = parse_pob_code(&code)?;
    build.link = page_url.map(str::trim).filter(|u| !u.is_empty()).map(str::to_string);
    build.author = json_text(obj, "account");
    if let Some(name) = json_text(obj, "name") {
        build.name = name;
    }
    if let Some(league) = json_text(obj, "league") {
        build.extras.origin.get_or_insert_with(BuildOrigin::default).league.get_or_insert(league);
    }
    Ok(build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const POB1: &str = include_str!("../../../testdata/builds/pob_poe1.xml");
    const POB2: &str = include_str!("../../../testdata/builds/pob_poe2.xml");
    const TITAN: &str = include_str!("../../../testdata/builds/titan_warrior.build");
    const SOLVED: &str = include_str!("../../../testdata/builds/solved_exile_share.html");

    /// Encodes like Path of Building does: zlib, then URL-safe base64.
    /// The build without its stored source text, to compare two readings of the same build.
    fn sans_raw(mut b: Build) -> Build {
        b.extras.raw = None;
        b
    }

    fn encode(xml: &[u8]) -> String {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(xml).unwrap();
        base64::engine::general_purpose::URL_SAFE.encode(enc.finish().unwrap())
    }

    fn item<'a>(build: &'a Build, set: &str, slot: &str) -> &'a BuildItem {
        let set = build.item_sets.iter().find(|s| s.title == set).unwrap();
        &set.slots.iter().find(|(s, _)| s == slot).unwrap().1
    }

    fn summary<'a>(build: &'a Build, label: &str) -> Option<&'a str> {
        build.summary.iter().find(|(l, _)| l == label).map(|(_, v)| v.as_str())
    }

    #[test]
    fn code_round_trips_in_every_spelling() {
        let code = encode(POB2.as_bytes());
        assert_eq!(decode_pob_code(&code).unwrap(), POB2);
        // No padding, line-wrapped, and in the standard alphabet.
        let unpadded = code.trim_end_matches('=');
        assert_eq!(decode_pob_code(unpadded).unwrap(), POB2);
        let wrapped: String = unpadded
            .as_bytes()
            .chunks(60)
            .map(|c| format!("  {}\r\n", std::str::from_utf8(c).unwrap()))
            .collect();
        assert_eq!(decode_pob_code(&wrapped).unwrap(), POB2);
        let standard = code.replace('-', "+").replace('_', "/");
        assert_eq!(decode_pob_code(&standard).unwrap(), POB2);
        assert_eq!(sans_raw(parse_pob_code(&code).unwrap()), sans_raw(parse_pob_xml(POB2).unwrap()));
        // The pasted code is kept as it was; a document is encoded so it can be handed back.
        assert_eq!(parse_pob_code(&wrapped).unwrap().pob_code(), Some(code.trim_end_matches('=')));
        let kept = parse_pob_xml(POB2).unwrap();
        assert_eq!(decode_pob_code(kept.pob_code().unwrap()).unwrap(), POB2.trim());
    }

    #[test]
    fn bad_codes_are_explained() {
        assert_eq!(decode_pob_code("  \n"), Err(BuildError::Empty));
        assert!(matches!(decode_pob_code("not a code!"), Err(BuildError::BadCode(_))));
        // Valid base64, not zlib.
        let err = decode_pob_code("aGVsbG8gd29ybGQgaGVsbG8gd29ybGQ").unwrap_err();
        assert!(matches!(err, BuildError::BadCode(_)));
        assert!(err.to_string().contains("not a valid Path of Building code"));
        // Truncated stream.
        let code = encode(POB1.as_bytes());
        assert!(matches!(decode_pob_code(&code[..code.len() / 2]), Err(BuildError::BadCode(_))));
    }

    #[test]
    fn zip_bomb_is_refused() {
        let bomb = encode(&vec![b'a'; MAX_POB_XML_BYTES + 1024]);
        assert!(bomb.len() < 64 * 1024, "the bomb itself is tiny");
        let err = decode_pob_code(&bomb).unwrap_err();
        assert_eq!(err, BuildError::TooLarge { limit: MAX_POB_XML_BYTES });
        assert!(err.to_string().contains("8 MB"));
        // Just under the limit is still decoded.
        let ok = encode(&vec![b'a'; MAX_POB_XML_BYTES]);
        assert_eq!(decode_pob_code(&ok).unwrap().len(), MAX_POB_XML_BYTES);
    }

    #[test]
    fn parses_poe1_build() {
        let b = parse_pob_xml(POB1).unwrap();
        assert_eq!(b.game, Game::Poe1);
        assert_eq!(b.source, BuildSource::PathOfBuilding);
        assert_eq!(
            (b.class.as_str(), b.ascendancy.as_deref(), b.level),
            ("Marauder", Some("Chieftain"), Some(94))
        );
        assert_eq!(b.name, "Level 94 Chieftain");
        assert_eq!(
            b.summary,
            [
                ("Life", "5,873"),
                ("Mana", "412"),
                ("Effective HP", "68,413"),
                ("DPS", "1,834,120"),
                ("Fire Res", "90%"),
                ("Cold Res", "75%"),
                ("Lightning Res", "76%"),
                ("Chaos Res", "-12%"),
            ]
            .map(|(l, v)| (l.to_string(), v.to_string()))
        );

        // Two skill sets; the empty group is dropped but still counts for mainSocketGroup.
        assert_eq!(b.skill_groups.len(), 3);
        let labels: Vec<_> = b
            .skill_groups
            .iter()
            .map(|g| (g.set.as_deref().unwrap(), g.label.as_str(), g.active, g.main))
            .collect();
        assert_eq!(
            labels,
            [
                ("Leveling", "Sunder", false, false),
                ("Endgame", "Auras", true, false),
                ("Endgame", "Righteous Fire", true, true)
            ]
        );
        let rf = &b.skill_groups[2];
        assert_eq!(rf.slot.as_deref(), Some("Body Armour"));
        assert_eq!(
            rf.gems.iter().map(|g| (g.name.as_str(), g.support)).collect::<Vec<_>>(),
            [("Righteous Fire", false), ("Elemental Focus", true), ("Burning Damage", true)]
        );
        assert_eq!((rf.gems[0].level, rf.gems[0].quality), (Some(21), 20));
        assert_eq!(rf.gems[0].id.as_deref(), Some("Metadata/Items/Gems/SkillGemRighteousFire"));
        assert!(!b.skill_groups[1].gems[1].enabled);

        assert_eq!(b.trees.len(), 2);
        assert_eq!((b.trees[0].title.as_str(), b.trees[0].active, b.trees[0].node_count), ("Act 5", false, 3));
        assert_eq!(
            (b.trees[1].title.as_str(), b.trees[1].active, b.trees[1].node_count),
            ("Endgame", true, 6)
        );
        assert_eq!(b.trees[1].version, "3_25");
        assert_eq!(b.trees[1].nodes[3], "5823");

        assert_eq!(
            b.notes,
            "Righteous Fire Chieftain\nCap fire res at 90% before turning RF on.\nCosts 5 gold? No: plain text with a caret ^ stays."
        );
    }

    #[test]
    fn items_honour_variants_ranges_and_tags() {
        let b = parse_pob_xml(POB1).unwrap();
        assert_eq!(b.item_sets.len(), 1);
        assert!(b.item_sets[0].active);
        // The empty Gloves slot (itemId 0) is not listed.
        assert_eq!(
            b.item_sets[0].slots.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
            ["Helmet", "Body Armour", "Flask 1"]
        );

        let kaom = item(&b, "Mapping", "Body Armour");
        assert_eq!(
            (kaom.name.as_str(), kaom.base.as_str(), kaom.rarity.as_str(), kaom.unique),
            ("Kaom's Heart", "Glorious Plate", "Unique", true)
        );
        assert_eq!(kaom.quality, Some(20));
        assert_eq!(
            kaom.mods,
            [
                "Has no Sockets",
                "+500 to maximum Life",
                "30% increased Fire Damage",
                "15% increased maximum Life"
            ]
        );

        let helm = item(&b, "Mapping", "Helmet");
        assert_eq!(
            (helm.name.as_str(), helm.base.as_str(), helm.rarity.as_str(), helm.unique),
            ("Dread Crown", "Royal Burgonet", "Rare", false)
        );
        assert_eq!(helm.implicit_count, 1);
        assert_eq!(
            helm.mods,
            [
                "+10% to Fire Resistance (crafted)",
                "+92 to maximum Life",
                "+45% to Fire Resistance",
                "1.8% of Life Regenerated per second",
                // No {range}: the range is left as written.
                "+(25-30)% to Cold Resistance (crafted)",
            ]
        );

        let flask = item(&b, "Mapping", "Flask 1");
        assert_eq!(flask.rarity, "Magic");
        assert_eq!(flask.name, "Seething Divine Life Flask of Sealing");
        assert_eq!(flask.base, flask.name);
        assert_eq!(flask.mods, ["(60-65)% reduced Amount Recovered", "Instant Recovery"]);
    }

    #[test]
    fn parses_poe2_build() {
        let b = parse_pob_xml(POB2).unwrap();
        assert_eq!(b.game, Game::Poe2);
        assert_eq!(
            (b.class.as_str(), b.ascendancy.as_deref(), b.level),
            ("Ranger", Some("Deadeye"), Some(88))
        );
        assert_eq!(summary(&b, "DPS"), Some("251,873"));
        assert_eq!(summary(&b, "Spirit"), Some("130"));
        assert_eq!(summary(&b, "Energy Shield"), Some("612"));

        assert_eq!(b.skill_groups.len(), 4);
        let la = &b.skill_groups[0];
        assert!(la.main && la.active);
        assert_eq!((la.label.as_str(), la.set.as_deref()), ("Lightning Arrow", Some("Endgame")));
        // A gem with neither nameSpec nor gemId is named from its skill id.
        let scatter = &b.skill_groups[1].gems[1];
        assert_eq!(
            (scatter.name.as_str(), scatter.support, scatter.id.as_deref()),
            ("Scattershot", true, None)
        );
        assert_eq!(b.skill_groups[2].label, "Herald of Thunder");
        // The untitled second set gets a numbered title and is not active.
        assert_eq!(
            (b.skill_groups[3].set.as_deref(), b.skill_groups[3].active, b.skill_groups[3].main),
            (Some("Skill set 2"), false, false)
        );

        assert_eq!(
            b.item_sets.iter().map(|s| (s.title.as_str(), s.active)).collect::<Vec<_>>(),
            [("Leveling", false), ("Default", true)]
        );
        let bow = item(&b, "Default", "Weapon 1");
        assert_eq!(
            (bow.name.as_str(), bow.base.as_str(), bow.quality),
            ("Storm Thirst", "Gemini Bow", Some(20))
        );
        assert_eq!(
            bow.mods,
            [
                "40% increased Physical Damage",
                "Adds 15 to 40 Lightning Damage",
                "+5 to Level of all Projectile Skills",
                "14% increased Attack Speed (fractured)"
            ]
        );
        // No "Selected Variant": the last variant applies, and untagged lines are kept.
        let ring = item(&b, "Default", "Ring 2");
        assert_eq!((ring.name.as_str(), ring.base.as_str(), ring.unique), ("Kalandra's Touch", "Ring", true));
        assert_eq!(ring.mods, ["Reflects opposite Ring"]);
        let sapphire = item(&b, "Default", "Ring 1");
        assert_eq!((sapphire.implicit_count, sapphire.mods[0].as_str()), (1, "+25% to Cold Resistance"));

        assert_eq!(b.trees.len(), 1);
        assert_eq!(
            (b.trees[0].title.as_str(), b.trees[0].version.as_str(), b.trees[0].node_count),
            ("Default", "0_1", 4)
        );
        assert_eq!(b.notes, "Lightning Arrow Deadeye\n\nSwap to Lightning Rod for bosses.");
    }

    #[test]
    fn alt_variants_keep_their_lines() {
        let shako = |has_alt: &str| {
            let text = format!(
                "Rarity: UNIQUE\nForbidden Shako\nGreat Crown\nVariant: Added Fire\nVariant: Attributes\nVariant: Faster Attacks\nSelected Variant: 1\n{has_alt}Selected Alt Variant: 3\nImplicits: 0\n\
                 {{variant:1}}Socketed Gems are Supported by Level 20 Added Fire Damage\n{{variant:2}}+30 to all Attributes\n\
                 {{variant:3}}Socketed Gems are Supported by Level 20 Faster Attacks\n+25 to all Attributes"
            );
            parse_pob_item(&text, &[]).unwrap().mods
        };
        assert_eq!(shako("Has Alt Variant: true\n"), ["Socketed Gems are Supported by Level 20 Added Fire Damage", "Socketed Gems are Supported by Level 20 Faster Attacks", "+25 to all Attributes"]);
        // An alt variant counts only when the item says it has one.
        assert_eq!(shako(""), ["Socketed Gems are Supported by Level 20 Added Fire Damage", "+25 to all Attributes"]);
    }

    #[test]
    fn a_class_restriction_is_not_a_modifier() {
        let text = "Rarity: RARE\nDoom Coil\nTwo-Stone Ring\nRequires Class Witch\nImplicits: 0\n{range:0.5}+(10-20) to maximum Life";
        let item = parse_pob_item(text, &[(1, 1.0)]).unwrap();
        assert_eq!(item.mods, ["+15 to maximum Life"], "the range numbering skips the class line");
        assert!(item.facts.contains(&("Class".to_string(), "Witch".to_string())), "{:?}", item.facts);
    }

    #[test]
    fn hostile_codes_are_refused_or_read_without_harm() {
        // Thousands of nested elements under an unknown section: no stack overflow.
        let deep = format!("<PathOfBuilding><Party>{}{}</Party></PathOfBuilding>", "<a>".repeat(100_000), "</a>".repeat(100_000));
        assert!(parse_pob_xml(&deep).is_ok());
        // One big item named from thousands of slots: refused before it is copied into each.
        let lines = "+10 to maximum Life\n".repeat(20_000);
        let slots = "<Slot name=\"Ring 1\" itemId=\"1\"/>".repeat(400);
        let wide = format!("<PathOfBuilding><Build level=\"1\" className=\"Witch\"/><Items><Item id=\"1\">Rarity: RARE\nA\nRing\n{lines}</Item><ItemSet id=\"1\">{slots}</ItemSet></Items></PathOfBuilding>");
        assert!(matches!(parse_pob_xml(&wide), Err(BuildError::Xml(_))));
    }

    #[test]
    fn old_documents_without_sets_are_read() {
        let xml = r#"<PathOfBuilding><Build level="3" className="Witch" ascendClassName="None" mainSocketGroup="1"/>
            <Skills><Skill enabled="true"><Gem skillId="Fireball" nameSpec="Fireball" level="1" quality="0" enabled="true"/></Skill></Skills>
            <Items><Item id="1">Rarity: NORMAL
Driftwood Wand</Item><Slot name="Weapon 1" itemId="1"/></Items></PathOfBuilding>"#;
        let b = parse_pob_xml(xml).unwrap();
        assert_eq!((b.name.as_str(), b.ascendancy.as_deref()), ("Level 3 Witch", None));
        assert_eq!(
            (b.skill_groups.len(), b.skill_groups[0].set.as_deref(), b.skill_groups[0].main),
            (1, None, true)
        );
        assert_eq!(b.item_sets[0].slots[0].1.base, "Driftwood Wand");
        assert!(b.trees.is_empty() && b.notes.is_empty() && b.summary.is_empty());
    }

    #[test]
    fn rejects_other_xml() {
        assert!(matches!(parse_pob_xml("<html><body/></html>"), Err(BuildError::Xml(m)) if m.contains("<html>")));
        assert!(matches!(parse_pob_xml("<PathOfBuilding><Build"), Err(BuildError::Xml(_))));
        assert_eq!(parse_pob_xml("  "), Err(BuildError::Empty));
    }

    #[test]
    fn strips_markup() {
        assert_eq!(strip_markup("<b>{ Example Text }"), "Example Text");
        assert_eq!(strip_markup("<m>{<red>{Strength +5 is recommended}}"), "Strength +5 is recommended");
        assert_eq!(
            strip_markup("Intended to be taken <green>{BEFORE} BoneShatter"),
            "Intended to be taken BEFORE BoneShatter"
        );
        assert_eq!(strip_markup("<rgb(255, 255, 255)>{ white } and <rgb(1,2,3)>{x}"), "white and x");
        assert_eq!(
            strip_markup("<silver>{Any Belt}\n\n<grey>{Stat Priority\n1. Life}"),
            "Any Belt\n\nStat Priority\n1. Life"
        );
        // Not markup: plain braces, comparisons, an unclosed tag.
        assert_eq!(strip_markup("keep {this} and a < b > c"), "keep {this} and a < b > c");
        assert_eq!(strip_markup("<b>{unclosed"), "unclosed");
        assert_eq!(strip_markup("stray } brace"), "stray } brace");
    }

    #[test]
    fn names_gems_from_ids() {
        assert_eq!(gem_name_from_id("Metadata/Items/Gems/SkillGemIceShot"), "Ice Shot");
        assert_eq!(gem_name_from_id("SupportGemFastForward"), "Fast Forward");
        assert_eq!(gem_name_from_id("Metadata/Items/Gems/SupportGemBrutalityTwo"), "Brutality II");
        assert_eq!(gem_name_from_id("Metadata/Items/Gem/SupportGemRagingCry"), "Raging Cry");
        assert_eq!(gem_name_from_id("Metadata/Items/Gems/SkillGemHeraldOfAsh"), "Herald Of Ash");
        assert_eq!(gem_name_from_id(""), "Unknown gem");
    }

    #[test]
    fn parses_ggg_example_build_file() {
        let b = parse_build_file(TITAN).unwrap();
        assert_eq!((b.game, b.source), (Game::Poe2, BuildSource::BuildFile));
        assert_eq!((b.name.as_str(), b.author.as_deref()), ("Titan Warrior", Some("Grinding Gear Games")));
        assert_eq!((b.class.as_str(), b.ascendancy.as_deref()), ("Warrior", Some("Warrior1")));

        assert_eq!(b.skill_groups.len(), 4);
        let eq = &b.skill_groups[0];
        assert_eq!(eq.label, "Earthquake");
        assert_eq!(
            eq.gems.iter().map(|g| (g.name.as_str(), g.support)).collect::<Vec<_>>(),
            [("Earthquake", false), ("Fast Forward", true), ("Aftershock", true)]
        );
        assert_eq!(eq.gems[0].note.as_deref(), Some("Intended to be taken BEFORE BoneShatter"));
        let bone = &b.skill_groups[1];
        assert_eq!(bone.gems[1].id.as_deref(), Some("Metadata/Items/Gems/SupportGemImpactShockwave"));
        assert_eq!(bone.gems[1].note.as_deref(), Some("Intended to be taken BEFORE Magnified Area I"));
        // GGG's example spells two ids with "Gem/" instead of "Gems/"; they are kept as written.
        assert_eq!(b.skill_groups[3].gems[1].id.as_deref(), Some("Metadata/Items/Gem/SupportGemTireless"));
        assert!(b.skill_groups[3].gems[1].support);

        assert_eq!(b.trees.len(), 1);
        let tree = &b.trees[0];
        assert_eq!((tree.title.as_str(), tree.nodes[0].as_str()), ("Passives", "melee17"));
        assert_eq!(tree.node_count, tree.nodes.len());
        assert!(tree.nodes.contains(&"jewel_slot1956".to_string()));
        assert!(tree.notes.lines().any(|l| l == "strength19: Intelligence +5 is recommended"));

        let set = &b.item_sets[0];
        assert_eq!(
            set.slots.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
            [
                "Weapon1",
                "BodyArmour1",
                "Boots1",
                "Helm1",
                "Gloves1",
                "Belt1",
                "Ring1",
                "Ring2",
                "Amulet1"
            ]
        );
        assert_eq!(
            set.slots[0].1.note.as_deref(),
            Some("Any Two Handed Mace\n\nStat Priority\n-------------------\n1. Prioritize highest physical dps")
        );
        assert!(!set.slots[0].1.unique);
    }

    #[test]
    fn build_file_optional_shapes() {
        let json = r#"{
            "name": "Shapes", "link": "https://example.invalid/b", "description": "<b>{ Read me }",
            "passives": ["a1", {"id": "b2", "level_interval": [10, 40], "weapon_set": 1}, {"id": "c3", "level_interval": [40, 10], "weapon_set": 1},
                         {"id": "d4", "level_interval": 30}, {"no_id": true}, 7],
            "skills": ["Metadata/Items/Gems/SkillGemIceShot",
                       {"id": "Metadata/Items/Gems/SkillGemSnipe", "level_interval": [1, 2, 30], "support_skills": [{"id": "SupportGemFastForward", "level_interval": 12}]}],
            "inventory_slots": [{"inventory_id": "Ring1", "unique_name": "Kalandra's Touch", "slot_x": 1, "level_interval": [0, 100]}, {"slot_x": 2}],
            "future_key": {"ignored": true}
        }"#;
        let b = parse_build_file(json).unwrap();
        assert_eq!(
            (b.notes.as_str(), b.link.as_deref(), b.ascendancy.as_deref(), b.class.as_str()),
            ("Read me", Some("https://example.invalid/b"), None, "")
        );
        assert_eq!(
            b.trees
                .iter()
                .map(|t| (t.title.as_str(), t.nodes.len(), t.level_range, t.weapon_set))
                .collect::<Vec<_>>(),
            [
                ("Passives", 1, None, None),
                ("Passives, weapon set 2, levels 10 to 40", 2, Some((10, 40)), Some(1)),
                ("Passives, level 30", 1, Some((30, 30)), None),
            ]
        );
        assert_eq!(b.skill_groups[0].gems.len(), 1);
        assert_eq!(b.skill_groups[1].level_range, Some((1, 30)));
        assert_eq!(b.skill_groups[1].gems[1].level_range, Some((12, 12)));
        let ring = &b.item_sets[0].slots[0].1;
        assert_eq!(
            (ring.name.as_str(), ring.unique, ring.rarity.as_str(), ring.level_range),
            ("Kalandra's Touch", true, "Unique", Some((0, 100)))
        );
        assert_eq!(b.item_sets[0].slots.len(), 1);
    }

    #[test]
    fn build_file_errors() {
        assert!(matches!(parse_build_file("{\"name\": "), Err(BuildError::Json(m)) if m.contains("not valid JSON")));
        assert!(matches!(parse_build_file("[1, 2]"), Err(BuildError::Json(m)) if m.contains("single Build object")));
        assert!(matches!(parse_build_file("{\"author\": \"x\"}"), Err(BuildError::Json(m)) if m.contains("name")));
        assert_eq!(parse_build_file(""), Err(BuildError::Empty));
    }

    #[test]
    fn build_file_round_trips() {
        for source in [
            TITAN,
            r#"{"name":"RT","author":"me","ascendancy":"Ranger1","passives":["a",{"id":"b","level_interval":[5,9],"weapon_set":2,"additional_text":"hint"}],
            "skills":[{"id":"Metadata/Items/Gems/SkillGemIceShot","level_interval":[1,20],"additional_text":"early",
              "support_skills":["Metadata/Items/Gems/SupportGemFastForward",{"id":"Metadata/Items/Gems/SupportGemBrutalityTwo","level_interval":14}]}],
            "inventory_slots":[{"inventory_id":"Ring2","unique_name":"Kalandra's Touch","additional_text":"swap in late","level_interval":60}]}"#,
        ] {
            let first = parse_build_file(source).unwrap();
            let export = to_build_file(&first).unwrap();
            assert_eq!(
                (export.skills, export.skipped_skills, export.skipped_supports),
                (first.skill_groups.len(), 0, 0)
            );
            assert!(export.omitted.is_empty(), "{:?}", export.omitted);
            let second = parse_build_file(&export.json).unwrap();
            assert_eq!(second.skill_groups, first.skill_groups);
            assert_eq!(first.source_text(), Some(source.trim()));
            assert_eq!(first.pob_code(), None);
            assert_eq!(sans_raw(second), sans_raw(first));
        }
    }

    #[test]
    fn exports_pob_build_to_build_file() {
        let mut build = parse_pob_xml(POB2).unwrap();
        build.name = "LA Deadeye".into();
        build.author = Some("someone".into());
        build.link = Some("https://pobb.in/abc".into());
        let export = to_build_file(&build).unwrap();
        // Lightning Arrow, Lightning Rod; Herald of Thunder has no gem id, the inactive set is ignored.
        assert_eq!((export.skills, export.skipped_skills, export.skipped_supports), (2, 1, 1));
        assert!(export.omitted.iter().any(|o| o.contains("Herald of Thunder")));
        assert!(export.omitted.iter().any(|o| o.contains("Scattershot")));
        assert!(export.omitted.iter().any(|o| o.contains("passive tree")));

        let v: Value = serde_json::from_str(&export.json).unwrap();
        assert_eq!(v["name"], "LA Deadeye");
        assert_eq!(v["author"], "someone");
        assert_eq!(v["link"], "https://pobb.in/abc");
        assert_eq!(v["ascendancy"], "Ranger1");
        assert!(v.get("passives").is_none());
        assert_eq!(v["description"], "Lightning Arrow Deadeye\n\nSwap to Lightning Rod for bosses.");
        assert_eq!(v["skills"][0]["id"], "Metadata/Items/Gems/SkillGemLightningArrow");
        assert_eq!(
            v["skills"][0]["support_skills"],
            json!([
                "Metadata/Items/Gems/SupportGemMartialTempo",
                "Metadata/Items/Gems/SupportGemPrimalArmament"
            ])
        );
        // Lightning Rod's only support has no id. The skill set is titled "Endgame", which in
        // Path of Exile 2 means level 65 onwards.
        assert_eq!(v["skills"][1], json!({"id": "Metadata/Items/Gems/SkillGemLightningRod", "level_interval": [65, 100]}));
        let slots = v["inventory_slots"].as_array().unwrap();
        assert_eq!(
            slots.iter().map(|s| s["inventory_id"].as_str().unwrap()).collect::<Vec<_>>(),
            ["Ring1", "Weapon1", "Ring1", "Ring2"]
        );
        // The "Leveling" set is its own stage; the untitled active set takes the levels after it.
        assert_eq!(slots[0]["level_interval"], json!([1, 64]));
        assert_eq!(slots[1]["level_interval"], json!([65, 100]));
        let slots = &slots[1..];
        assert_eq!(slots[2]["unique_name"], "Kalandra's Touch");
        assert!(slots[2].get("additional_text").is_none());
        assert!(
            slots[0]["additional_text"]
                .as_str()
                .unwrap()
                .starts_with("Storm Thirst (Gemini Bow)\n40% increased Physical Damage")
        );

        // What was written is a valid .build document.
        let back = parse_build_file(&export.json).unwrap();
        assert_eq!(back.skill_groups.len(), 2);
        assert_eq!(
            back.skill_groups[0].gems.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["Lightning Arrow", "Martial Tempo", "Primal Armament"]
        );
    }

    #[test]
    fn export_refuses_poe1_and_reports_unknown_ascendancy() {
        let poe1 = parse_pob_xml(POB1).unwrap();
        let err = to_build_file(&poe1).unwrap_err();
        assert!(matches!(&err, BuildError::WrongGame(_)));
        assert!(err.to_string().contains("only in Path of Exile 2"));

        let mut poe2 = parse_pob_xml(POB2).unwrap();
        poe2.ascendancy = Some("Some Future Ascendancy".into());
        let export = to_build_file(&poe2).unwrap();
        assert!(!export.json.contains("\"ascendancy\""));
        assert!(export.omitted.iter().any(|o| o.contains("Some Future Ascendancy")));
    }

    #[test]
    fn parses_solved_exile_page() {
        let b = parse_solved_exile_page(SOLVED, Some("https://app.solvedexile.com/b/titan-quake-demo")).unwrap();
        assert_eq!((b.game, b.source), (Game::Poe2, BuildSource::SolvedExile));
        assert_eq!(b.name, "Titan Quake </script> Demo");
        assert_eq!(b.author.as_deref(), Some("example_exile"));
        assert_eq!(b.link.as_deref(), Some("https://app.solvedexile.com/b/titan-quake-demo"));
        assert_eq!((b.class.as_str(), b.ascendancy.as_deref(), b.level), ("Warrior", Some("Titan"), Some(72)));
        // The page's summary replaces the stats computed from the code and adds its own.
        assert_eq!(
            b.summary,
            [
                ("Life", "2,140"),
                ("DPS", "48,251"),
                ("Mana", "310"),
                ("Effective HP", "9,120"),
                ("Main Skill", "Earthquake"),
                ("Patch", "0.4.0")
            ]
            .map(|(l, v)| (l.to_string(), v.to_string()))
        );
        assert_eq!(
            b.skill_groups[0].gems.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            ["Earthquake", "Fast Forward"]
        );
        let club = &b.item_sets[0].slots[0];
        assert_eq!(
            (club.0.as_str(), club.1.name.as_str(), club.1.mods[0].as_str()),
            ("Weapon 1", "Hoghunt", "120% increased Physical Damage")
        );
        assert_eq!(b.trees[0].nodes, ["101", "202", "303"]);
        assert_eq!(b.notes, "Slam things.");
        // And it exports to the planner.
        let export = to_build_file(&b).unwrap();
        assert_eq!((export.skills, export.skipped_skills), (1, 0));
        assert!(export.json.contains("\"ascendancy\": \"Warrior1\""));
    }

    #[test]
    fn solved_exile_page_errors() {
        assert!(matches!(parse_solved_exile_page("<html></html>", None), Err(BuildError::Page(m)) if m.contains("no shared build")));
        let broken = "<script>if(window.__SE_SHARED_BUILD__){}; window.__SE_SHARED_BUILD__ = {\"name\": ;</script>";
        assert!(matches!(parse_solved_exile_page(broken, None), Err(BuildError::Page(m)) if m.contains("not valid JSON")));
        let no_code = "<script>window.__SE_SHARED_BUILD__ == 1; window.__SE_SHARED_BUILD__={\"name\":\"x\"};</script>";
        assert!(matches!(parse_solved_exile_page(no_code, None), Err(BuildError::Page(m)) if m.contains("no Path of Building code")));
        let bad_code = "<script>window.__SE_SHARED_BUILD__={\"code\":\"aGVsbG8gd29ybGQgaGVsbG8\"}</script>";
        assert!(matches!(parse_solved_exile_page(bad_code, None), Err(BuildError::BadCode(_))));
    }

    fn remote(input: &str) -> RemoteBuild {
        match classify(input) {
            Ok(BuildInput::Remote(r)) => r,
            other => panic!("{input}: {other:?}"),
        }
    }

    #[test]
    fn classifies_links() {
        for (input, host, fetch, page) in [
            (
                "https://pobb.in/AbC_d-12",
                "pobb.in",
                "https://pobb.in/AbC_d-12/raw",
                "https://pobb.in/AbC_d-12",
            ),
            (
                "https://pobb.in/AbC_d-12/raw",
                "pobb.in",
                "https://pobb.in/AbC_d-12/raw",
                "https://pobb.in/AbC_d-12",
            ),
            ("https://pobb.in/pob/AbC", "pobb.in", "https://pobb.in/AbC/raw", "https://pobb.in/AbC"),
            (
                "https://pobb.in/u/someone/my-build?x=1#top",
                "pobb.in",
                "https://pobb.in/u/someone/my-build/raw",
                "https://pobb.in/u/someone/my-build",
            ),
            ("  pobb.in/AbC  ", "pobb.in", "https://pobb.in/AbC/raw", "https://pobb.in/AbC"),
            (
                "https://pastebin.com/a1B2c3D4",
                "pastebin.com",
                "https://pastebin.com/raw/a1B2c3D4",
                "https://pastebin.com/a1B2c3D4",
            ),
            (
                "https://www.pastebin.com/raw/a1B2c3D4",
                "pastebin.com",
                "https://pastebin.com/raw/a1B2c3D4",
                "https://pastebin.com/a1B2c3D4",
            ),
            (
                "https://poe.ninja/pob/abc12",
                "poe.ninja",
                "https://poe.ninja/poe1/pob/raw/abc12",
                "https://poe.ninja/poe1/pob/abc12",
            ),
            (
                "https://poe.ninja/poe1/pob/abc12",
                "poe.ninja",
                "https://poe.ninja/poe1/pob/raw/abc12",
                "https://poe.ninja/poe1/pob/abc12",
            ),
            (
                "HTTPS://POE.NINJA/poe2/pob/1a2b3",
                "poe.ninja",
                "https://poe.ninja/poe2/pob/raw/1a2b3",
                "https://poe.ninja/poe2/pob/1a2b3",
            ),
            (
                "https://poe.ninja/poe2/pob/raw/1a2b3",
                "poe.ninja",
                "https://poe.ninja/poe2/pob/raw/1a2b3",
                "https://poe.ninja/poe2/pob/1a2b3",
            ),
            (
                "https://maxroll.gg/poe/pob/xy12z0ab",
                "maxroll.gg",
                "https://maxroll.gg/poe/api/pob/xy12z0ab",
                "https://maxroll.gg/poe/pob/xy12z0ab",
            ),
            (
                "https://maxroll.gg/poe2/pob/xy12z0ab/",
                "maxroll.gg",
                "https://maxroll.gg/poe2/api/pob/xy12z0ab",
                "https://maxroll.gg/poe2/pob/xy12z0ab",
            ),
        ] {
            let r = remote(input);
            assert_eq!(
                (r.host.as_str(), r.fetch_url.as_str(), r.page_url.as_str(), r.format),
                (host, fetch, page, RemoteFormat::PobCode),
                "{input}"
            );
        }
        let se = remote("https://app.solvedexile.com/b/titan-quake-demo?ref=x");
        assert_eq!(se.fetch_url, "https://app.solvedexile.com/b/titan-quake-demo");
        assert_eq!(se.format, RemoteFormat::SolvedExilePage);
    }

    #[test]
    fn classifies_pasted_text() {
        let code = encode(POB2.as_bytes());
        assert_eq!(classify(&format!("\n {code} \n")), Ok(BuildInput::PobCode(code.clone())));
        // The standard alphabet contains '/', which must not turn a code into a link.
        assert!(matches!(
            classify("eNrtWVtv2zYU/iuE3h3Zu/SCw+ab/+1cDhiA7mHYkyCS"),
            Ok(BuildInput::PobCode(_))
        ));
        assert!(matches!(classify(TITAN), Ok(BuildInput::BuildFile(_))));
        assert!(matches!(classify(POB1), Ok(BuildInput::PobXml(_))));
        assert_eq!(sans_raw(parse_build(&code).unwrap()), sans_raw(parse_pob_xml(POB2).unwrap()));
        assert_eq!(parse_build(TITAN).unwrap().name, "Titan Warrior");
        assert_eq!(parse_build(POB1).unwrap().game, Game::Poe1);
        assert_eq!(
            parse_build("https://pobb.in/AbC"),
            Err(BuildError::NeedsFetch("https://pobb.in/AbC/raw".into()))
        );
    }

    #[test]
    fn refuses_everything_else() {
        assert_eq!(classify("   "), Err(BuildError::Empty));
        for input in [
            "hello there",
            "short",
            "http://pobb.in/AbC",
            "ftp://pobb.in/AbC",
            "https://evil.example/pobb.in/AbC",
            "https://pobb.in.evil.example/AbC",
            "https://user@pobb.in/AbC",
            "https://pobb.in:8443/AbC",
            "https://pobb.in/",
            "https://pobb.in/a/b/c/d",
            "https://pobb.in/Ab%2F..%2Fx",
            "https://pastebin.com/u/someone",
            "https://poe.ninja/poe1/builds/covens",
            "https://poe.ninja/poe2/pob/raw",
            "https://maxroll.gg/d4/planner/abc",
            "https://app.solvedexile.com/",
            "https://app.solvedexile.com/b/x/y",
            "https://solvedexile.com/b/x",
            "https://pobb.in/AbC def",
            "<html><body>pobb.in</body></html>",
        ] {
            let err = classify(input).unwrap_err();
            assert!(matches!(err, BuildError::Unsupported(_)), "{input}: {err:?}");
            let text = err.to_string();
            assert!(
                text.contains("pobb.in") && text.contains("maxroll.gg/poe2/pob") && text.contains("app.solvedexile.com/b"),
                "{text}"
            );
        }
    }

    #[test]
    fn remote_bodies_are_parsed() {
        let r = remote("https://pobb.in/AbC");
        let b = parse_remote(&r, &encode(POB1.as_bytes())).unwrap();
        assert_eq!((b.game, b.link.as_deref()), (Game::Poe1, Some("https://pobb.in/AbC")));
        let se = remote("https://app.solvedexile.com/b/titan-quake-demo");
        let b = parse_remote(&se, SOLVED).unwrap();
        assert_eq!(
            (b.source, b.link.as_deref()),
            (BuildSource::SolvedExile, Some("https://app.solvedexile.com/b/titan-quake-demo"))
        );
        // An HTML error page where a code was expected.
        assert!(matches!(
            parse_remote(&r, "<!doctype html><title>Not found</title>"),
            Err(BuildError::BadCode(_))
        ));
    }

    #[test]
    fn build_serializes() {
        let b = parse_pob_xml(POB2).unwrap();
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Build>(&json).unwrap(), b);
    }
}

#[cfg(test)]
mod real_builds {
    //! Builds from Path of Building's own test suite (MIT), so the parser is held to what the
    //! program really writes rather than to a hand-written idea of it.
    use super::*;
    use crate::tree::PassiveTree;

    fn load(name: &str) -> Build {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds").join(name);
        parse_pob_xml(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn occultist_vortex() {
        let b = load("pob_real_occultist_vortex_3_13.xml");
        assert_eq!((b.class.as_str(), b.ascendancy.as_deref()), ("Witch", Some("Occultist")));
        assert!(b.extras.bandit.is_some());
        // Every saved stat, not just the headline ones.
        assert!(b.extras.stats.len() > 20, "{:?}", b.extras.stats.len());
        assert!(b.extras.stats.iter().any(|(l, _)| l == "Strength"));
        assert!(b.extras.config.iter().any(|(l, v)| l == "Enemy chilled" && v == "yes"), "{:?}", b.extras.config);
        assert!(b.extras.config.iter().any(|(l, _)| l == "Endurance charges"));
        // Gear carries its sockets and reads in a sensible order.
        let set = b.item_sets.iter().find(|s| s.active).unwrap();
        assert!(set.slots.iter().any(|(_, i)| i.sockets.is_some()));
        assert!(set.slots.iter().all(|(_, i)| !i.mods.iter().any(|m| m == "Corrupted")));
        assert!(b.trees[0].nodes.len() > 80);
    }

    #[test]
    fn dual_saviour() {
        let b = load("pob_real_dual_saviour_3_13.xml");
        let set = b.item_sets.iter().find(|s| s.active).unwrap();
        let (slot, sword) = &set.slots[0];
        assert_eq!(slot, "Weapon 1");
        assert_eq!((sword.name.as_str(), sword.base.as_str()), ("The Saviour", "Legion Sword"));
        assert_eq!(sword.sockets.as_deref(), Some("R-R-R"));
        assert_eq!(sword.level_req, Some(62));
        assert!(sword.mods.contains(&"45% increased Physical Damage".to_string()), "{:?}", sword.mods);
        // Minion-style gem settings and labelled groups survive.
        assert!(b.skill_groups.iter().any(|g| g.main));
        assert!(b.skill_groups.iter().flat_map(|g| &g.gems).any(|g| g.minion.is_some()));
        // Skills granted by an item are named after it, without Path of Building's item number.
        let granted: Vec<&str> = b.skill_groups.iter().filter_map(|g| g.source.as_deref()).filter(|s| s.contains("Saviour")).collect();
        assert!(!granted.is_empty() && granted.iter().all(|s| *s == "The Saviour"), "{granted:?}");
    }

    #[test]
    fn tree_extras() {
        let xml = r#"<PathOfBuilding><Build level="95" className="Marauder" ascendClassName="Chieftain" bandit="None"/>
            <Items><Item id="7">Rarity: RARE
Storm Shard
Cobalt Jewel
Radius: Medium
Limited to: 1
Implicits: 0
+12% to Fire Resistance
Corrupted</Item></Items>
            <Tree activeSpec="1"><Spec treeVersion="3_25" nodes="1,2" secondaryAscendClassId="2" masteryEffects="{1,9}">
                <Sockets><Socket nodeId="26725" itemId="7"/><Socket nodeId="5" itemId="0"/></Sockets>
                <Overrides><Override nodeId="2" dn="Tattoo of the Ngamahu Firewalker" icon="x">
+6% to Fire Resistance
                </Override></Overrides>
                <Notes><Note nodeId="1">take this first</Note></Notes>
            </Spec></Tree></PathOfBuilding>"#;
        let b = parse_pob_xml(xml).unwrap();
        assert_eq!(b.extras.bandit.as_deref(), Some("Kill all"));
        let t = &b.trees[0];
        assert_eq!(t.jewels.len(), 1);
        let (node, jewel) = &t.jewels[0];
        assert_eq!((*node, jewel.name.as_str(), jewel.corrupted), (26725, "Storm Shard", true));
        assert_eq!(jewel.facts, vec![("Radius".to_string(), "Medium".to_string()), ("Limited to".to_string(), "1".to_string())]);
        assert_eq!(jewel.mods, vec!["+12% to Fire Resistance".to_string()]);
        assert_eq!(t.overrides, vec![(2, "Tattoo of the Ngamahu Firewalker".to_string(), vec!["+6% to Fire Resistance".to_string()])]);
        assert_eq!(t.node_notes, vec![(1, "take this first".to_string())]);
        assert_eq!(t.secondary_ascendancy, Some(2));
        assert_eq!(t.mastery_effects, vec![(1, 9)]);
    }

    #[test]
    fn poe2_skill_and_slot_extras() {
        let xml = r#"<PathOfBuilding2><Build level="80" className="Sorceress" ascendClassName="Stormweaver">
                <PlayerStat stat="Spirit" value="120"/><FullDPSSkill stat="2x Spark" value="250000.4" skillPart="" source=""/>
                <Buffs buffList="Arcane Surge,Archmage" combatList="" curseList="Conductivity"/></Build>
            <Skills activeSkillSet="1"><SkillSet id="1">
                <Skill enabled="true" set1="true" set2="false" source="Item:Some Staff" slot="Weapon 1"><Gem nameSpec="Spark" level="19" quality="20" enabled="true" count="2" corrupted="true" note="^7swap on bosses"/></Skill>
                <Skill enabled="true" removed="true"><Gem nameSpec="Gone" level="1" quality="0" enabled="true"/></Skill>
            </SkillSet></Skills>
            <Items activeItemSet="1"><Item id="1">Rarity: RARE
Doom Shell
Expert Robe
Rune: Iron Rune
Implicits: 0
+80 to maximum Life</Item>
                <ItemSet id="1"><Slot name="Body Armour" itemId="1" note="any ES chest"/><RuneSlot slotName="Body Armour Rune 2" runeName="Desert Rune"/><RuneSlot slotName="Helmet Rune 1" runeName="None"/></ItemSet></Items>
            <Config activeConfigSet="1"><ConfigSet id="1"><Input name="enemyIsBoss" string="Pinnacle"/><CustomModifierBlock title="Default" enabled="true">10% more Damage</CustomModifierBlock></ConfigSet></Config>
            </PathOfBuilding2>"#;
        let b = parse_pob_xml(xml).unwrap();
        assert_eq!(b.skill_groups.len(), 1);
        let g = &b.skill_groups[0];
        assert_eq!((g.source.as_deref(), g.weapon_sets), (Some("Some Staff"), Some((true, false))));
        assert_eq!((g.gems[0].count, g.gems[0].corrupted, g.gems[0].note.as_deref()), (Some(2), true, Some("swap on bosses")));
        let chest = &b.item_sets[0].slots[0].1;
        assert_eq!(chest.runes, vec!["Iron Rune".to_string(), "Desert Rune".to_string()]);
        assert_eq!(chest.note.as_deref(), Some("any ES chest"));
        assert_eq!(b.extras.skill_dps, vec![("2x Spark".to_string(), "250,000".to_string())]);
        assert_eq!(b.extras.buffs, vec!["Arcane Surge".to_string(), "Archmage".to_string(), "Conductivity".to_string()]);
        assert_eq!(b.extras.config, vec![("Enemy is boss".to_string(), "Pinnacle".to_string())]);
        assert_eq!(b.extras.custom_mods, vec!["10% more Damage".to_string()]);
    }

    fn tree_3_13() -> PassiveTree {
        PassiveTree::from_json(Game::Poe1, include_str!("../../../testdata/tree/poe1_3.13.0_clusters_trimmed.json")).unwrap()
    }

    fn titan_tree() -> PassiveTree {
        PassiveTree::from_json(Game::Poe2, include_str!("../../../testdata/tree/poe2_pob_0_5_titan_trimmed.json")).unwrap()
    }

    const TITAN_FILE: &str = include_str!("../../../testdata/builds/titan_warrior.build");

    /// Three real builds whose cluster-jewel passives are saved in Path of Building's old
    /// numbering: every allocated id must land on a passive built for a socketed jewel.
    #[test]
    fn cluster_jewels_are_built_as_path_of_building_does() {
        use crate::tree::{NodeKind, TreeLayout};
        let tree = tree_3_13();
        for (name, graphs, notables) in [
            ("pob_real_cospri_coc_clusters_3_13.xml", 5, 12),
            ("pob_real_perforate_berserker_clusters_3_13.xml", 7, 13),
            ("pob_real_toxic_rain_clusters_3_13.xml", 6, 14),
        ] {
            let build = load(name);
            let spec = build.trees.iter().position(|t| t.active).unwrap();
            let alloc = build.allocation_in(spec, &tree);
            assert!(alloc.legacy_cluster_ids, "{name}");
            let layout = TreeLayout::new(&tree, &alloc);
            assert_eq!(layout.unknown_ids, Vec::<String>::new(), "{name}");
            let built: Vec<_> = layout.clusters.iter().filter(|c| c.problem.is_none()).collect();
            assert_eq!(built.len(), graphs, "{name}");
            assert_eq!(layout.summary.cluster_notables.len(), notables, "{name}");
            for graph in &built {
                // Every notable the jewel names is on its ring, at a distinct place.
                let names: Vec<&str> = graph.nodes.iter().filter_map(|id| layout.node(*id)).filter(|n| n.kind == NodeKind::Notable).map(|n| n.name.as_str()).collect();
                for notable in &graph.notables {
                    assert!(names.contains(&notable.as_str()), "{name}: {notable} missing from socket {}", graph.socket);
                }
                let mut places: Vec<(i64, i64)> = graph.nodes.iter().filter_map(|id| layout.node(*id)).filter(|n| n.kind != NodeKind::Mastery).map(|n| (n.x as i64, n.y as i64)).collect();
                let count = places.len();
                places.sort_unstable();
                places.dedup();
                assert_eq!(places.len(), count, "{name}: two passives of socket {} share a place", graph.socket);
            }
            // Allocated cluster passives are connected to their socket through allocated passives.
            let allocated: HashSet<u32> = layout.nodes.iter().filter(|n| n.allocated).map(|n| n.id).collect();
            for graph in &built {
                let mut reached: HashSet<u32> = HashSet::from([graph.socket]);
                loop {
                    let before = reached.len();
                    for e in layout.edges.iter().filter(|e| e.allocated) {
                        if reached.contains(&e.from_id) || reached.contains(&e.to_id) {
                            reached.insert(e.from_id);
                            reached.insert(e.to_id);
                        }
                    }
                    if reached.len() == before {
                        break;
                    }
                }
                for id in graph.nodes.iter().filter(|id| allocated.contains(id)) {
                    let node = layout.node(*id).unwrap();
                    assert!(node.kind == NodeKind::Mastery || reached.contains(id), "{name}: {} ({id}) is cut off from socket {}", node.name, graph.socket);
                }
            }
            // The point count and the route take the cluster passives in, reached through
            // their socket before the ascendancy.
            assert_eq!(tree.main_points(&alloc), layout.main_points, "{name}");
            let steps = tree.levelling_order(None, &alloc);
            assert_eq!(steps.iter().filter(|s| !s.ascendancy && !s.free).count() as u32, layout.main_points, "{name}");
            let main = steps.iter().take_while(|s| !s.ascendancy).count();
            for notable in &layout.summary.cluster_notables {
                assert!(steps[..main].iter().any(|s| s.id == notable.id), "{name}: {} is not on the route", notable.name);
            }
            // Comparing stages counts what each one spends.
            for pair in build.trees.windows(2).enumerate().map(|(i, _)| (i, i + 1)) {
                let (from, to) = (build.allocation_in(pair.0, &tree), build.allocation_in(pair.1, &tree));
                let diff = tree.diff(&from, &to);
                let (a, b) = (TreeLayout::new(&tree, &from).main_points, TreeLayout::new(&tree, &to).main_points);
                assert_eq!(i64::from(diff.added_points) - i64::from(diff.removed_points), i64::from(b) - i64::from(a), "{name}: stages {pair:?}");
            }
        }
        // An old jewel without Path of Building's skill line, in a nested socket.
        let build = load("pob_real_cospri_coc_clusters_3_13.xml");
        let layout = TreeLayout::new(&tree, &build.allocation_in(0, &tree));
        let dusk = layout.clusters.iter().find(|c| c.jewel == "Dusk Cut").unwrap();
        assert_eq!((dusk.socket, dusk.problem.as_deref(), dusk.small_passive.as_deref()), (29712, None, Some("Curse Effect (Legacy)")));
        let small = layout.node(65552).unwrap();
        assert!(small.allocated && small.generated);
        assert_eq!(small.stats, ["3% increased Effect of your Curses", "+5% to Cold Resistance", "Regenerate 0.1% of Life per Second"]);
        assert!(layout.summary.jewels.iter().any(|j| j.id == 29712 && j.name == "Dusk Cut"));
        // A jewel whose socket the build does not have is explained, not dropped.
        let build = load("pob_real_toxic_rain_clusters_3_13.xml");
        let layout = TreeLayout::new(&tree, &build.allocation_in(2, &tree));
        assert_eq!(layout.clusters.iter().find(|c| c.socket == 46882).unwrap().problem.as_deref(), Some("its socket is not allocated"));
    }

    #[test]
    fn timeless_jewel_edits_are_kept_and_applied_by_seed() {
        let saviour = load("pob_real_dual_saviour_3_13.xml");
        let edits = &saviour.trees[0].timeless_edits;
        assert_eq!(edits.len(), 122);
        let ritual = edits.iter().find(|e| e.node == 11420 && e.seed == 3094).unwrap();
        assert_eq!(ritual.name.as_deref(), Some("Ritual of Flesh"));
        assert_eq!(ritual.icon.as_deref(), Some("Art/2DArt/SkillIcons/passives/VaalNotableDefensive.dds"));
        assert_eq!(ritual.stats, ["8% increased maximum Life", "Regenerate 1% of Life per second"]);
        // The same passive under another jewel.
        assert!(edits.iter().any(|e| e.node == 11420 && e.seed == 160000 && e.name.as_deref() == Some("Eternal Resilience")));
        // No timeless jewel is socketed in that build, so nothing is rewritten.
        assert!(saviour.allocation(0).overrides.is_empty());

        let xml = r#"<PathOfBuilding><Build level="90" className="Marauder" ascendClassName="Berserker"/>
            <Items><Item id="1">
Rarity: UNIQUE
Glorious Vanity
Timeless Jewel
Radius: Large
Implicits: 0
Bathed in the blood of 3094 sacrificed in the name of Xibaqua
Passives in radius are Conquered by the Vaal
Historic
            </Item></Items>
            <Tree activeSpec="1"><Spec treeVersion="3_13" classId="1" ascendClassId="2" nodes="47175,11420,60398,26725">
              <Sockets><Socket nodeId="26725" itemId="1"/></Sockets>
              <EditedNodes>
                <EditedNode editorSeed="3094" icon="Art/x.dds" nodeName="Ritual of Flesh" nodeId="11420">
                  8% increased maximum Life
                  Regenerate 1% of Life per second
                </EditedNode>
                <EditedNode editorSeed="160000" nodeName="Eternal Resilience" nodeId="11420">other</EditedNode>
                <EditedNode editorSeed="3094" nodeName="Life" nodeId="60398">3% increased maximum Life</EditedNode>
              </EditedNodes>
            </Spec></Tree></PathOfBuilding>"#;
        let build = parse_pob_xml(xml).unwrap();
        let alloc = build.allocation(0);
        assert_eq!(alloc.overrides.len(), 2);
        let o = alloc.overrides.iter().find(|o| o.node == 11420).unwrap();
        assert_eq!((o.name.as_str(), o.source.as_str(), o.icon.as_deref()), ("Ritual of Flesh", "Glorious Vanity", Some("Art/x.dds")));
        assert_eq!(o.stats, ["8% increased maximum Life", "Regenerate 1% of Life per second"]);
        let tree = tree_3_13();
        let layout = crate::tree::TreeLayout::new(&tree, &build.allocation_in(0, &tree));
        let node = layout.node(11420).unwrap();
        assert_eq!((node.name.as_str(), node.changed_by.as_deref()), ("Ritual of Flesh", Some("Glorious Vanity")));
        assert_eq!(layout.summary.changed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Life", "Ritual of Flesh"]);
        assert_eq!(layout.node(26725).unwrap().jewel.as_deref(), Some("Glorious Vanity"));
    }

    #[test]
    fn titles_give_level_ranges() {
        let one = |t: &str, g: Game| title_level_range(t, g);
        for (title, game, want) in [
            ("Level 1-12", Game::Poe1, Some((1, Some(12)))),
            ("Lvl 12 to 28", Game::Poe1, Some((12, Some(28)))),
            ("L28-40 Sunder", Game::Poe1, Some((28, Some(40)))),
            ("^7Leveling (1-31)", Game::Poe1, Some((1, Some(31)))),
            ("40-70", Game::Poe2, Some((40, Some(70)))),
            ("Level 30", Game::Poe1, Some((30, None))),
            ("lvl 92 - no Mageblood", Game::Poe1, Some((92, None))),
            ("70+", Game::Poe1, Some((70, None))),
            ("Act 4", Game::Poe1, Some((33, Some(40)))),
            ("Acts 1-3", Game::Poe1, Some((1, Some(32)))),
            ("A10", Game::Poe1, Some((65, Some(67)))),
            ("A1-A3", Game::Poe1, Some((1, Some(32)))),
            ("A1 - A3", Game::Poe1, Some((1, Some(32)))),
            ("Act 2", Game::Poe2, Some((16, Some(30)))),
            ("Act 4", Game::Poe2, Some((45, Some(54)))),
            ("Act 7", Game::Poe2, None),
            ("Interludes", Game::Poe2, Some((55, Some(64)))),
            ("Early Maps", Game::Poe1, Some((68, Some(100)))),
            ("Endgame", Game::Poe2, Some((65, Some(100)))),
            ("Campaign", Game::Poe2, Some((1, Some(64)))),
            ("Default", Game::Poe1, None),
            ("Bossing", Game::Poe1, None),
            ("3.25 Settlers", Game::Poe1, None),
            ("6 Link", Game::Poe1, None),
        ] {
            assert_eq!(one(title, game), want, "{title}");
        }
        // A title that only says where it starts ends where the next one starts.
        assert_eq!(title_level_ranges(&["Level 1", "Level 12", "Default", "Level 38", "Maps"], Game::Poe1), [Some((1, 11)), Some((12, 37)), None, Some((38, 67)), Some((68, 100))]);
    }

    /// Skill sets, item sets and trees titled by level: all of them are exposed, with ranges
    /// on the sets and on their groups, which is what gem reminders read.
    #[test]
    fn every_skill_set_is_exposed_with_its_levels() {
        let xml = r#"<PathOfBuilding2><Build level="70" className="Warrior" ascendClassName="Titan" mainSocketGroup="1"/>
            <Skills activeSkillSet="3">
              <SkillSet id="1" title="Level 1-12"><Skill enabled="true"><Gem nameSpec="Rolling Slam" gemId="Metadata/Items/Gems/SkillGemRollingSlam" level="3" quality="0" enabled="true"/></Skill></SkillSet>
              <SkillSet id="2" title="Act 2"><Skill enabled="true"><Gem nameSpec="Boneshatter" gemId="Metadata/Items/Gems/SkillGemBoneshatter" level="7" quality="0" enabled="true"/></Skill>
                <Skill enabled="true"><Gem nameSpec="Infernal Cry" gemId="Metadata/Items/Gems/SkillGemInfernalCry" level="7" quality="0" enabled="true"/></Skill></SkillSet>
              <SkillSet id="3" title="Maps"><Skill enabled="true"><Gem nameSpec="Earthquake" gemId="Metadata/Items/Gems/SkillGemEarthquake" level="20" quality="20" enabled="true"/></Skill></SkillSet>
            </Skills>
            <Items activeItemSet="2"><Item id="1">
Rarity: UNIQUE
Hrimnor's Hymn
Forge Maul
            </Item>
              <ItemSet id="1" title="Lvl 1 to 30"><Slot name="Weapon 1" itemId="1"/></ItemSet>
              <ItemSet id="2" title="Endgame" useSecondWeaponSet="true"><Slot name="Weapon 1" itemId="1"/><Slot name="Flask 2" itemId="1"/><Slot name="Charm 1" itemId="1"/></ItemSet>
            </Items>
            <Tree activeSpec="2">
              <Spec title="Act 1" treeVersion="0_5" nodes="47175,3936"/>
              <Spec title="Maps" treeVersion="0_5" nodes="47175,3936,43164"/>
            </Tree></PathOfBuilding2>"#;
        let build = parse_pob_xml(xml).unwrap();
        let sets = &build.extras.skill_sets;
        assert_eq!(sets.iter().map(|s| (s.title.as_str(), s.active, s.level_range, s.groups.clone())).collect::<Vec<_>>(), [
            ("Level 1-12", false, Some((1, 12)), vec![0]),
            ("Act 2", false, Some((16, 30)), vec![1, 2]),
            ("Maps", true, Some((65, 100)), vec![3]),
        ]);
        assert_eq!(build.skill_groups.iter().map(|g| (g.label.as_str(), g.level_range)).collect::<Vec<_>>(), [
            ("Rolling Slam", Some((1, 12))),
            ("Boneshatter", Some((16, 30))),
            ("Infernal Cry", Some((16, 30))),
            ("Earthquake", Some((65, 100))),
        ]);
        assert_eq!(build.item_sets.iter().map(|s| (s.level_range, s.use_second_weapon_set)).collect::<Vec<_>>(), [(Some((1, 30)), false), (Some((65, 100)), true)]);
        assert_eq!(build.trees.iter().map(|t| t.level_range).collect::<Vec<_>>(), [Some((1, 15)), Some((65, 100))]);

        // Written to a `.build` file, every set is a level stage.
        let tree = titan_tree();
        let export = to_build_file_with(&build, Some(&tree)).unwrap();
        let v: Value = serde_json::from_str(&export.json).unwrap();
        assert_eq!(v["ascendancy"], "Warrior1");
        assert_eq!(v["skills"].as_array().unwrap().iter().map(|s| (s["id"].as_str().unwrap().rsplit("SkillGem").next().unwrap(), s["level_interval"].clone())).collect::<Vec<_>>(), [
            ("RollingSlam", json!([1, 12])),
            ("Boneshatter", json!([16, 30])),
            ("InfernalCry", json!([16, 30])),
            ("Earthquake", json!([65, 100])),
        ]);
        // The passive both stages have runs from the first stage to the end; the later one from maps.
        assert_eq!(v["passives"], json!([{"id": "melee17", "level_interval": [1, 100]}, {"id": "melee46", "level_interval": [65, 100]}]));
        assert_eq!((export.passives, export.skipped_passives), (2, 0));
        let slots = v["inventory_slots"].as_array().unwrap();
        assert_eq!(slots.iter().map(|s| (s["inventory_id"].as_str().unwrap(), s.get("slot_x").cloned(), s["level_interval"].clone())).collect::<Vec<_>>(), [
            ("Weapon1", None, json!([1, 30])),
            ("Weapon1", None, json!([65, 100])),
            ("Flask1", Some(json!(1)), json!([65, 100])),
            ("Flask1", Some(json!(2)), json!([65, 100])),
        ]);
        assert_eq!(export.assumed.len(), 1);
        assert_eq!(export.omitted, ["gem levels and quality (the format names gems only)"]);

        // Without the tree data the passives cannot be translated, and the export says so.
        let blind = to_build_file(&build).unwrap();
        assert_eq!((blind.passives, blind.skipped_passives), (0, 3));
        assert!(blind.omitted.iter().any(|o| o.starts_with("passive tree (translating node numbers")));
    }

    #[test]
    fn remaining_path_of_building_attributes_are_read() {
        let build = load("pob_real_cospri_coc_clusters_3_13.xml");
        let zealotry = build.skill_groups.iter().flat_map(|g| g.gems.iter()).find(|g| g.name == "Zealotry").unwrap();
        assert_eq!(zealotry.quality_id.as_deref(), Some("Alternate1"));
        assert_eq!(zealotry.skill_id.as_deref(), Some("SpellDamageAura"));
        assert_eq!(zealotry.other, [("enableGlobal2".to_string(), "false".to_string()), ("enableGlobal1".to_string(), "true".to_string())]);
        let hatred = &build.skill_groups[0];
        assert_eq!((hatred.label.as_str(), hatred.main_active_skill, hatred.include_in_full_dps), ("Hatred", Some(3), false));
        assert_eq!(hatred.other, [("mainActiveSkillCalcs".to_string(), "1".to_string())]);
        let spec = &build.trees[0];
        assert_eq!((spec.class_id, spec.ascend_class_id, spec.cluster_hash_format), (Some(2), Some(1), None));
        assert!(spec.url.as_deref().is_some_and(|u| u.starts_with("https://www.pathofexile.com/")));
        let origin = build.extras.origin.as_ref().unwrap();
        assert_eq!(origin.realm.as_deref(), Some("PC"));
        assert_eq!(origin.account_hash.as_deref(), Some("dc7b95d5105da6507bc56287f0ff95348a3c2c5b"));
        assert_eq!(origin.character_hash.as_deref(), Some("fa9c9747161fdbf2a53b12efee46effa591681f6"));
        assert_eq!(build.extras.target_version.as_deref(), Some("3_0"));
        // What has no field of its own is still there.
        let other = |key: &str| build.extras.other.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        assert_eq!(other("Build.viewMode"), Some("TREE"));
        assert!(build.extras.other.iter().any(|(k, _)| k.starts_with("Calcs.")));
        assert!(build.extras.other.iter().any(|(k, _)| k.starts_with("TreeView.")));
        // Items keep their text and Path of Building's id.
        let (_, jewel) = spec.jewels.iter().find(|(_, j)| j.name == "Dusk Cut").unwrap();
        assert_eq!(jewel.pob_id, Some(12));
        assert!(jewel.raw.as_deref().unwrap().starts_with("Rarity: RARE\nDusk Cut\nMedium Cluster Jewel\n"));
        // Items no slot uses are not lost.
        assert_eq!(load("pob_real_dual_saviour_3_13.xml").extras.spare_items.len(), 1);

        // The stage's own class and ascendancy win over the build's.
        let tree = tree_3_13();
        let mut other_class = build.clone();
        other_class.class = "Witch".into();
        other_class.ascendancy = Some("Occultist".into());
        let alloc = other_class.allocation_in(0, &tree);
        assert_eq!((alloc.class.as_deref(), alloc.ascendancy.as_deref()), (Some("Ranger"), Some("Raider")));

        // Path of Building 2: sets of the Configuration tab, placeholders, per-document settings.
        let pob2 = load("pob_poe2.xml");
        assert_eq!(pob2.item_sets.iter().map(|s| s.id).collect::<Vec<_>>(), [Some(1), Some(2)]);
        assert!(pob2.item_sets[1].slots.iter().all(|(_, i)| i.other.contains(&("itemPbURL".to_string(), String::new()))));
        assert!(pob2.extras.other.contains(&("Skills.defaultGemLevel".to_string(), "normalMaximum".to_string())));
        let sets = parse_pob_xml(
            r#"<PathOfBuilding><Build level="1" className="Witch"/><Config activeConfigSet="2">
                <ConfigSet id="1" title="Mapping"><Input name="enemyIsBoss" string="None"/></ConfigSet>
                <ConfigSet id="2" title="Bossing"><Input name="enemyIsBoss" string="Pinnacle"/><Placeholder name="enemyLevel" number="84"/></ConfigSet>
            </Config></PathOfBuilding>"#,
        )
        .unwrap()
        .extras
        .config_sets;
        assert_eq!(sets.iter().map(|s| (s.title.as_str(), s.active, s.inputs.len(), s.placeholders.len())).collect::<Vec<_>>(), [("Mapping", false, 1, 0), ("Bossing", true, 1, 1)]);
        assert_eq!(sets[1].placeholders[0].1, "84");
    }

    /// GGG's own example file against the Path of Building 2 tree.
    #[test]
    fn build_file_passives_resolve_in_the_tree_and_keep_their_order() {
        use crate::tree::TreeLayout;
        let tree = titan_tree();
        let build = parse_build_file(TITAN_FILE).unwrap();
        let alloc = build.planner_allocation(None, Some(&tree));
        assert!(alloc.ordered);
        let layout = TreeLayout::new(&tree, &alloc);
        assert_eq!(layout.unknown_ids, Vec::<String>::new());
        assert_eq!(layout.order.len(), 34);
        assert_eq!((layout.main_points, layout.ascendancy_points), (32, 2));
        // `Warrior1` is the Titan, found through the tree's `internalId`.
        assert_eq!(tree.ascendancy(None, "Warrior1").map(|a| a.name.as_str()), Some("Titan"));
        assert!(layout.summary.ascendancy_notables.iter().any(|n| n.name == "Crushing Impacts"));
        assert_eq!(tree.resolve_node("melee17"), Some(3936));
        assert_eq!(tree.resolve_node("JEWEL_SLOT1956"), Some(26725));
        // The file's order is the order to take the passives in.
        let steps = tree.levelling_order(None, &alloc);
        assert_eq!(steps.iter().map(|s| s.id).collect::<Vec<_>>(), layout.order);
        assert_eq!(steps[5].name, "Brutal");
        assert!(steps.iter().rev().take(2).all(|s| s.ascendancy));
        // "Strength +5 is recommended" on an attribute passive is the attribute to pick.
        assert!(alloc.attributes.contains(&(38323, "Strength".to_string())));
        assert_eq!(layout.node(38323).unwrap().attribute.as_deref(), Some("Strength"));

        // Written back, the passives are the same list in the same order.
        let export = to_build_file_with(&build, Some(&tree)).unwrap();
        assert_eq!(export.passives, 34);
        assert!(export.omitted.is_empty(), "{:?}", export.omitted);
        let ids = |json: &str| -> Vec<String> {
            let v: Value = serde_json::from_str(json).unwrap();
            v["passives"].as_array().unwrap().iter().map(|p| p.as_str().or_else(|| p["id"].as_str()).unwrap().to_string()).collect()
        };
        assert_eq!(ids(&export.json), ids(TITAN_FILE));

        // A file whose passives come in level stages: the stages interleave in the file.
        let staged = parse_build_file(
            r#"{"name":"S","ascendancy":"Warrior1","passives":[{"id":"melee17","level_interval":[1,100]},{"id":"melee25","level_interval":[20,100]},{"id":"melee18","level_interval":[1,100],"weapon_set":1}],
               "inventory_slots":[{"inventory_id":"Flask1","slot_x":1,"slot_y":0,"unique_name":"Olroth's Resolve"}],"future_key":{"a":1}}"#,
        )
        .unwrap();
        assert_eq!(staged.trees.len(), 3);
        assert_eq!(staged.planner_allocation(None, Some(&tree)).nodes, ["melee17", "melee25", "melee18"]);
        assert_eq!(staged.planner_allocation(Some(10), Some(&tree)).nodes, ["melee17", "melee18"]);
        // A passive held only early on is not still to take later.
        let ended = parse_build_file(r#"{"name":"E","passives":[{"id":"melee17","level_interval":[1,10]},{"id":"melee18","level_interval":[1,100]},{"id":"melee25","level_interval":[50,100]}]}"#).unwrap();
        assert_eq!(ended.planner_allocation_from(40, Some(&tree)).nodes, ["melee18", "melee25"]);
        assert_eq!(ended.planner_allocation_from(5, Some(&tree)).nodes, ["melee17", "melee18", "melee25"]);
        assert_eq!(staged.planner_allocation(None, Some(&tree)).weapon_sets, [(tree.resolve_node("melee18").unwrap(), 1)]);
        assert_eq!((staged.item_sets[0].slots[0].1.slot_x, staged.item_sets[0].slots[0].1.slot_y), (Some(1), Some(0)));
        assert_eq!(staged.extras.other, [("build.future_key".to_string(), "{\"a\":1}".to_string())]);
        let again = to_build_file(&staged).unwrap();
        assert_eq!(ids(&again.json), ["melee17", "melee25", "melee18"]);
        let v: Value = serde_json::from_str(&again.json).unwrap();
        assert_eq!(v["inventory_slots"][0], json!({"inventory_id": "Flask1", "slot_x": 1, "slot_y": 0, "unique_name": "Olroth's Resolve"}));
    }

    #[test]
    fn path_of_building_passives_are_written_with_planner_ids() {
        let tree = titan_tree();
        let build = load("pob_poe2.xml");
        let export = to_build_file_with(&build, Some(&tree)).unwrap();
        let v: Value = serde_json::from_str(&export.json).unwrap();
        // The class start is not a passive to take; the rest are written by string id.
        assert_eq!(v["passives"], json!(["crossbow1", "lightning37", "jewel_slot1972"]));
        assert_eq!((export.passives, export.skipped_passives), (3, 0));
        // Deadeye's planner id comes from the tree data.
        assert_eq!(v["ascendancy"], "Ranger1");
        assert!(export.assumed.is_empty());
        assert!(!export.omitted.iter().any(|o| o.contains("passive")), "{:?}", export.omitted);
    }

    #[test]
    fn library_helpers() {
        let xml = include_str!("../../../testdata/builds/pob_real_occultist_vortex_3_13.xml");
        let from_xml = parse_pob_xml(xml).unwrap();
        let code = from_xml.pob_code().unwrap().to_string();
        let mut from_code = parse_pob_code(&code).unwrap();
        // The stored code is the whole document.
        assert_eq!(decode_pob_code(&code).unwrap(), xml.trim());
        assert_eq!(from_code.pob_code(), Some(code.as_str()));
        // The same build under another name and from another place is the same build.
        from_code.name = "My copy".into();
        from_code.link = Some("https://pobb.in/abc".into());
        assert_eq!(from_code.fingerprint(), from_xml.fingerprint());
        assert_eq!(from_xml.fingerprint().len(), 16);
        assert_ne!(load("pob_real_dual_saviour_3_13.xml").fingerprint(), from_xml.fingerprint());
        // An author's change to what is chosen is a new version, whatever part it touches.
        type Change = (&'static str, fn(&mut Build));
        let changes: [Change; 6] = [
            ("notes", |b| b.notes.push_str("\nNew section.")),
            ("a gem's quality variant", |b| b.skill_groups[0].gems[0].quality_id = Some("Alternate1".into())),
            ("a jewel", |b| b.trees[0].jewels.push((26725, BuildItem { name: "Cobalt Jewel".into(), mods: vec!["+12 to maximum Life".into()], ..BuildItem::default() }))),
            ("a tattoo", |b| b.trees[0].overrides.push((1, "Tattoo of the Hinekora Warrior".into(), vec!["+8 to Strength".into()]))),
            ("the configuration", |b| b.extras.config.push(("enemyIsBoss".into(), "Pinnacle".into()))),
            ("a spare item", |b| b.extras.spare_items.push(BuildItem { name: "Spare".into(), ..BuildItem::default() })),
        ];
        for (what, change) in changes {
            let mut changed = from_xml.clone();
            change(&mut changed);
            assert_ne!(changed.fingerprint(), from_xml.fingerprint(), "{what}");
        }
        // Calculated numbers are not the author's choice.
        let mut recalculated = from_xml.clone();
        recalculated.summary.push(("Life".into(), "9,999".into()));
        recalculated.extras.stats.push(("Life".into(), "9999".into()));
        assert_eq!(recalculated.fingerprint(), from_xml.fingerprint());
        // Where to download it again.
        assert_eq!(from_code.refresh_source().unwrap().fetch_url, "https://pobb.in/abc/raw");
        assert!(from_xml.refresh_source().is_none());
        let mut imported = from_xml.clone();
        imported.extras.origin = Some(BuildOrigin { link: Some("https://poe.ninja/pob/abc12".into()), ..BuildOrigin::default() });
        assert_eq!(imported.refresh_source().unwrap().fetch_url, "https://poe.ninja/poe1/pob/raw/abc12");
    }

    #[test]
    fn more_import_sources() {
        let remote = |input: &str| match classify(input).unwrap() {
            BuildInput::Remote(r) => (r.fetch_url, r.page_url, r.format),
            other => panic!("{other:?}"),
        };
        assert_eq!(remote("https://pob.codes/b/AbC_12?x=1").0, "https://api.pob.codes/AbC_12/raw");
        assert_eq!(remote("https://pastebinp.com/Xy12").0, "https://pastebinp.com/raw/Xy12");
        assert_eq!(remote("rentry.co/mybuild"), ("https://rentry.co/paste/mybuild/raw".into(), "https://rentry.co/mybuild".into(), RemoteFormat::PobCode));
        assert_eq!(remote("https://poedb.tw/pob/abc").0, "https://poedb.tw/pob/abc/raw");
        assert_eq!(remote("https://poedb.tw/us/pob/abc").0, "https://poedb.tw/pob/abc/raw");
        assert_eq!(remote("pob://pobbin/abc123").0, "https://pobb.in/abc123/raw");
        assert_eq!(remote("pob:\\\\poeninja\\abc123").0, "https://poe.ninja/poe1/pob/raw/abc123");
        assert!(classify("pob://elsewhere/abc").is_err());
        // poe.ninja character pages, as "Most played" links to them.
        let (fetch, page, format) = remote("https://poe.ninja/poe1/builds/mercenaries/character/Some-1234/Zap%C3%A9r?i=3&search=class%3DSlayer");
        assert_eq!(format, RemoteFormat::NinjaCharacter);
        assert_eq!(fetch, "https://poe.ninja/poe1/api/builds/{version}/character?account=Some-1234&name=Zap%C3%A9r&overview=mercenaries");
        assert_eq!(page, "https://poe.ninja/poe1/builds/mercenaries/character/Some-1234/Zap%C3%A9r");
        assert_eq!(remote("https://poe.ninja/builds/settlers/character/A-1/B").0, "https://poe.ninja/poe1/api/builds/{version}/character?account=A-1&name=B&overview=settlers");
        assert!(remote("https://poe.ninja/poe2/builds/dawn/character/A-1/B").0.starts_with("https://poe.ninja/poe2/api/builds/{version}/character?"));
        assert!(classify("https://poe.ninja/poe1/builds/mercenaries").is_err());
        assert!(classify("https://poe.ninja/poe1/builds/x/character/a/b/c").is_err());
        assert!(classify("https://poe.ninja/poe1/builds/x/character/a&b=1/c").is_err());

        let state = r#"{"economyLeagues":[],"snapshotVersions":[{"url":"mercenaries","type":"exp","name":"Mercenaries","version":"0712-20250801-11111","snapshotName":"mercenaries"},{"url":"settlers","version":"2","name":"Settlers"}]}"#;
        assert_eq!(ninja_snapshot_version(state, "Mercenaries").as_deref(), Some("0712-20250801-11111"));
        assert_eq!(ninja_snapshot_version(state, "nope"), None);

        // The character document carries a Path of Building code.
        let code = load("pob_real_occultist_vortex_3_13.xml").pob_code().unwrap().to_string();
        let body = json!({"account": "Some-1234", "name": "Zapér", "league": "Mercenaries", "pathOfBuildingExport": code}).to_string();
        let build = parse_remote(&RemoteBuild { host: "poe.ninja".into(), fetch_url: fetch, page_url: page.clone(), format }, &body).unwrap();
        assert_eq!((build.name.as_str(), build.author.as_deref(), build.link.as_deref()), ("Zapér", Some("Some-1234"), Some(page.as_str())));
        assert_eq!(build.extras.origin.as_ref().unwrap().league.as_deref(), Some("Mercenaries"));
        assert_eq!(build.ascendancy.as_deref(), Some("Occultist"));
        assert!(parse_ninja_character("{}", None).is_err());
    }

    /// Shaped after what Path of Building's ImportTab.lua reads from the official site.
    #[test]
    fn character_import_from_the_official_site() {
        let list = parse_character_list(r#"[{"name":"Zap","realm":"pc","class":"Juggernaut","classId":1,"ascendancyClass":1,"level":93,"league":"Standard","experience":1}]"#).unwrap();
        assert_eq!(list, [CharacterEntry { name: "Zap".into(), league: "Standard".into(), class: "Juggernaut".into(), level: 93, class_id: Some(1), ascendancy_class: Some(1), realm: Some("pc".into()) }]);
        assert!(parse_character_list(r#"{"error":{"code":6,"message":"Forbidden"}}"#).unwrap_err().to_string().contains("Forbidden"));
        assert!(parse_character("false".parse::<Value>().map(|_| Game::Poe1).unwrap(), Some("false"), None, &[]).is_err());

        let items = json!({
            "character": {"name": "Zap", "league": "Standard", "class": "Juggernaut", "classId": 1, "ascendancyClass": 1, "level": 93},
            "items": [
                {"inventoryId": "BodyArmour", "x": 0, "y": 0, "frameType": 3, "name": "<<set:MS>><<set:M>><<set:S>>Kaom's Heart", "typeLine": "Glorious Plate", "ilvl": 84, "corrupted": true,
                 "properties": [{"name": "Quality", "values": [["+20%", 1]]}, {"name": "Armour", "values": [["1500", 1]]}],
                 "requirements": [{"name": "Level", "values": [["68", 0]]}],
                 "implicitMods": ["+1 to Level of Socketed Gems"], "explicitMods": ["+500 to maximum Life", "Has no Sockets"], "influences": {"shaper": true}},
                {"inventoryId": "Weapon", "x": 0, "y": 0, "frameType": 2, "name": "Doom Bite", "typeLine": "Vaal Axe", "ilvl": 80,
                 "sockets": [{"group": 0, "sColour": "R"}, {"group": 0, "sColour": "R"}, {"group": 1, "sColour": "G"}],
                 "explicitMods": ["Adds 10 to 20 Physical Damage"], "craftedMods": ["10% increased Attack Speed"],
                 "socketedItems": [
                    {"socket": 0, "typeLine": "Cyclone", "support": false, "properties": [{"name": "Level", "values": [["20 (Max)", 0]]}, {"name": "Quality", "values": [["+23%", 1]]}]},
                    {"socket": 1, "typeLine": "Melee Physical Damage Support", "support": true, "properties": [{"name": "Level", "values": [["20", 0]]}]},
                    {"socket": 2, "typeLine": "Leap Slam", "support": false, "properties": [{"name": "Level", "values": [["1", 0]]}]}
                 ]},
                {"inventoryId": "Flask", "x": 2, "y": 0, "frameType": 1, "name": "", "typeLine": "Seething Divine Life Flask", "ilvl": 70},
                {"inventoryId": "MainInventory", "x": 3, "y": 1, "frameType": 0, "name": "", "typeLine": "Scroll of Wisdom", "ilvl": 0}
            ]
        })
        .to_string();
        let passives = json!({
            "hashes": [47175, 31628], "hashes_ex": [65744],
            "mastery_effects": {"12345": 777},
            "skill_overrides": {"31628": {"name": "Tattoo of the Ngamahu Warrior", "stats": ["+1% to maximum Fire Resistance"]}},
            "alternate_ascendancy": 2,
            "jewel_data": {"0": {"type": "JewelStr", "radius": 1500}},
            "items": [{"inventoryId": "PassiveJewels", "x": 1, "frameType": 2, "name": "Soul Cut", "typeLine": "Large Cluster Jewel", "ilvl": 84, "enchantMods": ["Adds 8 Passive Skills"], "explicitMods": ["1 Added Passive Skill is Furious Assault"]}]
        })
        .to_string();
        let build = parse_character(Game::Poe1, Some(&items), Some(&passives), &[26725, 2491]).unwrap();
        assert_eq!((build.name.as_str(), build.class.as_str(), build.level), ("Zap", "Juggernaut", Some(93)));
        assert_eq!(build.extras.origin.as_ref().unwrap().league.as_deref(), Some("Standard"));
        let slots = &build.item_sets[0].slots;
        assert_eq!(slots.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["Weapon 1", "Body Armour", "Flask 3"]);
        let body = &slots[1].1;
        assert_eq!((body.name.as_str(), body.base.as_str(), body.rarity.as_str(), body.unique), ("Kaom's Heart", "Glorious Plate", "Unique", true));
        assert_eq!((body.quality, body.item_level, body.level_req, body.corrupted, body.implicit_count), (Some(20), Some(84), Some(68), true, 1));
        assert_eq!(body.mods, ["+1 to Level of Socketed Gems", "+500 to maximum Life", "Has no Sockets"]);
        assert_eq!(body.influences, ["Shaper"]);
        assert_eq!(body.facts, [("Armour".to_string(), "1500".to_string())]);
        let axe = &slots[0].1;
        assert_eq!(axe.sockets.as_deref(), Some("R-R G"));
        assert_eq!(axe.mods, ["Adds 10 to 20 Physical Damage", "10% increased Attack Speed (crafted)"]);
        // One skill group per group of linked sockets.
        assert_eq!(build.skill_groups.iter().map(|g| (g.label.as_str(), g.slot.as_deref(), g.main, g.gems.len())).collect::<Vec<_>>(), [("Cyclone", Some("Weapon 1"), true, 2), ("Leap Slam", Some("Weapon 1"), false, 1)]);
        let cyclone = &build.skill_groups[0].gems[0];
        assert_eq!((cyclone.level, cyclone.quality, cyclone.support), (Some(20), 23, false));
        assert!(build.skill_groups[0].gems[1].support);
        let spec = &build.trees[0];
        assert_eq!(spec.nodes, ["47175", "31628", "65744"]);
        assert_eq!(spec.cluster_hash_format, Some(2));
        assert_eq!(spec.mastery_effects, [(12345, 777)]);
        assert_eq!(spec.overrides, [(31628, "Tattoo of the Ngamahu Warrior".to_string(), vec!["+1% to maximum Fire Resistance".to_string()])]);
        assert_eq!(spec.secondary_ascendancy, Some(2));
        assert_eq!(spec.jewels.len(), 1);
        assert_eq!((spec.jewels[0].0, spec.jewels[0].1.name.as_str(), spec.jewels[0].1.base.as_str()), (2491, "Soul Cut", "Large Cluster Jewel"));
        assert!(build.extras.other.iter().any(|(k, v)| k == "jewel_data.0" && v.contains("JewelStr")));
        // The game's own numbering of cluster passives is used as it is.
        assert!(!build.allocation(0).legacy_cluster_ids);
        // Without the tree's socket list the jewel is kept, unplaced.
        let unplaced = parse_character(Game::Poe1, None, Some(&passives), &[]).unwrap();
        assert!(unplaced.trees[0].jewels.is_empty());
        assert_eq!(unplaced.extras.spare_items.len(), 1);
    }
}
