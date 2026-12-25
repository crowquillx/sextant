//! Passive skill tree of both games: data model, JSON parsing and the geometry needed to
//! draw an imported build.
//!
//! Three source formats are understood by [`PassiveTree::from_json`]:
//!
//! * **Path of Exile 1**: Grinding Gear Games' export,
//!   `https://github.com/grindinggear/skilltree-export` (`data.json`, `ruthless.json`,
//!   `alternate.json`, `ruthless-alternate.json`; tags `3.10.0` and later). Nodes carry
//!   `out`/`in` id lists, groups are an object keyed by id. Path of Building's node ids
//!   are this file's `skill` ids.
//! * **Path of Exile 2 from 1.0**: Grinding Gear Games' export,
//!   `https://github.com/grindinggear/poe2-skilltree-export` (`data.json`; tag `1.0.0` and
//!   later). Nodes carry `out`/`in` id lists, the centre of each curved connection, and texts
//!   in the game's markup. It is rewritten into the shape of the next one while parsing.
//! * **Path of Exile 2 before 1.0**: Path of Building 2's `src/TreeData/<version>/tree.json`
//!   (`https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2`). Nodes carry
//!   `connections: [{id, orbit}]`, groups are a 1-based array with `null` holes, and the
//!   orbit angles are part of the file.
//!
//! Positions are derived once while parsing: `x = group.x + r * sin(angle)`,
//! `y = group.y - r * cos(angle)`, the formula of Path of Building's
//! `PassiveTreeClass:ProcessNode`. Tree space has `y` growing downwards and angle 0
//! pointing up.
//!
//! [`TreeLayout`] turns a tree plus a set of allocated node ids into plain nodes, lines
//! and arcs that a UI can draw without knowing either format.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;
use std::f64::consts::{PI, TAU};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Game;

/// Version of the reduced JSON written by [`PassiveTree::to_compact_json`]. A cached
/// document with another version is rejected by [`PassiveTree::from_compact_json`].
pub const COMPACT_FORMAT: u32 = 3;

/// Error raised when a passive tree document cannot be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeError(pub String);

impl std::fmt::Display for TreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "passive tree error: {}", self.0)
    }
}

impl std::error::Error for TreeError {}

/// What a node is, which decides how it is drawn and counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeKind {
    /// Small passive of the main tree (PoE2 attribute nodes included).
    Normal,
    /// Notable passive of the main tree.
    Notable,
    /// Keystone.
    Keystone,
    /// PoE1 mastery, or a PoE2 cluster emblem (`isOnlyImage`, cannot be allocated).
    Mastery,
    /// Jewel socket (PoE1 cluster sub-sockets and charm sockets included).
    JewelSocket,
    /// Start node of one or more classes.
    ClassStart,
    /// Start node of an ascendancy or bloodline.
    AscendancyStart,
    /// Small ascendancy passive.
    AscendancyNormal,
    /// Notable ascendancy passive.
    AscendancyNotable,
}

impl NodeKind {
    /// Size class used to draw a node of this kind.
    pub fn radius_class(self) -> RadiusClass {
        match self {
            NodeKind::Normal | NodeKind::AscendancyNormal => RadiusClass::Small,
            NodeKind::Notable | NodeKind::AscendancyNotable => RadiusClass::Notable,
            NodeKind::Keystone => RadiusClass::Keystone,
            NodeKind::Mastery => RadiusClass::Mastery,
            NodeKind::JewelSocket => RadiusClass::Socket,
            NodeKind::ClassStart | NodeKind::AscendancyStart => RadiusClass::Start,
        }
    }
}

/// Size class of a drawn node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RadiusClass {
    /// Small passive.
    Small,
    /// Notable passive.
    Notable,
    /// Keystone.
    Keystone,
    /// Jewel socket.
    Socket,
    /// Mastery or cluster emblem.
    Mastery,
    /// Class or ascendancy start.
    Start,
}

impl RadiusClass {
    /// Approximate radius in tree units, proportioned like the games' node frames
    /// (the smallest orbit has a radius of 82 units).
    pub fn tree_radius(self) -> f32 {
        match self {
            RadiusClass::Small => 26.0,
            RadiusClass::Notable => 38.0,
            RadiusClass::Keystone => 52.0,
            RadiusClass::Socket => 40.0,
            RadiusClass::Mastery => 34.0,
            RadiusClass::Start => 60.0,
        }
    }
}

/// An outgoing connection of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeLink {
    /// Id of the node at the other end.
    #[serde(rename = "i")]
    pub id: u32,
    /// PoE2 only: orbit whose radius the connection is bent along; the sign picks the
    /// side. `0` is the default shape (an arc around the group centre for two nodes on
    /// the same orbit of the same group, otherwise a straight line); a value that is not
    /// a known orbit (`2147483647` in the data) is a straight line.
    #[serde(rename = "o", default, skip_serializing_if = "is_zero")]
    pub orbit: i32,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One selectable effect of a PoE1 mastery, or of a PoE2 passive that offers a choice
/// (`isMultipleChoiceVariant`: Implanted Gems, Lead the Crusade).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryEffect {
    /// Effect id, the second number of Path of Building's `masteryEffects="{node,effect}"`.
    #[serde(rename = "e")]
    pub effect: u32,
    /// Stat lines.
    #[serde(rename = "s")]
    pub stats: Vec<String>,
}

/// PoE2: what a node turns into for one class or ascendancy (`isSwitchable` nodes).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeOption {
    /// Class or ascendancy name the option applies to.
    #[serde(rename = "k")]
    pub key: String,
    /// Replacement name.
    #[serde(rename = "n", default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Replacement stat lines.
    #[serde(rename = "s", default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<String>>,
    /// Ascendancy the node also belongs to (shared Lich / Abyssal Lich nodes).
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    /// Icon of the replacement.
    #[serde(rename = "ic", default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Id the data gives the option (the attribute choices of a PoE2 attribute passive have one).
    #[serde(rename = "i", default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
}

/// Where the passives of a cluster jewel socketed in this node go (`expansionJewel` in the PoE1 export).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpansionJewel {
    /// Largest jewel the socket takes: 0 small, 1 medium, 2 large.
    #[serde(rename = "s")]
    pub size: u8,
    /// Index of the socket among those of its parent.
    #[serde(rename = "i")]
    pub index: u8,
    /// Placeholder node whose group is where the jewel's passives are placed.
    #[serde(rename = "p")]
    pub proxy: u32,
    /// Socket this one hangs off (medium and small sockets inside a larger jewel).
    #[serde(rename = "pa", default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
}

/// Attributes and passive points a PoE1 node grants by itself (`grantedStrength` and the like).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Granted {
    /// Strength.
    #[serde(rename = "s", default, skip_serializing_if = "is_zero_u32")]
    pub strength: u32,
    /// Dexterity.
    #[serde(rename = "d", default, skip_serializing_if = "is_zero_u32")]
    pub dexterity: u32,
    /// Intelligence.
    #[serde(rename = "i", default, skip_serializing_if = "is_zero_u32")]
    pub intelligence: u32,
    /// Passive points (ascendancy nodes that grant points).
    #[serde(rename = "p", default, skip_serializing_if = "is_zero_u32")]
    pub passive_points: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Frame art names of a node (`nodeOverlay` in Path of Building 2's file).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeOverlay {
    /// Frame when allocated.
    #[serde(default)]
    pub alloc: String,
    /// Frame when it can be allocated next.
    #[serde(default)]
    pub path: String,
    /// Frame when not allocated.
    #[serde(default)]
    pub unalloc: String,
}

/// One passive node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    /// Node id (`skill` in both sources), as used by Path of Building's `<Spec nodes="…">`.
    #[serde(rename = "i")]
    pub id: u32,
    /// Display name.
    #[serde(rename = "n")]
    pub name: String,
    /// Stat lines.
    #[serde(rename = "s", default, skip_serializing_if = "Vec::is_empty")]
    pub stats: Vec<String>,
    /// Kind of node.
    #[serde(rename = "k")]
    pub kind: NodeKind,
    /// Ascendancy id the node belongs to (`ascendancyName` in the data).
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    pub ascendancy: Option<String>,
    /// Group id.
    #[serde(rename = "g")]
    pub group: u32,
    /// Orbit within the group (index into [`PassiveTree::orbit_radii`]).
    #[serde(rename = "o")]
    pub orbit: u8,
    /// Position on the orbit.
    #[serde(rename = "oi")]
    pub orbit_index: u16,
    /// Horizontal position in tree units.
    pub x: f32,
    /// Vertical position in tree units (grows downwards).
    pub y: f32,
    /// Outgoing connections as listed by the data.
    #[serde(rename = "c", default, skip_serializing_if = "Vec::is_empty")]
    pub out: Vec<TreeLink>,
    /// Ids of the nodes that list this node in their `out`. Rebuilt on load.
    #[serde(skip)]
    pub incoming: Vec<u32>,
    /// Icon path inside the game files (`Art/2DArt/SkillIcons/…`).
    #[serde(rename = "ic", default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Names of the classes that start here.
    #[serde(rename = "cs", default, skip_serializing_if = "Vec::is_empty")]
    pub class_starts: Vec<String>,
    /// Effects that can be selected on this node: those of a PoE1 mastery, or of a PoE2 passive
    /// that offers a choice.
    #[serde(rename = "me", default, skip_serializing_if = "Vec::is_empty")]
    pub mastery_effects: Vec<MasteryEffect>,
    /// PoE2 per-class / per-ascendancy replacements.
    #[serde(rename = "op", default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<NodeOption>,
    /// PoE2: the node only exists for this ascendancy (`unlockConstraint`).
    #[serde(rename = "ra", default, skip_serializing_if = "Option::is_none")]
    pub requires_ascendancy: Option<String>,
    /// Placeholder that is only drawn when allocated: PoE1 cluster-jewel position
    /// proxies and everything inside a proxy group.
    #[serde(rename = "h", default, skip_serializing_if = "is_false")]
    pub proxy: bool,
    /// Allocating the node costs no passive point (PoE1 multiple-choice options, PoE2
    /// `isFreeAllocate`).
    #[serde(rename = "f", default, skip_serializing_if = "is_false")]
    pub free: bool,
    /// PoE2: the `PassiveSkills` table id (`strength89`), which is what Build Planner `.build` files use.
    #[serde(rename = "si", default, skip_serializing_if = "Option::is_none")]
    pub string_id: Option<String>,
    /// Grey explanatory lines under the stats (`reminderText`).
    #[serde(rename = "rt", default, skip_serializing_if = "Vec::is_empty")]
    pub reminder: Vec<String>,
    /// Flavour text of a keystone, lines joined with `\n`.
    #[serde(rename = "fl", default, skip_serializing_if = "Option::is_none")]
    pub flavour: Option<String>,
    /// PoE1: the node belongs to a bloodline rather than a class ascendancy.
    #[serde(rename = "bl", default, skip_serializing_if = "is_false")]
    pub bloodline: bool,
    /// PoE2: an attribute passive whose attribute the player picks ([`TreeNode::choices`]).
    #[serde(rename = "at", default, skip_serializing_if = "is_false")]
    pub attribute: bool,
    /// PoE1 jewel sockets that take cluster jewels.
    #[serde(rename = "ex", default, skip_serializing_if = "Option::is_none")]
    pub expansion: Option<ExpansionJewel>,
    /// Oils (PoE1) or distilled emotions (PoE2) that anoint this notable.
    #[serde(rename = "rc", default, skip_serializing_if = "Vec::is_empty")]
    pub recipe: Vec<String>,
    /// Attributes and passive points the node grants by itself.
    #[serde(rename = "gr", default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<Granted>,
    /// PoE1 mastery: icon while no connected notable is allocated.
    #[serde(rename = "ii", default, skip_serializing_if = "Option::is_none")]
    pub inactive_icon: Option<String>,
    /// PoE1 mastery: icon once it can be or is selected.
    #[serde(rename = "ai", default, skip_serializing_if = "Option::is_none")]
    pub active_icon: Option<String>,
    /// Large art drawn behind an allocated mastery or keystone.
    #[serde(rename = "ae", default, skip_serializing_if = "Option::is_none")]
    pub active_effect_image: Option<String>,
    /// PoE1: a notable that only exists as an anointment.
    #[serde(rename = "bt", default, skip_serializing_if = "is_false")]
    pub blighted: bool,
    /// The node offers a choice between its `isMultipleChoiceOption` neighbours.
    #[serde(rename = "mc", default, skip_serializing_if = "is_false")]
    pub multiple_choice: bool,
    /// PoE1: which Blightcore layout a placeholder belongs to (`proxyKey`).
    #[serde(rename = "pk", default, skip_serializing_if = "Option::is_none")]
    pub proxy_key: Option<String>,
    /// PoE2 attribute passives: the attributes that can be picked, [`NodeOption::key`] being the attribute name.
    #[serde(rename = "ch", default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<NodeOption>,
    /// PoE2: frame art of this node when it differs from its kind's default.
    #[serde(rename = "ov", default, skip_serializing_if = "Option::is_none")]
    pub overlay: Option<NodeOverlay>,
    /// PoE2: art set of the connections of this node.
    #[serde(rename = "ca", default, skip_serializing_if = "Option::is_none")]
    pub connection_art: Option<String>,
    /// PoE2: socket this one stands in for (`aliasPassiveSocket`).
    #[serde(rename = "as", default, skip_serializing_if = "Option::is_none")]
    pub alias_socket: Option<String>,
    /// PoE2: nodes that must be allocated before this one exists (`unlockConstraint.nodes`).
    #[serde(rename = "rn", default, skip_serializing_if = "Vec::is_empty")]
    pub requires_nodes: Vec<u32>,
    /// Every other flag the data sets on the node, by its key (`isSwitchable`, `applyToArmour`,
    /// `noRadius`, `sinister`, `containJewelSocket`, …).
    #[serde(rename = "fg", default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
}

/// A passive that has no place on the tree: PoE1 cluster-jewel notables and keystones and
/// anointment-only notables. Cluster jewels and anointments refer to these by name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LooseNode {
    /// Node id.
    #[serde(rename = "i")]
    pub id: u32,
    /// Display name.
    #[serde(rename = "n")]
    pub name: String,
    /// Stat lines.
    #[serde(rename = "s", default, skip_serializing_if = "Vec::is_empty")]
    pub stats: Vec<String>,
    /// [`NodeKind::Keystone`], [`NodeKind::Notable`] or [`NodeKind::Normal`].
    #[serde(rename = "k")]
    pub kind: NodeKind,
    /// Icon path inside the game files.
    #[serde(rename = "ic", default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Grey explanatory lines.
    #[serde(rename = "rt", default, skip_serializing_if = "Vec::is_empty")]
    pub reminder: Vec<String>,
    /// Flavour text.
    #[serde(rename = "fl", default, skip_serializing_if = "Option::is_none")]
    pub flavour: Option<String>,
    /// Oils that anoint it.
    #[serde(rename = "rc", default, skip_serializing_if = "Vec::is_empty")]
    pub recipe: Vec<String>,
    /// Only exists as an anointment.
    #[serde(rename = "bt", default, skip_serializing_if = "is_false")]
    pub blighted: bool,
}

impl TreeNode {
    /// Whether the node belongs to an ascendancy or bloodline.
    pub fn is_ascendancy(&self) -> bool {
        self.ascendancy.is_some()
    }
}

/// A group of nodes sharing a centre.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeGroup {
    /// Group id as referenced by [`TreeNode::group`].
    #[serde(rename = "i")]
    pub id: u32,
    /// Centre, horizontal.
    pub x: f32,
    /// Centre, vertical.
    pub y: f32,
    /// PoE1 cluster-jewel placeholder group.
    #[serde(rename = "h", default, skip_serializing_if = "is_false")]
    pub proxy: bool,
}

/// An ascendancy (or PoE1 bloodline / alternate ascendancy).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeAscendancy {
    /// Id used by [`TreeNode::ascendancy`]. Differs from the name for a few PoE1
    /// ascendancies (id `Raider`, name `Warden`).
    pub id: String,
    /// Display name.
    pub name: String,
    /// PoE2: the game's own id (`Warrior1`), which Build Planner `.build` files use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal_id: Option<String>,
    /// Flavour text shown on the ascendancy's background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flavour: Option<String>,
    /// Colour of the flavour text as `rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flavour_colour: Option<String>,
    /// Where the flavour text goes on the background: `[x, y, width, height]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flavour_rect: Option<[f32; 4]>,
    /// Background art as the data describes it (PoE2: image name, section, position and size).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Value>,
}

/// A character class.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TreeClass {
    /// Class name (`Marauder`, `Ranger`).
    pub name: String,
    /// Its ascendancies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ascendancies: Vec<TreeAscendancy>,
    /// Starting `[strength, dexterity, intelligence]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_attributes: Option<[u32; 3]>,
    /// PoE2: the game's number for the class (`integerId`), which differs from its position in the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integer_id: Option<u32>,
    /// Class start art as the data describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Value>,
}

/// Total points a character can have (`points` in the PoE1 export).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreePoints {
    /// Passive points of a level 100 character with every quest reward.
    pub total: u32,
    /// Ascendancy points.
    pub ascendancy: u32,
}

/// A picture placed on the tree (`extraImages`: the class illustrations).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TreeImage {
    /// Horizontal position in tree units.
    pub x: f32,
    /// Vertical position in tree units.
    pub y: f32,
    /// Image path inside the game files.
    pub image: String,
}

/// One sprite sheet: an image and where each icon sits in it.
///
/// The sheets are Grinding Gear Games' art, served from their CDN (PoE1) or beside their tree
/// export (PoE2 from 1.0); see [`SpriteSheet::url`]. Path of Building 2's tree file has
/// [`TextureArray`]s instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpriteSheet {
    /// What the sheet holds: `normalActive`, `notableInactive`, `keystoneActive`, `mastery`,
    /// `frame`, `jewel`, `line`, `ascendancy`, `groupBackground`, `startNode`, …
    #[serde(rename = "c")]
    pub category: String,
    /// Scale the sheet was rendered at, as the data writes it (`0.3835`). The largest is the sharpest.
    #[serde(rename = "z")]
    pub zoom: String,
    /// File as the data names it: a full URL from 3.20 on, a bare file name with a `?hash` before.
    #[serde(rename = "f")]
    pub file: String,
    /// Sheet width in pixels (0 when the data does not say).
    #[serde(default)]
    pub w: u32,
    /// Sheet height in pixels (0 when the data does not say).
    #[serde(default)]
    pub h: u32,
    /// `[x, y, width, height]` of each sprite by name; for skill icons the name is [`TreeNode::icon`].
    #[serde(rename = "s")]
    pub coords: BTreeMap<String, [u32; 4]>,
}

impl SpriteSheet {
    /// URL to download the sheet from. A bare file name is resolved against
    /// `https://web.poecdn.com/image/passive-skill/`, where the official web tree of that era
    /// loaded it from; whether Grinding Gear Games still serve the sheets of old patches was not checked.
    pub fn url(&self) -> String {
        if self.file.starts_with("https://") || self.file.starts_with("http://") {
            self.file.clone()
        } else {
            format!("https://web.poecdn.com/image/passive-skill/{}", self.file.trim_start_matches('/'))
        }
    }

    /// The zoom as a number, for picking the sharpest sheet.
    pub fn zoom_value(&self) -> f32 {
        self.zoom.parse().unwrap_or(0.0)
    }
}

/// Where the sprite of an icon is: a sheet and a rectangle in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteRef<'a> {
    /// The sheet.
    pub sheet: &'a SpriteSheet,
    /// `[x, y, width, height]` in pixels.
    pub rect: [u32; 4],
}

/// PoE2: a stack of same-sized textures in one file of Path of Building 2's `src/TreeData/<version>/`
/// (`ddsCoords`), for example `skills_128_128_BC1.dds.zst`: a zstd-compressed DDS texture array
/// whose name gives the layer size and block compression.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureArray {
    /// File name.
    #[serde(rename = "f")]
    pub file: String,
    /// Layer number (from 1, as the data counts) of each icon or art name.
    #[serde(rename = "l")]
    pub layers: BTreeMap<String, u32>,
}

/// A parsed passive tree with every node position computed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PassiveTree {
    #[serde(rename = "v")]
    format: u32,
    game: Game,
    classes: Vec<TreeClass>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    alternate_ascendancies: Vec<TreeAscendancy>,
    orbit_radii: Vec<f32>,
    skills_per_orbit: Vec<u32>,
    groups: Vec<TreeGroup>,
    nodes: Vec<TreeNode>,
    #[serde(rename = "nm", default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    points: Option<TreePoints>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    jewel_slots: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bounds: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    constants: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    loose: Vec<LooseNode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra_images: Vec<TreeImage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    zoom_levels: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sprites: Vec<SpriteSheet>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    assets: BTreeMap<String, Vec<(String, String)>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    textures: Vec<TextureArray>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    node_overlays: BTreeMap<String, NodeOverlay>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    connection_art: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image_root: Option<String>,
    #[serde(skip)]
    node_index: HashMap<u32, usize>,
    #[serde(skip)]
    group_index: HashMap<u32, usize>,
    #[serde(skip)]
    string_index: HashMap<String, u32>,
}

/// Angles in degrees of the positions on a PoE1 orbit with `nodes_in_orbit` slots.
///
/// Orbits with 16 slots are every 30° plus the four diagonals, as documented in
/// `https://github.com/grindinggear/skilltree-export/blob/3.17.0/README.md`; orbits with
/// 40 slots are every 10° plus the four diagonals; every other orbit is evenly spaced.
/// Both tables are those of `PassiveTreeClass:CalcOrbitAngles` in Path of Building
/// (`src/Classes/PassiveTree.lua`). The 40-slot table was additionally checked against
/// the 3.30.0 data: with it 53 of the 103 connections between a 40-slot orbit and
/// another orbit of the same group are exactly radial and the rest differ by multiples
/// of 5°; with even spacing most are off by 3°.
pub fn orbit_angles_degrees(nodes_in_orbit: u32) -> Vec<f64> {
    const ORBIT_16: [f64; 16] = [0.0, 30.0, 45.0, 60.0, 90.0, 120.0, 135.0, 150.0, 180.0, 210.0, 225.0, 240.0, 270.0, 300.0, 315.0, 330.0];
    const ORBIT_40: [f64; 40] = [
        0.0, 10.0, 20.0, 30.0, 40.0, 45.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0, 120.0, 130.0, 135.0, 140.0, 150.0, 160.0, 170.0, 180.0, 190.0,
        200.0, 210.0, 220.0, 225.0, 230.0, 240.0, 250.0, 260.0, 270.0, 280.0, 290.0, 300.0, 310.0, 315.0, 320.0, 330.0, 340.0, 350.0,
    ];
    match nodes_in_orbit {
        16 => ORBIT_16.to_vec(),
        40 => ORBIT_40.to_vec(),
        n => (0..n).map(|i| 360.0 * f64::from(i) / f64::from(n.max(1))).collect(),
    }
}

fn num_u32(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn num_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn flag(node: &Value, key: &str) -> bool {
    node.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn text(node: &Value, key: &str) -> Option<String> {
    node.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The texts of a list, each without the game's markup.
fn lines(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(plain_text).collect()).unwrap_or_default()
}

fn ascendancies(v: Option<&Value>) -> Vec<TreeAscendancy> {
    let Some(list) = v.and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter_map(|a| {
            let id = text(a, "id").or_else(|| text(a, "name"))?;
            let name = text(a, "name").unwrap_or_else(|| id.clone());
            let rect = a.get("flavourTextRect").and_then(|r| {
                let f = |k: &str| r.get(k).and_then(num_f64).map(|v| v as f32);
                Some([f("x")?, f("y")?, f("width")?, f("height")?])
            });
            Some(TreeAscendancy {
                id,
                name,
                internal_id: text(a, "internalId").filter(|s| !s.is_empty()),
                flavour: text(a, "flavourText").filter(|s| !s.is_empty()),
                flavour_colour: text(a, "flavourTextColour").filter(|s| !s.is_empty()),
                flavour_rect: rect,
                background: a.get("background").filter(|b| b.is_object()).cloned(),
            })
        })
        .collect()
}

fn node_overlay(v: &Value) -> NodeOverlay {
    NodeOverlay { alloc: text(v, "alloc").unwrap_or_default(), path: text(v, "path").unwrap_or_default(), unalloc: text(v, "unalloc").unwrap_or_default() }
}

/// Reads the sprite sheets of either PoE1 layout: `sprites` (3.20 and later: category → zoom →
/// sheet) or `skillSprites` (before: category → one sheet per entry of `imageZoomLevels`).
fn sprite_sheets(doc: &Value) -> Vec<SpriteSheet> {
    let coords = |sheet: &Value| -> BTreeMap<String, [u32; 4]> {
        sheet
            .get("coords")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(name, r)| {
                        let f = |k: &str| r.get(k).and_then(num_f64).map(|v| v.max(0.0) as u32);
                        Some((name.clone(), [f("x")?, f("y")?, f("w")?, f("h")?]))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let sheet = |category: &str, zoom: String, s: &Value| -> Option<SpriteSheet> {
        Some(SpriteSheet {
            category: category.to_string(),
            zoom,
            file: text(s, "filename")?,
            w: s.get("w").and_then(num_u32).unwrap_or(0),
            h: s.get("h").and_then(num_u32).unwrap_or(0),
            coords: coords(s),
        })
    };
    let mut out = Vec::new();
    if let Some(sprites) = doc.get("sprites").and_then(Value::as_object) {
        for (category, by_zoom) in sprites {
            for (zoom, s) in by_zoom.as_object().into_iter().flatten() {
                out.extend(sheet(category, zoom.clone(), s));
            }
        }
    }
    if let Some(sprites) = doc.get("skillSprites").and_then(Value::as_object) {
        let zooms: Vec<String> = doc.get("imageZoomLevels").and_then(Value::as_array).map(|a| a.iter().map(|z| z.to_string()).collect()).unwrap_or_default();
        for (category, list) in sprites {
            for (i, s) in list.as_array().into_iter().flatten().enumerate() {
                out.extend(sheet(category, zooms.get(i).cloned().unwrap_or_else(|| i.to_string()), s));
            }
        }
    }
    out
}

/// Parses the document text. Tags before 3.10 of GGG's export hold a `data.txt` that is
/// JavaScript: `var passiveSkillTreeData = {…};` followed, in some patches, by more script.
fn read_document(json: &str) -> Result<Value, TreeError> {
    let text = json.trim_start_matches('\u{feff}').trim_start();
    if !text.starts_with("var ") {
        return serde_json::from_str(text).map_err(|e| TreeError(format!("not JSON: {e}")));
    }
    let body = text.find('{').map_or(text, |i| &text[i..]);
    match serde_json::Deserializer::from_str(body).into_iter::<Value>().next() {
        Some(Ok(doc)) => Ok(doc),
        Some(Err(e)) => Err(TreeError(format!("not JSON: {e}"))),
        None => Err(TreeError("not JSON: empty document".into())),
    }
}

/// PoE1 classes in the order every tree numbers them, with the ascendancies of the patches
/// (before 3.10) whose `data.txt` does not list them.
const OLD_POE1_CLASSES: &[(&str, &[&str])] = &[
    ("Scion", &["Ascendant"]),
    ("Marauder", &["Juggernaut", "Berserker", "Chieftain"]),
    ("Ranger", &["Raider", "Deadeye", "Pathfinder"]),
    ("Witch", &["Occultist", "Elementalist", "Necromancer"]),
    ("Duelist", &["Slayer", "Gladiator", "Champion"]),
    ("Templar", &["Inquisitor", "Hierophant", "Guardian"]),
    ("Shadow", &["Assassin", "Trickster", "Saboteur"]),
];

/// Rewrites the retired PoE1 format (3.1 to 3.9: nodes keyed `dn`, `sd`, `g`, `o`, `oidx`, `ks`,
/// `not`, `m`, `spc`, `sa`/`da`/`ia`; classes only as `characterData`) into the current one.
/// A current document is returned unchanged.
fn modernise(mut doc: Value) -> Value {
    let old = match doc.get("nodes") {
        Some(Value::Object(map)) => map.values().next().is_some_and(|n| n.get("dn").is_some()),
        Some(Value::Array(list)) => list.first().is_some_and(|n| n.get("dn").is_some()),
        _ => false,
    };
    if !old {
        return doc;
    }
    let list: Vec<Value> = match doc.get_mut("nodes").map(Value::take) {
        Some(Value::Object(map)) => map.into_iter().map(|(_, v)| v).collect(),
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    let mut nodes = serde_json::Map::new();
    for n in list {
        let Some(id) = n.get("id").and_then(num_u32) else { continue };
        let mut out = serde_json::Map::new();
        out.insert("skill".into(), id.into());
        for (old, new) in [
            ("dn", "name"),
            ("sd", "stats"),
            ("icon", "icon"),
            ("g", "group"),
            ("o", "orbit"),
            ("oidx", "orbitIndex"),
            ("out", "out"),
            ("in", "in"),
            ("ks", "isKeystone"),
            ("not", "isNotable"),
            ("m", "isMastery"),
            ("isJewelSocket", "isJewelSocket"),
            ("isMultipleChoice", "isMultipleChoice"),
            ("isMultipleChoiceOption", "isMultipleChoiceOption"),
            ("isAscendancyStart", "isAscendancyStart"),
            ("isBlighted", "isBlighted"),
            ("ascendancyName", "ascendancyName"),
            ("reminderText", "reminderText"),
            ("flavourText", "flavourText"),
            ("sa", "grantedStrength"),
            ("da", "grantedDexterity"),
            ("ia", "grantedIntelligence"),
            ("passivePointsGranted", "grantedPassivePoints"),
        ] {
            if let Some(v) = n.get(old).filter(|v| !v.is_null() && v.as_bool() != Some(false)) {
                out.insert(new.into(), v.clone());
            }
        }
        // `spc` lists the classes that start here.
        if let Some(class) = n.get("spc").and_then(Value::as_array).and_then(|a| a.first()).and_then(num_u32) {
            out.insert("classStartIndex".into(), class.into());
        }
        nodes.insert(id.to_string(), Value::Object(out));
    }
    let characters = doc.get("characterData").cloned().unwrap_or(Value::Null);
    let classes: Vec<Value> = OLD_POE1_CLASSES
        .iter()
        .enumerate()
        .map(|(i, (name, ascendancies))| {
            let mut class = serde_json::Map::new();
            class.insert("name".into(), (*name).into());
            for key in ["base_str", "base_dex", "base_int"] {
                if let Some(v) = characters.get(i.to_string()).and_then(|c| c.get(key)) {
                    class.insert(key.into(), v.clone());
                }
            }
            class.insert("ascendancies".into(), ascendancies.iter().map(|a| serde_json::json!({"id": a, "name": a})).collect());
            Value::Object(class)
        })
        .collect();
    if let Some(root) = doc.as_object_mut() {
        root.insert("nodes".into(), Value::Object(nodes));
        if !root.contains_key("classes") {
            root.insert("classes".into(), Value::Array(classes));
        }
    }
    doc
}

/// Radius of each orbit in GGG's PoE2 export, which does not state them: the distance from every
/// node of the 1.0.0 file to its group, to within its rounding.
const POE2_EXPORT_RADII: [f64; 10] = [0.0, 82.0, 164.0, 334.0, 488.0, 657.0, 839.0, 250.0, 1076.0, 1320.0];
/// Positions on each of those orbits, evenly spaced (checked against the same file).
const POE2_EXPORT_SLOTS: [u32; 10] = [1, 12, 24, 24, 72, 72, 72, 24, 72, 144];

/// Whether a document is GGG's PoE2 export: coordinates on every node and no orbit constants.
fn is_poe2_export(doc: &Value) -> bool {
    doc.get("constants").is_none()
        && doc.get("classes").is_some_and(Value::is_array)
        && doc.get("nodes").and_then(Value::as_object).is_some_and(|nodes| nodes.values().any(|n| n.get("x").is_some() && n.get("y").is_some()))
}

/// Plain text out of the export's markup: `[Key|Shown]` links and `<underline>{…}` spans.
pub(crate) fn plain_text(text: &str) -> String {
    crate::build::strip_markup(&crate::modref::strip_markup(text))
}

/// Stat lines without markup, one entry per line (the export joins some with a line break).
fn plain_lines(v: Option<&Value>) -> Value {
    lines(v).iter().flat_map(|s| s.lines()).map(Value::from).collect()
}

/// Connections of one node of the export, as Path of Building 2 writes them (see [`TreeLink::orbit`]).
/// `out` lists every neighbour; `connections` describes those that are not drawn the default way:
/// with a centre they bend around it, without one they are straight.
fn export_links(nodes: &serde_json::Map<String, Value>, node: &Value) -> Value {
    let at = |n: &Value, x: &str, y: &str| Some([n.get(x).and_then(num_f64)?, n.get(y).and_then(num_f64)?]);
    let shapes = node.get("connections").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let orbit = |to: u32| -> i32 {
        let Some(shape) = shapes.iter().find(|c| c.get("to").and_then(num_u32) == Some(to)) else { return 0 };
        let bend = || {
            let (a, b, centre) = (at(node, "x", "y")?, at(nodes.get(&to.to_string())?, "x", "y")?, at(shape, "orbitX", "orbitY")?);
            // The file numbers these radii differently from the node orbits, so the number is found by size.
            let radius = (a[0] - centre[0]).hypot(a[1] - centre[1]);
            let index = POE2_EXPORT_RADII.iter().position(|r| *r > 0.0 && (r - radius).abs() < 2.0)?;
            let side = (b[1] - a[1]) * (centre[0] - a[0]) - (b[0] - a[0]) * (centre[1] - a[1]);
            let index = i32::try_from(index).ok()?;
            Some(if side < 0.0 { -index } else { index })
        };
        bend().unwrap_or(i32::MAX)
    };
    let out = node.get("out").and_then(Value::as_array).into_iter().flatten().filter_map(num_u32);
    out.map(|id| serde_json::json!({"id": id, "orbit": orbit(id)})).collect()
}

/// Rewrites GGG's PoE2 export (1.0 and later) into the shape of Path of Building 2's file, so
/// that builds read the same on either: ascendancies are known by their display names, what a
/// passive turns into for a class is listed on the passive, and texts are plain.
fn from_poe2_export(mut doc: Value) -> Value {
    let Some(nodes) = doc.get_mut("nodes").map(Value::take).and_then(|n| match n {
        Value::Object(map) => Some(map),
        _ => None,
    }) else {
        return doc;
    };
    let overrides = doc.get("skillOverrides").cloned().unwrap_or(Value::Null);
    let override_of = |id: &Value| num_u32(id).and_then(|id| overrides.get(id.to_string()));
    let source_classes = doc.get("classes").and_then(Value::as_array).cloned().unwrap_or_default();
    let class_names: Vec<String> = source_classes.iter().map(|c| text(c, "name").unwrap_or_default()).collect();

    // Ascendancies that are not released yet are in the file without a name.
    let mut ascendancy_names: HashMap<String, String> = HashMap::new();
    let mut classes: Vec<Value> = Vec::new();
    // What each passive turns into: `(passive, class or ascendancy, option)`.
    let mut options: HashMap<String, serde_json::Map<String, Value>> = HashMap::new();
    let switch = |owner: &Value| -> Vec<(String, Value)> {
        let pairs = owner.get("overridePairs").and_then(Value::as_object);
        pairs.into_iter().flatten().filter_map(|(from, to)| Some((from.clone(), override_of(to)?.clone()))).collect()
    };
    let option = |o: &Value, ascendancy: Option<&str>| {
        let mut out = serde_json::json!({"id": o.get("skill"), "name": text(o, "name").map(|n| plain_text(&n)), "icon": o.get("icon"), "stats": plain_lines(o.get("stats"))});
        if let Some(a) = ascendancy {
            out["ascendancyName"] = a.into();
        }
        out
    };
    for (i, class) in source_classes.iter().enumerate() {
        for (from, to) in switch(class) {
            options.entry(from).or_default().insert(class_names[i].clone(), option(&to, None));
        }
        let mut listed: Vec<Value> = Vec::new();
        for a in class.get("ascendancies").and_then(Value::as_array).into_iter().flatten() {
            let (Some(id), Some(name)) = (text(a, "id"), text(a, "name").filter(|n| !n.is_empty())) else { continue };
            let mut entry = a.clone();
            entry["id"] = name.as_str().into();
            entry["internalId"] = id.as_str().into();
            listed.push(entry);
            // An ascendancy drawn on another's passives (Abyssal Lich on Lich's) has none of its own.
            let pairs = switch(a);
            if let Some(host) = pairs.first().and_then(|(from, _)| nodes.get(from)).and_then(|n| text(n, "ascendancyId")).filter(|host| *host != id) {
                for (key, n) in nodes.iter().filter(|(_, n)| text(n, "ascendancyId").as_deref() == Some(&host)) {
                    let mut shared = serde_json::json!({"ascendancyName": name});
                    if flag(n, "isAscendancyStart") {
                        shared["name"] = name.as_str().into();
                    }
                    options.entry(key.clone()).or_default().insert(name.clone(), shared);
                }
            }
            for (from, to) in pairs {
                options.entry(from).or_default().insert(name.clone(), option(&to, Some(&name)));
            }
            ascendancy_names.insert(id, name);
        }
        let Some(mut out) = class.as_object().cloned().map(Value::Object) else { continue };
        out["integerId"] = i.into();
        out["ascendancies"] = listed.into();
        classes.push(out);
    }

    let attribute = |id: &str| overrides.as_object().into_iter().flatten().map(|(_, o)| o).find(|o| text(o, "id").is_some_and(|i| i.trim_end_matches('_') == id));
    let attributes: Vec<Value> = ["strength", "dexterity", "intelligence"].iter().filter_map(|a| Some(option(attribute(&format!("generic_attribute_{a}"))?, None))).collect();
    let mut rewritten = serde_json::Map::new();
    for (key, n) in &nodes {
        let Some(source) = n.as_object().filter(|_| key != "root") else { continue };
        let ascendancy = match text(n, "ascendancyId") {
            Some(id) => match ascendancy_names.get(&id) {
                Some(name) => Some(name.clone()),
                None => continue,
            },
            None => None,
        };
        let mut out = source.clone();
        for used in ["id", "x", "y", "in", "out", "ascendancyId", "isGenericAttribute", "isFree", "classStartIndex", "variantEffects", "grantedSkill", "keystonesInRadius"] {
            out.remove(used);
        }
        let mut set = |name: &str, value: Value| out.insert(name.to_string(), value);
        set("stringId", n.get("id").cloned().unwrap_or(Value::Null));
        set("connections", export_links(&nodes, n));
        set("stats", plain_lines(n.get("stats")));
        set("flavourText", plain_lines(n.get("flavourText")));
        set("name", plain_text(&text(n, "name").unwrap_or_default()).into());
        if flag(n, "isFree") {
            set("isFreeAllocate", true.into());
        }
        if let Some(starts) = n.get("classStartIndex").and_then(Value::as_array) {
            set("classesStart", starts.iter().filter_map(num_u32).filter_map(|i| class_names.get(i as usize).cloned()).collect());
        }
        if let Some(effects) = n.get("variantEffects").and_then(Value::as_array) {
            set("masteryEffects", effects.iter().map(|e| serde_json::json!({"effect": e.get("effect"), "stats": plain_lines(e.get("stats"))})).collect());
        }
        if let Some(name) = n.get("unlockConstraint").and_then(|u| text(u, "ascendancy")).and_then(|id| ascendancy_names.get(&id)) {
            let mut constraint = n["unlockConstraint"].clone();
            constraint["ascendancy"] = name.as_str().into();
            set("unlockConstraint", constraint);
        }
        if let Some(name) = &ascendancy {
            set("ascendancyName", name.as_str().into());
            // The start still carries its early-development name ("Necromancer" for Lich).
            if flag(n, "isAscendancyStart") {
                set("name", name.as_str().into());
            }
        }
        if flag(n, "isGenericAttribute") {
            set("isAttribute", true.into());
            set("options", attributes.clone().into());
        } else if let Some(options) = options.remove(key) {
            set("options", options.into());
        }
        rewritten.insert(key.clone(), Value::Object(out));
    }
    if let Some(root) = doc.as_object_mut() {
        root.insert("nodes".into(), rewritten.into());
        root.insert("classes".into(), classes.into());
        root.insert("constants".into(), serde_json::json!({"orbitRadii": POE2_EXPORT_RADII, "skillsPerOrbit": POE2_EXPORT_SLOTS}));
    }
    doc
}

impl PassiveTree {
    /// Parses a tree document in any of the source formats (see the module documentation).
    ///
    /// Nodes without a group (PoE1 cluster-jewel and anointment-only passives) are
    /// dropped: they have no position. Connections to nodes that are not in the file
    /// are ignored.
    pub fn from_json(game: Game, json: &str) -> Result<Self, TreeError> {
        let mut doc = modernise(read_document(json)?);
        if game == Game::Poe2 && is_poe2_export(&doc) {
            doc = from_poe2_export(doc);
        }
        let nodes_doc = doc.get("nodes").and_then(Value::as_object).ok_or_else(|| TreeError("no `nodes` object (unsupported tree format)".into()))?;
        let constants = doc.get("constants").ok_or_else(|| TreeError("no `constants` object (unsupported tree format)".into()))?;
        let orbit_radii: Vec<f64> = constants.get("orbitRadii").and_then(Value::as_array).map(|a| a.iter().filter_map(num_f64).collect()).unwrap_or_default();
        let skills_per_orbit: Vec<u32> =
            constants.get("skillsPerOrbit").and_then(Value::as_array).map(|a| a.iter().filter_map(num_u32).collect()).unwrap_or_default();
        if orbit_radii.is_empty() || orbit_radii.len() != skills_per_orbit.len() {
            return Err(TreeError("missing or inconsistent `orbitRadii` / `skillsPerOrbit`".into()));
        }
        // Path of Building 2 ships the angles (radians); the PoE1 export leaves them to the reader.
        let angles: Vec<Vec<f64>> = match constants.get("orbitAnglesByOrbit").and_then(Value::as_array) {
            Some(orbits) => orbits.iter().map(|o| o.as_array().map(|a| a.iter().filter_map(num_f64).collect()).unwrap_or_default()).collect(),
            None => skills_per_orbit.iter().map(|n| orbit_angles_degrees(*n).into_iter().map(f64::to_radians).collect()).collect(),
        };

        let mut groups: Vec<TreeGroup> = Vec::new();
        let mut push_group = |id: u32, g: &Value| {
            if let (Some(x), Some(y)) = (g.get("x").and_then(num_f64), g.get("y").and_then(num_f64)) {
                groups.push(TreeGroup { id, x: x as f32, y: y as f32, proxy: flag(g, "isProxy") });
            }
        };
        match doc.get("groups") {
            Some(Value::Object(map)) => {
                for (key, g) in map {
                    if let Ok(id) = key.parse() {
                        push_group(id, g);
                    }
                }
            }
            // Lua-style array: element `i` is group `i + 1`, removed groups are `null`.
            Some(Value::Array(list)) => {
                for (i, g) in list.iter().enumerate() {
                    if let Ok(id) = u32::try_from(i + 1) {
                        push_group(id, g);
                    }
                }
            }
            _ => return Err(TreeError("no `groups` (unsupported tree format)".into())),
        }
        groups.sort_by_key(|g| g.id);
        let group_at: HashMap<u32, TreeGroup> = groups.iter().map(|g| (g.id, *g)).collect();

        let classes: Vec<TreeClass> = doc
            .get("classes")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|c| {
                        let base = |k: &str| c.get(k).and_then(num_u32);
                        TreeClass {
                            name: text(c, "name").unwrap_or_default(),
                            ascendancies: ascendancies(c.get("ascendancies")),
                            base_attributes: (|| Some([base("base_str")?, base("base_dex")?, base("base_int")?]))(),
                            integer_id: base("integerId"),
                            background: c.get("background").filter(|b| b.is_object()).cloned(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut nodes = Vec::with_capacity(nodes_doc.len());
        let mut loose: Vec<LooseNode> = Vec::new();
        for (key, n) in nodes_doc {
            let Some(id) = n.get("skill").and_then(num_u32).or_else(|| key.parse().ok()) else { continue };
            let flavour = match n.get("flavourText") {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                Some(list @ Value::Array(_)) => Some(lines(Some(list)).join("\n")).filter(|s| !s.is_empty()),
                _ => None,
            };
            let Some(group) = n.get("group").and_then(num_u32).and_then(|g| group_at.get(&g)) else {
                // No place on the tree: cluster-jewel and anointment-only passives. The synthetic root has no name.
                if let Some(name) = text(n, "name").filter(|s| !s.is_empty()) {
                    loose.push(LooseNode {
                        id,
                        name,
                        stats: lines(n.get("stats")),
                        kind: if flag(n, "isKeystone") {
                            NodeKind::Keystone
                        } else if flag(n, "isNotable") {
                            NodeKind::Notable
                        } else {
                            NodeKind::Normal
                        },
                        icon: text(n, "icon").filter(|s| !s.is_empty()),
                        reminder: lines(n.get("reminderText")),
                        flavour,
                        recipe: lines(n.get("recipe")),
                        blighted: flag(n, "isBlighted"),
                    });
                }
                continue;
            };
            let orbit = n.get("orbit").and_then(num_u32).unwrap_or(0) as usize;
            let orbit_index = n.get("orbitIndex").and_then(num_u32).unwrap_or(0) as usize;
            let radius = *orbit_radii.get(orbit).ok_or_else(|| TreeError(format!("node {id}: orbit {orbit} has no radius")))?;
            let angle = match angles.get(orbit).and_then(|a| a.get(orbit_index)) {
                Some(a) => *a,
                None if radius == 0.0 => 0.0,
                None => return Err(TreeError(format!("node {id}: orbit {orbit} has no position {orbit_index}"))),
            };
            let x = f64::from(group.x) + radius * angle.sin();
            let y = f64::from(group.y) - radius * angle.cos();

            let ascendancy = text(n, "ascendancyName");
            let mut class_starts = lines(n.get("classesStart"));
            if let Some(class) = n.get("classStartIndex").and_then(num_u32).and_then(|i| classes.get(i as usize)) {
                class_starts.push(class.name.clone());
            }
            let kind = if n.get("classStartIndex").is_some() || n.get("classesStart").is_some() {
                NodeKind::ClassStart
            } else if flag(n, "isAscendancyStart") {
                NodeKind::AscendancyStart
            } else if flag(n, "isMastery") || flag(n, "isOnlyImage") {
                NodeKind::Mastery
            } else if flag(n, "isJewelSocket") {
                NodeKind::JewelSocket
            } else if flag(n, "isKeystone") {
                NodeKind::Keystone
            } else {
                match (flag(n, "isNotable"), ascendancy.is_some()) {
                    (true, true) => NodeKind::AscendancyNotable,
                    (false, true) => NodeKind::AscendancyNormal,
                    (true, false) => NodeKind::Notable,
                    (false, false) => NodeKind::Normal,
                }
            };

            let mut out: Vec<TreeLink> = Vec::new();
            if let Some(list) = n.get("out").and_then(Value::as_array) {
                out.extend(list.iter().filter_map(num_u32).map(|id| TreeLink { id, orbit: 0 }));
            }
            if let Some(list) = n.get("connections").and_then(Value::as_array) {
                for c in list {
                    if let Some(to) = c.get("id").and_then(num_u32) {
                        let orbit = c.get("orbit").and_then(Value::as_i64).and_then(|o| i32::try_from(o).ok()).unwrap_or(0);
                        out.push(TreeLink { id: to, orbit });
                    }
                }
            }
            out.retain(|l| l.id != id);

            let mastery_effects = n
                .get("masteryEffects")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|e| Some(MasteryEffect { effect: e.get("effect").and_then(num_u32)?, stats: lines(e.get("stats")) }))
                        .collect()
                })
                .unwrap_or_default();
            // Only the keyed form is a class/ascendancy switch; the list form on PoE2
            // attribute nodes is the Strength/Dexterity/Intelligence choice.
            let option = |key: String, o: &Value| NodeOption {
                key,
                name: text(o, "name"),
                stats: o.get("stats").map(|s| lines(Some(s))),
                ascendancy: text(o, "ascendancyName"),
                icon: text(o, "icon").filter(|s| !s.is_empty()),
                id: o.get("id").and_then(num_u32),
            };
            let options = n.get("options").and_then(Value::as_object).map(|map| map.iter().map(|(key, o)| option(key.clone(), o)).collect()).unwrap_or_default();
            let choices = n
                .get("options")
                .and_then(Value::as_array)
                .map(|list| list.iter().map(|o| option(text(o, "name").unwrap_or_default(), o)).collect())
                .unwrap_or_default();
            let granted = Granted {
                strength: n.get("grantedStrength").and_then(num_u32).unwrap_or(0),
                dexterity: n.get("grantedDexterity").and_then(num_u32).unwrap_or(0),
                intelligence: n.get("grantedIntelligence").and_then(num_u32).unwrap_or(0),
                passive_points: n.get("grantedPassivePoints").and_then(num_u32).unwrap_or(0),
            };
            let expansion = n.get("expansionJewel").and_then(|e| {
                Some(ExpansionJewel {
                    size: u8::try_from(e.get("size").and_then(num_u32)?).ok()?,
                    index: u8::try_from(e.get("index").and_then(num_u32)?).ok()?,
                    proxy: e.get("proxy").and_then(num_u32)?,
                    parent: e.get("parent").and_then(num_u32),
                })
            });
            let overlay = n.get("nodeOverlay").filter(|o| o.is_object()).map(node_overlay);
            // Flags with a field of their own, or that decide the kind.
            const KNOWN_FLAGS: &[&str] = &[
                "isNotable", "isKeystone", "isMastery", "isOnlyImage", "isJewelSocket", "isAscendancyStart", "isProxy", "isMultipleChoiceOption",
                "isFreeAllocate", "isBloodline", "isAttribute", "isBlighted", "isMultipleChoice",
            ];
            let flags: Vec<String> = n
                .as_object()
                .map(|o| o.iter().filter(|(k, v)| v.as_bool() == Some(true) && !KNOWN_FLAGS.contains(&k.as_str())).map(|(k, _)| k.clone()).collect())
                .unwrap_or_default();

            nodes.push(TreeNode {
                id,
                name: text(n, "name").unwrap_or_default(),
                stats: lines(n.get("stats")),
                kind,
                ascendancy,
                group: group.id,
                orbit: u8::try_from(orbit).map_err(|_| TreeError(format!("node {id}: orbit out of range")))?,
                orbit_index: u16::try_from(orbit_index).map_err(|_| TreeError(format!("node {id}: orbit index out of range")))?,
                x: x as f32,
                y: y as f32,
                out,
                incoming: Vec::new(),
                icon: text(n, "icon").filter(|s| !s.is_empty()),
                class_starts,
                mastery_effects,
                options,
                requires_ascendancy: n.get("unlockConstraint").and_then(|u| text(u, "ascendancy")),
                proxy: flag(n, "isProxy") || group.proxy,
                free: flag(n, "isMultipleChoiceOption") || flag(n, "isFreeAllocate"),
                string_id: text(n, "stringId").filter(|s| !s.is_empty()),
                reminder: lines(n.get("reminderText")),
                flavour,
                bloodline: flag(n, "isBloodline"),
                attribute: flag(n, "isAttribute"),
                expansion,
                recipe: lines(n.get("recipe")),
                granted: (granted != Granted::default()).then_some(granted),
                inactive_icon: text(n, "inactiveIcon").filter(|s| !s.is_empty()),
                active_icon: text(n, "activeIcon").filter(|s| !s.is_empty()),
                active_effect_image: text(n, "activeEffectImage").filter(|s| !s.is_empty()),
                blighted: flag(n, "isBlighted"),
                multiple_choice: flag(n, "isMultipleChoice"),
                proxy_key: text(n, "proxyKey").filter(|s| !s.is_empty()),
                choices,
                overlay,
                connection_art: text(n, "connectionArt").filter(|s| !s.is_empty()),
                alias_socket: text(n, "aliasPassiveSocket").filter(|s| !s.is_empty()),
                requires_nodes: n
                    .get("unlockConstraint")
                    .and_then(|u| u.get("nodes"))
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(num_u32).collect())
                    .unwrap_or_default(),
                flags,
            });
        }
        loose.sort_by_key(|n| n.id);
        if nodes.is_empty() {
            return Err(TreeError("the tree has no positioned nodes".into()));
        }
        nodes.sort_by_key(|n| n.id);
        nodes.dedup_by_key(|n| n.id);
        let known: HashSet<u32> = nodes.iter().map(|n| n.id).collect();
        for node in &mut nodes {
            node.out.retain(|l| known.contains(&l.id));
        }
        let used: HashSet<u32> = nodes.iter().map(|n| n.group).collect();
        groups.retain(|g| used.contains(&g.id));

        let mut tree = PassiveTree {
            format: COMPACT_FORMAT,
            game,
            classes,
            alternate_ascendancies: ascendancies(doc.get("alternate_ascendancies")),
            orbit_radii: orbit_radii.iter().map(|r| *r as f32).collect(),
            skills_per_orbit,
            groups,
            nodes,
            name: text(&doc, "tree").filter(|s| !s.is_empty()),
            points: doc.get("points").and_then(|p| {
                Some(TreePoints { total: p.get("totalPoints").and_then(num_u32)?, ascendancy: p.get("ascendancyPoints").and_then(num_u32).unwrap_or(0) })
            }),
            jewel_slots: doc.get("jewelSlots").and_then(Value::as_array).map(|a| a.iter().filter_map(num_u32).collect()).unwrap_or_default(),
            bounds: (|| {
                let f = |k: &str| doc.get(k).and_then(num_f64).map(|v| v as f32);
                Some([f("min_x")?, f("min_y")?, f("max_x")?, f("max_y")?])
            })(),
            constants: constants
                .as_object()
                .map(|o| o.iter().filter(|(k, _)| !matches!(k.as_str(), "orbitRadii" | "skillsPerOrbit" | "orbitAnglesByOrbit")).map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
            loose,
            extra_images: doc
                .get("extraImages")
                .and_then(Value::as_object)
                .map(|o| {
                    o.values()
                        .filter_map(|i| Some(TreeImage { x: i.get("x").and_then(num_f64)? as f32, y: i.get("y").and_then(num_f64)? as f32, image: text(i, "image")? }))
                        .collect()
                })
                .unwrap_or_default(),
            zoom_levels: doc.get("imageZoomLevels").and_then(Value::as_array).map(|a| a.iter().filter_map(num_f64).map(|v| v as f32).collect()).unwrap_or_default(),
            sprites: sprite_sheets(&doc),
            assets: doc
                .get("assets")
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .map(|(name, files)| {
                            let list = match files {
                                Value::Object(by_zoom) => by_zoom.iter().filter_map(|(z, f)| Some((z.clone(), f.as_str()?.to_string()))).collect(),
                                Value::Array(list) => list.iter().enumerate().filter_map(|(i, f)| Some((i.to_string(), f.as_str()?.to_string()))).collect(),
                                _ => Vec::new(),
                            };
                            (name.clone(), list)
                        })
                        .collect()
                })
                .unwrap_or_default(),
            textures: doc
                .get("ddsCoords")
                .and_then(Value::as_object)
                .map(|o| {
                    o.iter()
                        .map(|(file, layers)| TextureArray {
                            file: file.clone(),
                            layers: layers.as_object().map(|l| l.iter().filter_map(|(k, v)| Some((k.clone(), num_u32(v)?))).collect()).unwrap_or_default(),
                        })
                        .collect()
                })
                .unwrap_or_default(),
            node_overlays: doc.get("nodeOverlay").and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), node_overlay(v))).collect()).unwrap_or_default(),
            connection_art: doc
                .get("connectionArt")
                .and_then(Value::as_object)
                .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
                .unwrap_or_default(),
            image_root: text(&doc, "imageRoot").filter(|s| !s.is_empty()),
            node_index: HashMap::new(),
            group_index: HashMap::new(),
            string_index: HashMap::new(),
        };
        tree.reindex();
        Ok(tree)
    }

    /// Reduced JSON holding only what this module needs: 0.9 MB for the 6.7 MB PoE1
    /// 3.30.0 export, 1.2 MB for Path of Building 2's 2.1 MB `0_5` tree. Read it back with [`PassiveTree::from_compact_json`].
    pub fn to_compact_json(&self) -> String {
        // Serialising plain structs of strings and numbers cannot fail.
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Reads the output of [`PassiveTree::to_compact_json`]. Fails when the document was
    /// written by another [`COMPACT_FORMAT`], so a stale cache is simply rebuilt.
    pub fn from_compact_json(json: &str) -> Result<Self, TreeError> {
        let mut tree: PassiveTree = serde_json::from_str(json).map_err(|e| TreeError(format!("compact tree: {e}")))?;
        if tree.format != COMPACT_FORMAT {
            return Err(TreeError(format!("compact tree format {} (expected {COMPACT_FORMAT})", tree.format)));
        }
        if tree.nodes.is_empty() {
            return Err(TreeError("compact tree has no nodes".into()));
        }
        tree.nodes.sort_by_key(|n| n.id);
        tree.reindex();
        Ok(tree)
    }

    fn reindex(&mut self) {
        self.node_index = self.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        self.group_index = self.groups.iter().enumerate().map(|(i, g)| (g.id, i)).collect();
        self.string_index = self.nodes.iter().filter_map(|n| Some((n.string_id.as_ref()?.to_ascii_lowercase(), n.id))).collect();
        let mut incoming: HashMap<u32, Vec<u32>> = HashMap::new();
        for node in &self.nodes {
            for link in &node.out {
                incoming.entry(link.id).or_default().push(node.id);
            }
        }
        for node in &mut self.nodes {
            node.incoming = incoming.remove(&node.id).unwrap_or_default();
        }
    }

    /// Game the tree belongs to.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Every positioned node, sorted by id.
    pub fn nodes(&self) -> &[TreeNode] {
        &self.nodes
    }

    /// Node with the given id.
    pub fn node(&self, id: u32) -> Option<&TreeNode> {
        self.node_index.get(&id).map(|i| &self.nodes[*i])
    }

    /// Groups that hold at least one node, sorted by id.
    pub fn groups(&self) -> &[TreeGroup] {
        &self.groups
    }

    /// Group with the given id.
    pub fn group(&self, id: u32) -> Option<&TreeGroup> {
        self.group_index.get(&id).map(|i| &self.groups[*i])
    }

    /// Classes in the order of the data.
    pub fn classes(&self) -> &[TreeClass] {
        &self.classes
    }

    /// PoE1 bloodlines and alternate ascendancies (`alternate_ascendancies` in the export).
    pub fn alternate_ascendancies(&self) -> &[TreeAscendancy] {
        &self.alternate_ascendancies
    }

    /// Radius of each orbit in tree units (`constants.orbitRadii`).
    pub fn orbit_radii(&self) -> &[f32] {
        &self.orbit_radii
    }

    /// Number of positions on each orbit (`constants.skillsPerOrbit`).
    pub fn skills_per_orbit(&self) -> &[u32] {
        &self.skills_per_orbit
    }

    /// Name of the tree variant as the data states it (`Default`, `Ruthless`, `Alternate`).
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Passive and ascendancy points a finished character has, when the data says (PoE1 from 3.19).
    pub fn points(&self) -> Option<TreePoints> {
        self.points
    }

    /// Jewel socket node ids in the order the game numbers them (`jewelSlots`): the `x` of a
    /// jewel in the character API's `get-passive-skills` is an index into this list.
    pub fn jewel_slots(&self) -> &[u32] {
        &self.jewel_slots
    }

    /// Extent of the tree as the data states it: `[min_x, min_y, max_x, max_y]`.
    pub fn stated_bounds(&self) -> Option<[f32; 4]> {
        self.bounds
    }

    /// Every entry of `constants` other than the orbit tables, as the data has it
    /// (`classes`, `characterAttributes`, `PSSCentreInnerRadius`).
    pub fn constants(&self) -> &BTreeMap<String, Value> {
        &self.constants
    }

    /// `constants.characterAttributes`: attribute name to the game's number for it.
    pub fn character_attributes(&self) -> Vec<(String, u32)> {
        let map = self.constants.get("characterAttributes").and_then(Value::as_object);
        let mut out: Vec<(String, u32)> = map.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), num_u32(v)?))).collect();
        out.sort_by_key(|(_, n)| *n);
        out
    }

    /// `constants.classes`: attribute archetype (`StrDexClass`) to class number.
    pub fn class_archetypes(&self) -> Vec<(String, u32)> {
        let map = self.constants.get("classes").and_then(Value::as_object);
        let mut out: Vec<(String, u32)> = map.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), num_u32(v)?))).collect();
        out.sort_by_key(|(_, n)| *n);
        out
    }

    /// Radius of the empty disc at the centre of the tree (`constants.PSSCentreInnerRadius`).
    pub fn centre_inner_radius(&self) -> Option<f32> {
        self.constants.get("PSSCentreInnerRadius").and_then(num_f64).map(|v| v as f32)
    }

    /// Passives without a place on the tree (cluster-jewel notables and keystones,
    /// anointment-only notables), sorted by id.
    pub fn loose_nodes(&self) -> &[LooseNode] {
        &self.loose
    }

    /// The placeless passive called `name` (any case).
    pub fn loose_node(&self, name: &str) -> Option<&LooseNode> {
        self.loose.iter().find(|n| n.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Class illustrations placed on the tree (`extraImages`).
    pub fn extra_images(&self) -> &[TreeImage] {
        &self.extra_images
    }

    /// Scales the sprite sheets come in (`imageZoomLevels`).
    pub fn zoom_levels(&self) -> &[f32] {
        &self.zoom_levels
    }

    /// Adds the sprite sheets of one atlas of GGG's PoE2 export: `json` is its index
    /// (`assets/skills.json`) and `image` the address of the picture it describes.
    pub fn add_sprite_atlas(&mut self, json: &str, image: &str) -> Result<(), TreeError> {
        let doc: Value = serde_json::from_str(json).map_err(|e| TreeError(format!("sprite atlas: {e}")))?;
        let frames = doc.get("frames").and_then(Value::as_object).ok_or_else(|| TreeError("sprite atlas: no `frames`".into()))?;
        let meta = doc.get("meta").unwrap_or(&Value::Null);
        let side = |k: &str| meta.get("size").and_then(|s| s.get(k)).and_then(num_u32).unwrap_or(0);
        let mut sheets: BTreeMap<&str, BTreeMap<String, [u32; 4]>> = BTreeMap::new();
        for (name, frame) in frames {
            // `normalActive:Art/2DArt/SkillIcons/…`
            let (Some((category, icon)), Some(rect)) = (name.split_once(':'), frame.get("frame")) else { continue };
            let f = |k: &str| rect.get(k).and_then(num_u32);
            if let (Some(x), Some(y), Some(w), Some(h)) = (f("x"), f("y"), f("w"), f("h")) {
                sheets.entry(category).or_default().insert(icon.to_string(), [x, y, w, h]);
            }
        }
        if sheets.is_empty() {
            return Err(TreeError("sprite atlas: it names no sprites".into()));
        }
        let zoom = text(meta, "scale").unwrap_or_else(|| "1".into());
        self.sprites.extend(sheets.into_iter().map(|(category, coords)| SpriteSheet {
            category: category.to_string(),
            zoom: zoom.clone(),
            file: image.to_string(),
            w: side("w"),
            h: side("h"),
            coords,
        }));
        Ok(())
    }

    /// Every sprite sheet of the data, all categories and zoom levels: PoE1, and PoE2 from 1.0.
    pub fn sprite_sheets(&self) -> &[SpriteSheet] {
        &self.sprites
    }

    /// The sprite called `name` in the sharpest sheet of `category`. For a node's icon use
    /// [`PassiveTree::node_sprite`].
    pub fn sprite(&self, category: &str, name: &str) -> Option<SpriteRef<'_>> {
        self.sprites
            .iter()
            .filter(|s| s.category == category)
            .filter_map(|s| Some(SpriteRef { sheet: s, rect: *s.coords.get(name)? }))
            .max_by(|a, b| a.sheet.zoom_value().total_cmp(&b.sheet.zoom_value()))
    }

    /// Sheet category holding the icons of nodes of `kind` (`notableActive`, `keystoneInactive`, …).
    /// Masteries use `mastery` / `masteryInactive` with [`TreeNode::inactive_icon`]; sockets, class
    /// starts and ascendancy starts have frames (category `frame`, `jewel`, `startNode`, `ascendancy`) and no icon.
    pub fn sprite_category(kind: NodeKind, allocated: bool) -> Option<&'static str> {
        Some(match (kind, allocated) {
            (NodeKind::Normal | NodeKind::AscendancyNormal, true) => "normalActive",
            (NodeKind::Normal | NodeKind::AscendancyNormal, false) => "normalInactive",
            (NodeKind::Notable | NodeKind::AscendancyNotable, true) => "notableActive",
            (NodeKind::Notable | NodeKind::AscendancyNotable, false) => "notableInactive",
            (NodeKind::Keystone, true) => "keystoneActive",
            (NodeKind::Keystone, false) => "keystoneInactive",
            (NodeKind::Mastery, true) => "masteryActiveSelected",
            (NodeKind::Mastery, false) => "masteryInactive",
            _ => return None,
        })
    }

    /// Where to find the icon of `icon` (a [`TreeNode::icon`], [`DrawNode::icon`] or
    /// [`LooseNode::icon`]) for a node of `kind`, in the sharpest sheet. Trees before 3.16 keep
    /// mastery art in the single category `mastery`, which is tried as a fallback.
    pub fn node_sprite(&self, icon: &str, kind: NodeKind, allocated: bool) -> Option<SpriteRef<'_>> {
        let category = Self::sprite_category(kind, allocated)?;
        self.sprite(category, icon).or_else(|| (kind == NodeKind::Mastery).then(|| self.sprite("mastery", icon)).flatten())
    }

    /// Named frame and line art with one file per zoom level (`assets`): `(zoom or index, file)`.
    /// Present in PoE1 trees before 3.20 and in Path of Building 2's file.
    pub fn assets(&self) -> &BTreeMap<String, Vec<(String, String)>> {
        &self.assets
    }

    /// PoE2: the texture arrays of Path of Building 2's file (`ddsCoords`).
    pub fn texture_arrays(&self) -> &[TextureArray] {
        &self.textures
    }

    /// PoE2: texture array and layer (counted from 1) of an icon or art name. Icons exist in an
    /// active (`skills_…`) and a greyed (`skills-disabled_…`) array; `disabled` picks which.
    pub fn texture(&self, name: &str, disabled: bool) -> Option<(&TextureArray, u32)> {
        self.textures
            .iter()
            .filter(|t| !t.file.starts_with("skills") || t.file.starts_with("skills-disabled") == disabled)
            .find_map(|t| Some((t, *t.layers.get(name)?)))
    }

    /// PoE2: default frame art per node type (`Normal`, `Notable`, `Keystone`, `Socket`).
    pub fn node_overlays(&self) -> &BTreeMap<String, NodeOverlay> {
        &self.node_overlays
    }

    /// PoE2: connection art set per kind of tree (`default`, `ascendancy`).
    pub fn connection_art(&self) -> &BTreeMap<String, String> {
        &self.connection_art
    }

    /// PoE1 before 3.10: path prefix of the images (`imageRoot`).
    pub fn image_root(&self) -> Option<&str> {
        self.image_root.as_deref()
    }

    /// Node id for what a build lists as an allocated passive: a number (Path of Building) or a
    /// PoE2 `PassiveSkills` id such as `strength89` (Build Planner `.build` files), in any case.
    /// A number is returned even when the tree has no such node (cluster-jewel passives are made at run time).
    pub fn resolve_node(&self, raw: &str) -> Option<u32> {
        let raw = raw.trim();
        raw.parse::<u32>().ok().or_else(|| self.string_index.get(&raw.to_ascii_lowercase()).copied())
    }

    /// The node with the given PoE2 `PassiveSkills` id.
    pub fn node_by_string_id(&self, string_id: &str) -> Option<&TreeNode> {
        self.string_index.get(&string_id.trim().to_ascii_lowercase()).and_then(|id| self.node(*id))
    }

    /// The ascendancy record for an id, display name or PoE2 internal id (`Warrior1`); see
    /// [`PassiveTree::resolve_ascendancy`] for how `class` is used.
    pub fn ascendancy(&self, class: Option<&str>, name: &str) -> Option<&TreeAscendancy> {
        let id = self.resolve_ascendancy(class, name)?.to_string();
        self.classes.iter().flat_map(|c| c.ascendancies.iter()).chain(self.alternate_ascendancies.iter()).find(|a| a.id == id)
    }

    /// The class an ascendancy (id, name or internal id) belongs to.
    pub fn class_of_ascendancy(&self, name: &str) -> Option<&TreeClass> {
        let id = self.resolve_ascendancy(None, name)?;
        self.classes.iter().find(|c| c.ascendancies.iter().any(|a| a.id == id))
    }

    /// Stat lines of one effect of a node that offers several ([`TreeNode::mastery_effects`]), for
    /// Path of Building's `masteryEffects="{node,effect},…"`.
    pub fn mastery_effect_text(&self, node: u32, effect: u32) -> Option<&[String]> {
        self.node(node)?.mastery_effects.iter().find(|e| e.effect == effect).map(|e| e.stats.as_slice())
    }

    /// The PoE2 passive that offers `effect` as one of its choices.
    fn variant_parent(&self, effect: u32) -> Option<u32> {
        if self.game != Game::Poe2 || self.node_index.contains_key(&effect) {
            return None;
        }
        self.nodes.iter().find(|n| n.mastery_effects.iter().any(|e| e.effect == effect)).map(|n| n.id)
    }

    /// Id (as used by [`TreeNode::ascendancy`]) of the ascendancy called `name`, which
    /// may be an id or a display name in any case. The ascendancies of `class` are
    /// searched first because PoE1 reuses names: the Ranger ascendancy with id `Raider`
    /// is displayed as `Warden`, while id `Warden` is an alternate ascendancy.
    pub fn resolve_ascendancy(&self, class: Option<&str>, name: &str) -> Option<&str> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let is = |a: &&TreeAscendancy| {
            a.id.eq_ignore_ascii_case(name) || a.name.eq_ignore_ascii_case(name) || a.internal_id.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(name))
        };
        let of_class = class.and_then(|c| self.classes.iter().find(|k| k.name.eq_ignore_ascii_case(c.trim())));
        if let Some(found) = of_class.and_then(|c| c.ascendancies.iter().find(is)) {
            return Some(&found.id);
        }
        let all = || self.classes.iter().flat_map(|c| c.ascendancies.iter()).chain(self.alternate_ascendancies.iter());
        if let Some(found) = all()
            .find(|a| a.id.eq_ignore_ascii_case(name))
            .or_else(|| all().find(|a| a.name.eq_ignore_ascii_case(name)))
            .or_else(|| all().find(|a| a.internal_id.as_deref().is_some_and(|i| i.eq_ignore_ascii_case(name))))
        {
            return Some(&found.id);
        }
        // Not declared (PoB2 lists only released ascendancies): accept a name the nodes use.
        self.nodes.iter().filter_map(|n| n.ascendancy.as_deref()).find(|a| a.eq_ignore_ascii_case(name))
    }
}

/// Parses Path of Building's `masteryEffects` attribute, `{node,effect},{node,effect}`.
/// Malformed pairs are skipped.
pub fn parse_mastery_effects(attr: &str) -> Vec<(u32, u32)> {
    attr.split('}')
        .filter_map(|part| {
            let pair = part.trim_start_matches([',', ' ', '{']);
            let (node, effect) = pair.split_once(',')?;
            Some((node.trim().parse().ok()?, effect.trim().parse().ok()?))
        })
        .collect()
}

/// What a build has allocated; the input of [`TreeLayout::new`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Allocation {
    /// Allocated node ids as written in Path of Building's `<Spec nodes="1,2,3">`.
    pub nodes: Vec<String>,
    /// Class name (`Marauder`). Decides which class start is drawn.
    pub class: Option<String>,
    /// Ascendancy id or display name. Decides which ascendancy subtree is drawn.
    pub ascendancy: Option<String>,
    /// PoE1 bloodline / alternate ascendancy drawn in addition.
    pub secondary_ascendancy: Option<String>,
    /// What was chosen on passives that offer several effects, as `(node, effect)`: PoE1 masteries
    /// (see [`parse_mastery_effects`]) and PoE2 options.
    pub mastery_effects: Vec<(u32, u32)>,
    /// What PoE2 attribute passives were set to, as `(node, "Strength")`.
    pub attributes: Vec<(u32, String)>,
    /// PoE2 passives bound to a weapon set as `(node, set)`.
    pub weapon_sets: Vec<(u32, u32)>,
    /// `nodes` is in the order the passives are meant to be taken (Build Planner `.build` files).
    /// Path of Building sorts its list by id, so for those builds this is `false`.
    pub ordered: bool,
    /// Passives that read differently in this build: tattoos and timeless-jewel conquests.
    /// A later entry for the same node wins.
    pub overrides: Vec<NodeOverride>,
    /// Jewels socketed in the tree. Cluster jewels among them get their passives built.
    pub jewels: Vec<SocketedJewel>,
    /// The cluster-jewel passive ids in `nodes` use Path of Building's numbering from before
    /// `clusterHashFormatVersion="2"` and are translated the way Path of Building does on load.
    pub legacy_cluster_ids: bool,
    /// Allocated cluster-jewel passives as the game's character API describes them
    /// (`jewel_data[..].subgraph`), which numbers them differently from Path of Building.
    pub imported_cluster: Vec<ImportedClusterNode>,
}

/// Passive points spent in the main tree.
///
/// PoE2: a weapon set point buys one passive in every weapon set, so of the passives bound to a
/// set only the set that has the most of them costs points. Path of Building 2 counts the same
/// way (`EstimatePlayerProgress`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PointsSpent {
    /// Passives held whichever weapon set is in use.
    pub shared: u32,
    /// Passives bound to a weapon set, by set.
    pub weapon_sets: BTreeMap<u32, u32>,
}

impl PointsSpent {
    /// Counts one more passive; `set` is the weapon set it is bound to.
    pub fn add(&mut self, set: Option<u32>) {
        match set {
            Some(set) => *self.weapon_sets.entry(set).or_default() += 1,
            None => self.shared += 1,
        }
    }

    /// The points a character must have earned to hold these passives.
    pub fn total(&self) -> u32 {
        self.shared + self.weapon_sets.values().copied().max().unwrap_or(0)
    }
}

/// A passive whose name and stats a build replaces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeOverride {
    /// Node id.
    pub node: u32,
    /// New name.
    pub name: String,
    /// New stat lines.
    pub stats: Vec<String>,
    /// New icon, when the source gives one.
    pub icon: Option<String>,
    /// What changed it, for display: `Tattoo`, `Glorious Vanity (seed 3094)`.
    pub source: String,
}

/// A jewel socketed in the tree, as [`Allocation::jewels`] wants it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocketedJewel {
    /// Socket node id.
    pub socket: u32,
    /// Jewel name.
    pub name: String,
    /// Base type (`Large Cluster Jewel`).
    pub base: String,
    /// Every text line of the jewel: modifiers, enchantments and, from Path of Building, the
    /// `Cluster Jewel Skill: …` / `Cluster Jewel Node Count: …` lines. Trailing ` (crafted)` and
    /// ` (enchant)` marks are ignored.
    pub lines: Vec<String>,
}

/// One allocated cluster-jewel passive from the character API.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportedClusterNode {
    /// `proxy` of the subgraph group the passive is in.
    pub proxy: u32,
    /// Its `orbitIndex`.
    pub orbit_index: u32,
    /// Whether it is a keystone (a jewel that adds a keystone has only that node).
    pub keystone: bool,
}

impl Allocation {
    /// An allocation of the given node ids with no class or ascendancy.
    pub fn new<I, S>(nodes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self { nodes: nodes.into_iter().map(|s| s.as_ref().to_string()).collect(), ..Self::default() }
    }

    /// Sets the class name.
    pub fn class(mut self, class: &str) -> Self {
        self.class = Some(class.to_string());
        self
    }

    /// Sets the ascendancy (id or display name).
    pub fn ascendancy(mut self, ascendancy: &str) -> Self {
        self.ascendancy = Some(ascendancy.to_string());
        self
    }

    /// Sets the PoE1 bloodline / alternate ascendancy.
    pub fn secondary_ascendancy(mut self, ascendancy: &str) -> Self {
        self.secondary_ascendancy = Some(ascendancy.to_string());
        self
    }

    /// Sets the PoE1 mastery selections.
    pub fn mastery_effects(mut self, effects: Vec<(u32, u32)>) -> Self {
        self.mastery_effects = effects;
        self
    }

    /// The PoE2 weapon set `node` is bound to; `None` when it is held with every set.
    pub fn weapon_set_of(&self, node: u32) -> Option<u32> {
        self.weapon_sets.iter().find(|(id, _)| *id == node).map(|(_, set)| *set)
    }
}

/// A node ready to be drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawNode {
    /// Node id.
    pub id: u32,
    /// Horizontal position in tree units.
    pub x: f32,
    /// Vertical position in tree units (grows downwards).
    pub y: f32,
    /// Size class.
    pub radius_class: RadiusClass,
    /// Exact kind, for callers that want finer styling than the size class.
    pub kind: NodeKind,
    /// Whether the build has allocated the node.
    pub allocated: bool,
    /// Display name.
    pub name: String,
    /// Stat lines. For an allocated PoE1 mastery with a known selection these are the
    /// lines of the selected effect.
    pub stats: Vec<String>,
    /// Whether the node belongs to an ascendancy or bloodline.
    pub ascendancy: bool,
    /// The attribute a PoE2 build chose for this attribute passive.
    pub attribute: Option<String>,
    /// The PoE2 weapon set this passive is bound to.
    pub weapon_set: Option<u32>,
    /// An allocated PoE1 mastery whose chosen effect is what `stats` shows.
    pub mastery_chosen: bool,
    /// Icon path inside the game files, after any override; see [`PassiveTree::node_sprite`].
    pub icon: Option<String>,
    /// Grey explanatory lines (`reminderText`).
    pub reminder: Vec<String>,
    /// Flavour text of a keystone.
    pub flavour: Option<String>,
    /// What replaced the passive's name and stats in this build ([`NodeOverride::source`]).
    pub changed_by: Option<String>,
    /// A cluster-jewel passive built from the jewel in its socket rather than read from the tree.
    pub generated: bool,
    /// Name of the jewel socketed here.
    pub jewel: Option<String>,
}

/// One entry of a [`TreeSummary`] list or a [`TreeDiff`].
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryEntry {
    /// Node id, for focusing the viewer on it ([`TreeLayout::node`]).
    pub id: u32,
    /// Name as the build has it.
    pub name: String,
    /// Stat lines as the build has them (the chosen effect for a mastery, the modifiers for a jewel).
    pub stats: Vec<String>,
    /// Kind of node.
    pub kind: NodeKind,
    /// Position in tree units.
    pub x: f32,
    /// Position in tree units.
    pub y: f32,
}

/// What a build has allocated, by kind, each list sorted by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeSummary {
    /// Keystones (cluster-jewel keystones included).
    pub keystones: Vec<SummaryEntry>,
    /// Main-tree notables.
    pub notables: Vec<SummaryEntry>,
    /// Ascendancy and bloodline notables.
    pub ascendancy_notables: Vec<SummaryEntry>,
    /// PoE1 masteries with the effect chosen for each (no stats when the build does not say).
    pub masteries: Vec<SummaryEntry>,
    /// Notables granted by cluster jewels.
    pub cluster_notables: Vec<SummaryEntry>,
    /// Jewels in allocated sockets: the entry is the socket, its name the jewel's.
    pub jewels: Vec<SummaryEntry>,
    /// Passives changed by a tattoo or a timeless jewel.
    pub changed: Vec<SummaryEntry>,
}

/// The passives one cluster jewel adds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClusterGraph {
    /// Socket the jewel is in.
    pub socket: u32,
    /// Jewel name.
    pub jewel: String,
    /// Ids of the passives built for it ([`DrawNode::generated`]); empty when `problem` is set.
    pub nodes: Vec<u32>,
    /// Its notables, in the order of the jewel's text.
    pub notables: Vec<String>,
    /// The keystone it adds instead of a ring of passives.
    pub keystone: Option<String>,
    /// Name of its small passives.
    pub small_passive: Option<String>,
    /// Why no passives were built: the socket is not allocated, the jewel does not fit, a notable is unknown.
    pub problem: Option<String>,
}

/// A circular arc in tree space.
///
/// The arc runs from `start_angle` to `end_angle` with the angle increasing, never more
/// than half a turn (`start_angle < end_angle <= start_angle + π`). A point at angle `a`
/// is `centre + radius * (cos a, sin a)`, with `y` growing downwards as everywhere in
/// tree space, so increasing angles turn clockwise on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcSpec {
    /// Centre of the circle.
    pub centre: [f32; 2],
    /// Radius of the circle.
    pub radius: f32,
    /// Angle of one end, in radians, within `(-π, π]`.
    pub start_angle: f32,
    /// Angle of the other end, in radians.
    pub end_angle: f32,
}

impl ArcSpec {
    /// The arc as a polyline of `segments + 1` points from `start_angle` to `end_angle`.
    pub fn points(&self, segments: usize) -> Vec<[f32; 2]> {
        let segments = segments.max(1);
        (0..=segments)
            .map(|i| {
                let a = self.start_angle + (self.end_angle - self.start_angle) * (i as f32 / segments as f32);
                [self.centre[0] + self.radius * a.cos(), self.centre[1] + self.radius * a.sin()]
            })
            .collect()
    }
}

/// A connection ready to be drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawEdge {
    /// Position of one node.
    pub from: [f32; 2],
    /// Position of the other node.
    pub to: [f32; 2],
    /// Set when the connection is curved; its ends are `from` and `to` in either order.
    /// `None` is a straight line.
    pub arc: Option<ArcSpec>,
    /// Whether both ends are allocated.
    pub allocated: bool,
    /// Id of the node at `from`.
    pub from_id: u32,
    /// Id of the node at `to`.
    pub to_id: u32,
}

/// Axis-aligned bounding box in tree units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Smallest `[x, y]`.
    pub min: [f32; 2],
    /// Largest `[x, y]`.
    pub max: [f32; 2],
}

impl Bounds {
    fn of<'a>(nodes: impl Iterator<Item = &'a DrawNode>) -> Option<Bounds> {
        let mut bounds: Option<Bounds> = None;
        for n in nodes {
            let r = n.radius_class.tree_radius();
            let b = bounds.get_or_insert(Bounds { min: [n.x - r, n.y - r], max: [n.x + r, n.y + r] });
            b.min = [b.min[0].min(n.x - r), b.min[1].min(n.y - r)];
            b.max = [b.max[0].max(n.x + r), b.max[1].max(n.y + r)];
        }
        bounds
    }

    /// Width of the box.
    pub fn width(&self) -> f32 {
        self.max[0] - self.min[0]
    }

    /// Height of the box.
    pub fn height(&self) -> f32 {
        self.max[1] - self.min[1]
    }

    /// Centre of the box.
    pub fn centre(&self) -> [f32; 2] {
        [(self.min[0] + self.max[0]) / 2.0, (self.min[1] + self.max[1]) / 2.0]
    }
}

/// Everything needed to draw one build's passive tree.
///
/// **Visibility.** Nodes of ascendancies other than the chosen ones are left out, as are
/// the start nodes of other classes, PoE2 nodes locked to another ascendancy and PoE1
/// cluster-jewel placeholders, except those a Putrid Seed turns into passives. Anything the
/// build has allocated is always kept, and an ascendancy with allocated nodes is shown even
/// when it was not named.
///
/// **Ascendancy position.** Both data sources place every ascendancy subtree at fixed
/// coordinates outside the main tree (where Path of Building and the official web tree
/// draw them), so the subtree is drawn where the data says; nothing is laid out by hand.
/// It is far from the class start, hence [`TreeLayout::allocated_main_bounds`] for an
/// initial zoom that ignores it.
///
/// **Edges.** Following `PassiveTree.lua` of Path of Building 1 and 2, a connection is
/// not drawn when either end is a class start or a mastery / cluster emblem, when the
/// two ends belong to different ascendancies (which covers class start → ascendancy
/// start), when either end is a cluster-jewel placeholder nothing has grown on, or when the
/// data says so (`hideConnection`).
#[derive(Clone, Debug, PartialEq)]
pub struct TreeLayout {
    /// Visible nodes, sorted by id.
    pub nodes: Vec<DrawNode>,
    /// Visible connections, each once.
    pub edges: Vec<DrawEdge>,
    /// Box around every visible node.
    pub bounds: Bounds,
    /// Box around the allocated nodes, `None` when nothing known is allocated.
    pub allocated_bounds: Option<Bounds>,
    /// Box around the allocated nodes outside ascendancies.
    pub allocated_main_bounds: Option<Bounds>,
    /// Passive points spent in the main tree (class starts and free nodes excluded).
    pub main_points: PointsSpent,
    /// Points spent in the class's ascendancy (its start node and free multiple-choice
    /// options excluded).
    pub ascendancy_points: u32,
    /// PoE1: ascendancy points spent in a bloodline. They come out of the same eight as
    /// [`TreeLayout::ascendancy_points`], which does not count them.
    pub bloodline_points: u32,
    /// Names of the allocated keystones, sorted.
    pub keystones: Vec<String>,
    /// Names of the allocated main-tree notables, sorted.
    pub notables: Vec<String>,
    /// Names of the allocated ascendancy notables, sorted.
    pub ascendancy_notables: Vec<String>,
    /// Allocated ids that are neither in the tree nor a cluster-jewel passive built from a
    /// socketed jewel: ids from another tree version, or unparsable text.
    pub unknown_allocated: u32,
    /// Those ids as the build wrote them.
    pub unknown_ids: Vec<String>,
    /// Allocated node ids in the order the build lists them, each once. This is the levelling
    /// order when [`Allocation::ordered`] is set; see [`PassiveTree::levelling_order`].
    pub order: Vec<u32>,
    /// The allocated passives by kind, with ids and positions.
    pub summary: TreeSummary,
    /// Points a finished character has, when the tree data says.
    pub total_points: Option<TreePoints>,
    /// One entry per cluster jewel of the build.
    pub clusters: Vec<ClusterGraph>,
}

fn pos(n: &TreeNode) -> [f64; 2] {
    [f64::from(n.x), f64::from(n.y)]
}

/// The shorter arc of the circle around `centre` between the directions of `a` and `b`.
fn minor_arc(centre: [f64; 2], radius: f64, a: [f64; 2], b: [f64; 2]) -> ArcSpec {
    let a1 = (a[1] - centre[1]).atan2(a[0] - centre[0]);
    let a2 = (b[1] - centre[1]).atan2(b[0] - centre[0]);
    let (mut start, mut end) = if a1 <= a2 { (a1, a2) } else { (a2, a1) };
    if end - start > PI {
        (start, end) = (end, start + TAU);
    }
    ArcSpec { centre: [centre[0] as f32, centre[1] as f32], radius: radius as f32, start_angle: start as f32, end_angle: end as f32 }
}

impl PassiveTree {
    /// Shape of the connection `link` leaving `from`; `None` is a straight line.
    ///
    /// Mirrors `PassiveTreeClass:BuildConnector`: PoE1 and PoE2 draw an arc around the
    /// group centre between two nodes on the same orbit of the same group; PoE2 can also
    /// bend a connection along the radius of a named orbit, in which case the centre is
    /// the point at that distance from both nodes on the side given by the sign.
    fn link_arc(&self, from: &TreeNode, to: &TreeNode, link: TreeLink) -> Option<ArcSpec> {
        let (a, b) = (pos(from), pos(to));
        if link.orbit != 0 {
            let radius = f64::from(*self.orbit_radii.get(link.orbit.unsigned_abs() as usize)?);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let dist = dx.hypot(dy);
            if radius <= 0.0 || dist <= 0.0 || dist >= radius * 2.0 {
                return None;
            }
            let perp = (radius * radius - dist * dist / 4.0).sqrt() * if link.orbit > 0 { 1.0 } else { -1.0 };
            let centre = [a[0] + dx / 2.0 + perp * (dy / dist), a[1] + dy / 2.0 - perp * (dx / dist)];
            return Some(minor_arc(centre, radius, a, b));
        }
        if from.group != to.group || from.orbit != to.orbit {
            return None;
        }
        let radius = f64::from(*self.orbit_radii.get(from.orbit as usize)?);
        let group = self.group(from.group)?;
        (radius > 0.0).then(|| minor_arc([f64::from(group.x), f64::from(group.y)], radius, a, b))
    }
}

// ---------------------------------------------------------------------------------------------
// Cluster jewels (PoE1)
// ---------------------------------------------------------------------------------------------

/// Shape of one cluster jewel size, from `Data/ClusterJewels.lua` of Path of Building (MIT).
struct ClusterSize {
    base: &'static str,
    size_index: u8,
    min_nodes: u32,
    max_nodes: u32,
    small: &'static [u8],
    notable: &'static [u8],
    socket: &'static [u8],
    total: u32,
}

const CLUSTER_SIZES: [ClusterSize; 3] = [
    ClusterSize { base: "Small Cluster Jewel", size_index: 0, min_nodes: 2, max_nodes: 3, small: &[0, 4, 2], notable: &[4], socket: &[4], total: 6 },
    ClusterSize {
        base: "Medium Cluster Jewel",
        size_index: 1,
        min_nodes: 4,
        max_nodes: 6,
        small: &[0, 6, 8, 4, 10, 2],
        notable: &[6, 10, 2, 0],
        socket: &[6],
        total: 12,
    },
    ClusterSize {
        base: "Large Cluster Jewel",
        size_index: 2,
        min_nodes: 8,
        max_nodes: 12,
        small: &[0, 4, 6, 8, 10, 2, 7, 5, 9, 3, 11, 1],
        notable: &[6, 4, 8, 10, 2],
        socket: &[4, 8, 6],
        total: 12,
    },
];

struct ClusterSkill {
    size_index: u8,
    tag: &'static str,
    name: &'static str,
    icon: String,
    mastery_icon: Option<String>,
    stats: Vec<&'static str>,
    /// The jewel's "Added Small Passive Skills grant: …" lines without that prefix, lower case.
    enchant: Vec<String>,
}

struct ClusterData {
    skills: Vec<ClusterSkill>,
    sort_order: HashMap<&'static str, u32>,
    keystones: Vec<&'static str>,
    /// Proxy node id to the first orbit position per jewel size.
    offsets: HashMap<u32, [Option<u32>; 3]>,
}

fn cluster_data() -> &'static ClusterData {
    static DATA: OnceLock<ClusterData> = OnceLock::new();
    DATA.get_or_init(|| {
        let icon = |s: &str| s.replace('@', "Art/2DArt/SkillIcons/passives/");
        let mut data = ClusterData { skills: Vec::new(), sort_order: HashMap::new(), keystones: Vec::new(), offsets: HashMap::new() };
        for line in CLUSTER_TABLE.lines() {
            let parts: Vec<&'static str> = line.split('|').collect();
            match parts.as_slice() {
                ["S", size, tag, name, ic, mastery, stats, enchant] => {
                    let stats: Vec<&'static str> = stats.split('~').filter(|s| !s.is_empty()).collect();
                    let enchant = if enchant.is_empty() { stats.clone() } else { enchant.split('~').collect() };
                    data.skills.push(ClusterSkill {
                        size_index: size.parse().unwrap_or(0),
                        tag,
                        name,
                        icon: icon(ic),
                        mastery_icon: (!mastery.is_empty()).then(|| icon(mastery)),
                        stats,
                        enchant: enchant.iter().map(|e| e.to_ascii_lowercase()).collect(),
                    });
                }
                ["N", name, order] => {
                    data.sort_order.insert(name, order.parse().unwrap_or(u32::MAX));
                }
                ["K", name] => data.keystones.push(name),
                ["O", proxy, offsets] => {
                    let mut entry = [None; 3];
                    for (i, o) in offsets.split(',').enumerate().take(3) {
                        entry[i] = o.parse().ok();
                    }
                    if let Ok(proxy) = proxy.parse() {
                        data.offsets.insert(proxy, entry);
                    }
                }
                _ => {}
            }
        }
        data
    })
}

/// What a cluster jewel's text says, as `Item.lua` / `ModParser.lua` of Path of Building read it.
struct ClusterSpec {
    size: &'static ClusterSize,
    skill: Option<&'static ClusterSkill>,
    node_count: Option<u32>,
    socket_count: Option<u32>,
    socket_override: Option<u32>,
    nothingness: Option<u32>,
    smalls_nothing: bool,
    notables: Vec<String>,
    keystone: Option<String>,
    added_mods: Vec<String>,
    inc_effect: Option<u32>,
    /// What the jewel itself says its small passives grant.
    own_stats: Vec<String>,
}

impl ClusterSpec {
    fn valid(&self) -> bool {
        self.keystone.is_some()
            || ((self.skill.is_some() || self.smalls_nothing) && self.node_count.is_some())
            || (self.socket_override.is_some() && self.nothingness.is_some())
    }
}

fn first_number(s: &str) -> Option<u32> {
    s.split(|c: char| !c.is_ascii_digit()).find(|p| !p.is_empty())?.parse().ok()
}

fn cluster_spec(jewel: &SocketedJewel) -> Option<ClusterSpec> {
    let data = cluster_data();
    let has_base = |b: &str| jewel.base.eq_ignore_ascii_case(b) || jewel.name.ends_with(b) || jewel.lines.iter().any(|l| l.trim().eq_ignore_ascii_case(b));
    let size = CLUSTER_SIZES.iter().find(|s| has_base(s.base))?;
    let mut spec = ClusterSpec {
        size,
        skill: None,
        node_count: None,
        socket_count: None,
        socket_override: None,
        nothingness: None,
        smalls_nothing: false,
        notables: Vec::new(),
        keystone: None,
        added_mods: Vec::new(),
        inc_effect: None,
        own_stats: Vec::new(),
    };
    let mut tag: Option<String> = None;
    let mut stated_count: Option<u32> = None;
    let mut enchant: Vec<String> = Vec::new();
    for raw in &jewel.lines {
        // Path of Building prefixes lines with tags such as `{crafted}`.
        let mut line = raw.trim();
        while line.starts_with('{') {
            match line.find('}') {
                Some(end) => line = line[end + 1..].trim_start(),
                None => break,
            }
        }
        for mark in [" (crafted)", " (enchant)", " (fractured)", " (implicit)"] {
            line = line.strip_suffix(mark).unwrap_or(line);
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("cluster jewel skill:") {
            tag = Some(v.trim().to_string());
        } else if let Some(v) = lower.strip_prefix("cluster jewel node count:") {
            stated_count = first_number(v);
        } else if lower.starts_with("adds ") && lower.contains("jewel socket passive skill") {
            spec.socket_override = first_number(&lower);
        } else if lower.starts_with("adds ") && lower.contains("small passive skill") && lower.contains("nothing") {
            spec.nothingness = first_number(&lower);
        } else if lower.starts_with("adds ") && lower.ends_with(" passive skills") && first_number(&lower).is_some() {
            spec.node_count = first_number(&lower);
        } else if lower == "1 added passive skill is a jewel socket" {
            spec.socket_count = Some(1);
        } else if lower.ends_with("added passive skills are jewel sockets") {
            spec.socket_count = first_number(&lower);
        } else if lower == "added small passive skills grant nothing" {
            spec.smalls_nothing = true;
        } else if lower.starts_with("added small passive skills have ") && lower.ends_with("increased effect") {
            spec.inc_effect = first_number(&lower);
        } else if lower.starts_with("added small passive skills also grant: ") {
            spec.added_mods.push(line["added small passive skills also grant: ".len()..].to_string());
        } else if let Some(v) = lower.strip_prefix("added small passive skills grant: ") {
            enchant.push(v.to_string());
            spec.own_stats.push(line["added small passive skills grant: ".len()..].to_string());
        } else if lower.starts_with("1 added passive skill is ") {
            spec.notables.push(line["1 added passive skill is ".len()..].trim().to_string());
        } else if let Some(k) = data.keystones.iter().find(|k| lower == format!("adds {}", k.to_ascii_lowercase())) {
            spec.keystone = Some((*k).to_string());
        }
    }
    // The skill by its tag, else by the enchantment text. Small and medium curse jewels share their text.
    let of_size = |s: &&ClusterSkill| s.size_index == size.size_index;
    // Jewels from older patches carry other numbers than today's, so numbers are compared last.
    let blank = |lines: &[String]| -> Vec<String> { lines.iter().map(|l| l.chars().filter(|c| !c.is_ascii_digit() && *c != '.').collect()).collect() };
    let mut tag = tag
        .or_else(|| data.skills.iter().filter(of_size).chain(data.skills.iter()).find(|s| !enchant.is_empty() && s.enchant == enchant).map(|s| s.tag.to_string()))
        .or_else(|| data.skills.iter().filter(of_size).find(|s| !enchant.is_empty() && blank(&s.enchant) == blank(&enchant)).map(|s| s.tag.to_string()));
    match (size.size_index, tag.as_deref()) {
        (0, Some("affliction_curse_effect")) => tag = Some("affliction_curse_effect_small".into()),
        (1, Some("affliction_curse_effect_small")) => tag = Some("affliction_curse_effect".into()),
        _ => {}
    }
    spec.skill = tag.and_then(|t| data.skills.iter().filter(of_size).find(|s| s.tag == t));
    spec.node_count = stated_count.or(spec.node_count).map(|n| n.clamp(size.min_nodes, size.max_nodes));
    Some(spec)
}

/// The kind of small passive a cluster jewel adds, from its base type and text lines
/// (`Added Small Passive Skills grant: …`): the affliction tag that decides which notables
/// can roll on it (`affliction_evasion`) and the kind's name (`Evasion`). `None` for other
/// items and for jewels whose enchantment is not known.
pub fn cluster_jewel_kind<'a>(base: &str, lines: impl IntoIterator<Item = &'a str>) -> Option<(&'static str, &'static str)> {
    let jewel = SocketedJewel { socket: 0, name: String::new(), base: base.to_string(), lines: lines.into_iter().map(str::to_string).collect() };
    let skill = cluster_spec(&jewel)?.skill?;
    Some((skill.tag, skill.name))
}

/// `itemLib.getClusterJewelNotableIndices`.
fn cluster_notable_indices(spec: &ClusterSpec, notable_count: usize) -> Vec<u8> {
    let size = spec.size;
    let socket_count = spec.socket_override.or(spec.socket_count).unwrap_or(0) as usize;
    let node_count = spec.node_count.unwrap_or_else(|| (socket_count as u32).saturating_add(notable_count as u32).saturating_add(spec.nothingness.unwrap_or(0)));
    let mut sockets: Vec<u8> = Vec::new();
    if size.size_index == 2 && socket_count == 1 {
        sockets.push(6);
    } else {
        sockets.extend(size.socket.iter().take(socket_count));
    }
    let mut out = Vec::new();
    for &index in size.notable {
        if out.len() == notable_count {
            break;
        }
        let mut index = index;
        if size.size_index == 1 {
            if socket_count == 0 && notable_count == 2 {
                index = match index {
                    6 => 4,
                    10 => 8,
                    other => other,
                };
            } else if node_count == 4 {
                index = match index {
                    10 => 9,
                    2 => 3,
                    other => other,
                };
            }
        }
        if !sockets.contains(&index) {
            out.push(index);
        }
    }
    out.sort_unstable();
    out
}

/// `PassiveSpecClass:TranslateClusterOrbitIndex`.
fn translate_orbit_index(index: u32, from: u32, to: u32) -> u32 {
    let table: &[u32] = match (from, to) {
        (a, b) if a == b => return index,
        (12, 16) => &[0, 1, 3, 4, 5, 7, 8, 9, 11, 12, 13, 15],
        (16, 12) => &[0, 1, 1, 2, 3, 4, 4, 5, 6, 7, 7, 8, 9, 10, 10, 11],
        (6, 16) => &[0, 3, 5, 8, 11, 13],
        (16, 6) => &[0, 0, 0, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 5],
        _ => &[],
    };
    table.get(index as usize).copied().unwrap_or(index * to / from.max(1))
}

#[derive(Clone, Debug)]
struct GeneratedNode {
    id: u32,
    name: String,
    stats: Vec<String>,
    kind: NodeKind,
    icon: Option<String>,
    x: f32,
    y: f32,
    reminder: Vec<String>,
    flavour: Option<String>,
    /// Allocated according to the character API's description of the subgraph.
    imported: bool,
}

/// `(from, to, Some((centre, radius)))` for a connection along the ring.
type ClusterEdge = (u32, u32, Option<([f32; 2], f32)>);

/// Which of the four passives of a Putrid Seed stands at each placeholder around the six outer
/// sockets. The tree data does not say; this is `blightcoreNotableIndex` of
/// `src/Data/ClusterJewels.lua` in Path of Building (MIT licence, Copyright (c) 2016 David Gowor).
const GROWN_PASSIVES: [[u32; 4]; 6] = [
    [12922, 40214, 39736, 30872],
    [27715, 63437, 13560, 42461],
    [45087, 12572, 27212, 25220],
    [31962, 17936, 2326, 55337],
    [58887, 23095, 18097, 10198],
    [11849, 44094, 64935, 58805],
];

/// Hunt prototype: `true` runs the original search, to compare with.
pub static HUNT_OLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The passives a respec touches with their connections, looked up once.
struct Web {
    ids: Vec<u32>,
    links: Vec<Vec<usize>>,
}

impl Web {
    fn new(ids: impl Iterator<Item = u32>, neighbours: &dyn Fn(u32) -> Vec<u32>) -> Web {
        let mut ids: Vec<u32> = ids.collect();
        ids.sort_unstable();
        ids.dedup();
        let links = ids.iter().map(|id| neighbours(*id).into_iter().filter(|n| n != id).filter_map(|n| ids.binary_search(&n).ok()).collect()).collect();
        Web { ids, links }
    }

    /// The passives whose removal would cut a piece of `held` and `anchors` in two (the cut
    /// vertices, found in one walk).
    fn cuts(&self, held: &HashSet<u32>, anchors: &HashSet<u32>) -> HashSet<u32> {
        let n = self.ids.len();
        let there: Vec<bool> = self.ids.iter().map(|id| held.contains(id) || anchors.contains(id)).collect();
        let (mut seen, mut low, mut clock) = (vec![0usize; n], vec![0usize; n], 0usize);
        let mut cuts = HashSet::new();
        // (passive, the one it was reached from, next connection to look at)
        let mut stack: Vec<(usize, usize, usize)> = Vec::new();
        for root in 0..n {
            if !there[root] || seen[root] != 0 {
                continue;
            }
            clock += 1;
            (seen[root], low[root]) = (clock, clock);
            stack.push((root, usize::MAX, 0));
            let mut branches = 0;
            while let Some(top) = stack.last_mut() {
                let (at, from) = (top.0, top.1);
                if let Some(&to) = self.links[at].get(top.2) {
                    top.2 += 1;
                    if !there[to] || to == from {
                        continue;
                    }
                    if seen[to] != 0 {
                        low[at] = low[at].min(seen[to]);
                    } else {
                        clock += 1;
                        (seen[to], low[to]) = (clock, clock);
                        stack.push((to, at, 0));
                    }
                } else {
                    stack.pop();
                    if from == usize::MAX {
                        continue;
                    }
                    low[from] = low[from].min(low[at]);
                    if from == root {
                        branches += 1;
                    } else if low[at] >= seen[from] {
                        cuts.insert(self.ids[from]);
                    }
                }
            }
            if branches > 1 {
                cuts.insert(self.ids[root]);
            }
        }
        cuts
    }
}

/// What a build has allocated ([`PassiveTree::held`]): tree passives and cluster-jewel
/// passives, in the build's order, with the connections the cluster jewels add and what the
/// build chose on them.
struct Held {
    ids: Vec<u32>,
    generated: HashMap<u32, GeneratedNode>,
    links: HashMap<u32, Vec<u32>>,
    grown: HashMap<u32, Grown>,
    /// The effect chosen on each passive that offers several ([`PassiveTree::chosen_effects`]).
    effects: HashMap<u32, u32>,
    attributes: HashMap<u32, String>,
}

/// A passive a Putrid Seed put in the place of a placeholder.
struct Grown {
    name: String,
    stats: Vec<String>,
    icon: Option<String>,
    jewel: String,
}

impl Held {
    fn entry(&self, tree: &PassiveTree, id: u32) -> Option<SummaryEntry> {
        if let Some(g) = self.generated.get(&id) {
            return Some(SummaryEntry { id, name: g.name.clone(), stats: g.stats.clone(), kind: g.kind, x: g.x, y: g.y });
        }
        let mut entry = tree.entry(id)?;
        if let Some(g) = self.grown.get(&id) {
            (entry.name, entry.stats) = (g.name.clone(), g.stats.clone());
        }
        Some(entry)
    }

    /// What the build chose on a passive that leaves a choice: the attribute, or the lines of
    /// the effect. Empty for any other passive, and where the build does not say.
    fn choice(&self, tree: &PassiveTree, id: u32) -> Vec<String> {
        match self.attributes.get(&id) {
            Some(attribute) => vec![attribute.clone()],
            None => self.effects.get(&id).and_then(|e| tree.mastery_effect_text(id, *e)).map(<[String]>::to_vec).unwrap_or_default(),
        }
    }

    /// The passive as this build has it: [`Held::entry`] with the choice in its text.
    fn chosen_entry(&self, tree: &PassiveTree, id: u32) -> Option<SummaryEntry> {
        let mut entry = self.entry(tree, id)?;
        let choice = self.choice(tree, id);
        // A mastery and an attribute passive grant nothing but what was chosen.
        if entry.kind == NodeKind::Mastery || (!choice.is_empty() && self.attributes.contains_key(&id)) {
            entry.stats = choice;
        } else {
            entry.stats.extend(choice);
        }
        Some(entry)
    }

    fn neighbours<'a>(&'a self, tree: &'a PassiveTree, id: u32) -> impl Iterator<Item = u32> + 'a {
        let node = tree.node(id);
        node.into_iter().flat_map(|n| n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied())).chain(self.links.get(&id).into_iter().flatten().copied())
    }

    /// Whether the passive takes a point of the main tree.
    fn costs_point(&self, tree: &PassiveTree, id: u32) -> bool {
        match (self.generated.get(&id), tree.node(id)) {
            (Some(_), _) => true,
            (None, Some(n)) => !n.free && !n.is_ascendancy() && !matches!(n.kind, NodeKind::ClassStart | NodeKind::AscendancyStart),
            (None, None) => false,
        }
    }
}

#[derive(Default)]
struct ClusterBuild {
    nodes: Vec<GeneratedNode>,
    edges: Vec<ClusterEdge>,
    graphs: Vec<ClusterGraph>,
    /// Legacy passive id to current id.
    legacy: HashMap<u32, u32>,
}

impl PassiveTree {
    fn orbit_position(&self, group: &TreeGroup, orbit: usize, index: u32) -> [f32; 2] {
        let radius = f64::from(self.orbit_radii.get(orbit).copied().unwrap_or(0.0));
        let angles = orbit_angles_degrees(self.skills_per_orbit.get(orbit).copied().unwrap_or(1));
        let angle = angles.get(index as usize).copied().unwrap_or(0.0).to_radians();
        [(f64::from(group.x) + radius * angle.sin()) as f32, (f64::from(group.y) - radius * angle.cos()) as f32]
    }

    /// The socket of a proxy group that takes jewel number `index` (`FindClusterSocket`).
    fn cluster_socket(&self, group: u32, index: u8) -> Option<&TreeNode> {
        self.nodes.iter().find(|n| n.group == group && n.expansion.is_some_and(|e| e.index == index))
    }

    /// Builds the passives of every cluster jewel in an allocated socket, following
    /// `PassiveSpecClass:BuildSubgraph` of Path of Building.
    fn cluster_build(&self, raw: &HashSet<u32>, alloc: &Allocation) -> ClusterBuild {
        let mut out = ClusterBuild::default();
        if self.game != Game::Poe1 {
            return out;
        }
        let data = cluster_data();
        let specs: Vec<(&SocketedJewel, ClusterSpec)> = alloc.jewels.iter().filter_map(|j| Some((j, cluster_spec(j)?))).collect();
        if specs.is_empty() {
            return out;
        }
        let mut reverse: HashMap<u32, u32> = HashMap::new();
        let mut used: HashSet<u32> = HashSet::new();
        // (socket id, its expansion data, its position, id accumulated so far)
        let mut pending: Vec<(u32, ExpansionJewel, [f32; 2], u32)> =
            self.nodes.iter().rev().filter(|n| !n.proxy).filter_map(|n| Some((n.id, n.expansion.filter(|e| e.size == 2)?, [n.x, n.y], 0x10000))).collect();
        while let Some((socket_id, exp, socket_pos, base)) = pending.pop() {
            let legacy_id = reverse.get(&socket_id).copied();
            let Some((jewel, spec)) = specs.iter().find(|(j, _)| j.socket == socket_id || Some(j.socket) == legacy_id) else { continue };
            used.insert(jewel.socket);
            let mut graph = ClusterGraph { socket: socket_id, jewel: jewel.name.clone(), notables: spec.notables.clone(), keystone: spec.keystone.clone(), ..Default::default() };
            let allocated = raw.contains(&socket_id) || legacy_id.is_some_and(|l| raw.contains(&l));
            let size = spec.size;
            let proxy = self.node(exp.proxy);
            let problem = if !allocated {
                Some("its socket is not allocated".to_string())
            } else if size.size_index > exp.size {
                Some("the jewel is too large for its socket".to_string())
            } else if !spec.valid() {
                Some("the jewel's text does not say what it adds".to_string())
            } else if proxy.and_then(|p| self.group(p.group)).is_none() {
                Some("the tree data has no place for this socket's passives".to_string())
            } else {
                spec.notables.iter().find(|n| self.loose_node(n).is_none()).map(|n| format!("the tree data does not know the notable {n}"))
            };
            let (Some(proxy), None) = (proxy, &problem) else {
                graph.problem = problem.or_else(|| Some("the tree data has no place for this socket's passives".to_string()));
                out.graphs.push(graph);
                continue;
            };
            let Some(group) = self.group(proxy.group).copied() else { continue };
            let mut id = base;
            match exp.size {
                2 => id += u32::from(exp.index) << 6,
                1 => id += u32::from(exp.index) << 9,
                _ => {}
            }
            let node_id = id + (u32::from(size.size_index) << 4);
            let centre = [group.x, group.y];
            let imported = |keystone: bool, orbit_index: u32| alloc.imported_cluster.iter().any(|i| i.proxy == exp.proxy && if keystone { i.keystone } else { !i.keystone && i.orbit_index == orbit_index });

            if let Some(keystone) = &spec.keystone {
                let base_node = self.loose_node(keystone);
                out.nodes.push(GeneratedNode {
                    id: node_id,
                    name: base_node.map_or_else(|| keystone.clone(), |n| n.name.clone()),
                    stats: base_node.map(|n| n.stats.clone()).unwrap_or_default(),
                    kind: NodeKind::Keystone,
                    icon: base_node.and_then(|n| n.icon.clone()),
                    x: centre[0],
                    y: centre[1],
                    reminder: base_node.map(|n| n.reminder.clone()).unwrap_or_default(),
                    flavour: base_node.and_then(|n| n.flavour.clone()),
                    imported: imported(true, 0),
                });
                out.edges.push((node_id, socket_id, None));
                graph.nodes.push(node_id);
                let _ = socket_pos;
                out.graphs.push(graph);
                continue;
            }

            let orbit = usize::from(size.size_index) + 1;
            let mut notables: Vec<&LooseNode> = spec.notables.iter().filter_map(|n| self.loose_node(n)).collect();
            notables.sort_by_key(|n| data.sort_order.get(n.name.as_str()).copied().unwrap_or(u32::MAX));
            let socket_count = spec.socket_override.or(spec.socket_count).unwrap_or(0) as usize;
            let node_count = spec.node_count.unwrap_or_else(|| (socket_count as u32).saturating_add(notables.len() as u32).saturating_add(spec.nothingness.unwrap_or(0))) as usize;
            let small_count = node_count.saturating_sub(socket_count + notables.len());
            let (small_name, small_icon, small_stats): (String, Option<String>, Vec<String>) = match spec.skill {
                Some(s) if spec.own_stats.is_empty() => (s.name.to_string(), Some(s.icon.clone()), s.stats.iter().map(|l| (*l).to_string()).collect()),
                Some(s) => (s.name.to_string(), Some(s.icon.clone()), spec.own_stats.clone()),
                None => ("Nothingness".to_string(), Some("Art/2DArt/SkillIcons/passives/MasteryBlank.png".to_string()), Vec::new()),
            };
            graph.small_passive = (small_count > 0).then(|| small_name.clone());

            // Position on the ring (0 to total - 1, before rotation) to the node placed there.
            let mut ring: BTreeMap<u8, GeneratedNode> = BTreeMap::new();
            let mut nested: Vec<(u32, ExpansionJewel)> = Vec::new();
            let blank = |id: u32, name: String, kind: NodeKind| GeneratedNode { id, name, stats: Vec::new(), kind, icon: None, x: 0.0, y: 0.0, reminder: Vec::new(), flavour: None, imported: false };
            if let Some(icon) = spec.skill.and_then(|s| s.mastery_icon.clone()) {
                let mut mastery = blank(node_id + 12, small_name.clone(), NodeKind::Mastery);
                mastery.icon = Some(icon);
                (mastery.x, mastery.y) = (centre[0], centre[1]);
                graph.nodes.push(mastery.id);
                out.nodes.push(mastery);
            }
            // Under the old numbering a smaller jewel in a larger socket used the proxy group of its own size.
            let legacy_group = alloc.legacy_cluster_ids.then(|| {
                let (mut legacy, mut group_size) = (proxy.group, exp.size);
                for _ in 0..4 {
                    if size.size_index >= group_size {
                        break;
                    }
                    let Some(socket) = self.cluster_socket(legacy, 1).or_else(|| self.cluster_socket(legacy, 0)) else { break };
                    let Some(next) = socket.expansion.and_then(|e| self.node(e.proxy).map(|p| (p.group, e.size))) else { break };
                    (legacy, group_size) = next;
                }
                legacy
            });
            let mut socket_places: Vec<(u8, u8)> = Vec::new();
            if size.size_index == 2 && socket_count == 1 {
                socket_places.push((6, 1));
            } else {
                socket_places.extend(size.socket.iter().copied().zip([0u8, 2, 1]).take(socket_count));
            }
            for (place, jewel_index) in socket_places {
                let Some(socket) = self.cluster_socket(proxy.group, jewel_index) else { continue };
                let mut node = blank(socket.id, socket.name.clone(), NodeKind::JewelSocket);
                node.icon = socket.icon.clone();
                ring.insert(place, node);
                if let Some(e) = socket.expansion {
                    nested.push((socket.id, e));
                }
                if let Some(legacy_socket) = legacy_group.and_then(|g| self.cluster_socket(g, jewel_index)) {
                    out.legacy.insert(legacy_socket.id, socket.id);
                    reverse.insert(socket.id, legacy_socket.id);
                }
            }
            for (base_node, place) in notables.iter().zip(cluster_notable_indices(spec, notables.len())) {
                let mut node = blank(node_id + u32::from(place), base_node.name.clone(), NodeKind::Notable);
                node.stats = base_node.stats.clone();
                node.icon = base_node.icon.clone();
                node.reminder = base_node.reminder.clone();
                ring.insert(place, node);
            }
            let mut small_places: Vec<u8> = Vec::new();
            for &place in size.small {
                if small_places.len() == small_count {
                    break;
                }
                let mut place = place;
                if size.size_index == 1 {
                    if node_count == 5 && place == 4 {
                        place = 3;
                    } else if node_count == 4 {
                        place = match place {
                            8 => 9,
                            4 => 3,
                            other => other,
                        };
                    }
                }
                if !ring.contains_key(&place) {
                    small_places.push(place);
                }
            }
            for place in small_places {
                let mut node = blank(node_id + u32::from(place), small_name.clone(), NodeKind::Normal);
                node.stats = small_stats.iter().chain(spec.added_mods.iter()).cloned().collect();
                if let Some(effect) = spec.inc_effect {
                    node.reminder.push(format!("({effect}% increased effect from the jewel)"));
                }
                node.icon = small_icon.clone();
                ring.insert(place, node);
            }
            if !ring.contains_key(&0) {
                graph.problem = Some("the jewel adds no passive next to its socket".to_string());
                out.graphs.push(graph);
                continue;
            }

            // Rotate the ring to where this socket's passives start, and place the nodes.
            let per_orbit = self.skills_per_orbit.get(orbit).copied().unwrap_or(size.total);
            let legacy_per_orbit = self.skills_per_orbit.get(usize::from(proxy.orbit)).copied().unwrap_or(size.total);
            let legacy_start = translate_orbit_index(u32::from(proxy.orbit_index), legacy_per_orbit, size.total);
            let start = data.offsets.get(&proxy.id).and_then(|o| o[usize::from(size.size_index)]).unwrap_or(legacy_start);
            let mut current_at: HashMap<u32, u32> = HashMap::new();
            let mut legacy_at: HashMap<u32, u32> = HashMap::new();
            for (place, node) in ring.iter_mut() {
                let orbit_index = translate_orbit_index((u32::from(*place) + start) % size.total, size.total, per_orbit);
                [node.x, node.y] = self.orbit_position(&group, orbit, orbit_index);
                node.imported = imported(false, orbit_index);
                if alloc.legacy_cluster_ids {
                    let legacy_index = translate_orbit_index((u32::from(*place) + legacy_start) % size.total, size.total, legacy_per_orbit);
                    legacy_at.insert(legacy_index, node.id);
                    let back = translate_orbit_index(translate_orbit_index(orbit_index, per_orbit, size.total), size.total, legacy_per_orbit);
                    current_at.insert(back, node.id);
                }
            }
            for (index, legacy) in legacy_at {
                if let Some(current) = current_at.get(&index).filter(|c| **c != legacy) {
                    out.legacy.insert(legacy, *current);
                    reverse.insert(*current, legacy);
                }
            }

            // Neighbours on the ring are connected; small jewels are a line, the others a closed ring.
            let radius = self.orbit_radii.get(orbit).copied().unwrap_or(0.0);
            let ids: Vec<u32> = ring.values().map(|n| n.id).collect();
            for pair in ids.windows(2) {
                out.edges.push((pair[1], pair[0], Some((centre, radius))));
            }
            if ids.len() > 1 && size.size_index != 0 {
                out.edges.push((ids[0], ids[ids.len() - 1], Some((centre, radius))));
            }
            out.edges.push((ids[0], socket_id, None));
            graph.nodes.extend(ids);
            out.nodes.extend(ring.into_values());
            out.graphs.push(graph);
            for (nested_id, nested_exp) in nested.into_iter().rev() {
                if let Some(node) = out.nodes.iter().find(|n| n.id == nested_id) {
                    pending.push((nested_id, nested_exp, [node.x, node.y], id));
                }
            }
        }
        // Cluster jewels that sit in no socket this build can reach.
        for (jewel, spec) in specs.iter().filter(|(j, _)| !used.contains(&j.socket)) {
            out.graphs.push(ClusterGraph {
                socket: jewel.socket,
                jewel: jewel.name.clone(),
                notables: spec.notables.clone(),
                keystone: spec.keystone.clone(),
                problem: Some(
                    match self.node(jewel.socket) {
                        None => "its socket is not in this tree",
                        Some(n) if n.expansion.is_none() && !n.proxy => "its socket does not take cluster jewels",
                        Some(_) => "its socket only exists while a larger cluster jewel provides it",
                    }
                    .to_string(),
                ),
                ..Default::default()
            });
        }
        out
    }

    /// The tree nodes a build has allocated, in the order the build lists them, each once.
    /// String ids are resolved; ids the tree does not have are left out.
    pub fn allocated_ids(&self, alloc: &Allocation) -> Vec<u32> {
        let mut seen = HashSet::new();
        alloc.nodes.iter().filter_map(|raw| self.resolve_node(raw)).filter(|id| self.node(*id).is_some() && seen.insert(*id)).collect()
    }

    /// What a build has allocated, with the passives its cluster jewels add.
    fn held(&self, alloc: &Allocation) -> Held {
        let resolved: Vec<u32> = alloc.nodes.iter().filter_map(|raw| self.resolve_node(raw)).collect();
        let cluster = self.cluster_build(&resolved.iter().copied().collect(), alloc);
        let mut links: HashMap<u32, Vec<u32>> = HashMap::new();
        for (a, b, _) in &cluster.edges {
            links.entry(*a).or_default().push(*b);
            links.entry(*b).or_default().push(*a);
        }
        let generated: HashMap<u32, GeneratedNode> = cluster.nodes.into_iter().map(|n| (n.id, n)).collect();
        let mut seen = HashSet::new();
        // Old Path of Building numbering of cluster passives is translated first.
        let mut ids: Vec<u32> = resolved
            .into_iter()
            .map(|id| cluster.legacy.get(&id).copied().filter(|to| generated.contains_key(to)).unwrap_or(id))
            .filter(|id| (self.node(*id).is_some() || generated.contains_key(id)) && seen.insert(*id))
            .collect();
        let mut imported: Vec<u32> = generated.values().filter(|n| n.imported && !seen.contains(&n.id)).map(|n| n.id).collect();
        imported.sort_unstable();
        ids.extend(imported);
        Held { ids, generated, links, grown: self.grown_passives(alloc), effects: self.chosen_effects(alloc), attributes: alloc.attributes.iter().cloned().collect() }
    }

    /// The effect a build chose on each passive that offers several. The choices of a PoE2
    /// passive have ids like passives do, and a build may list one among its passives.
    fn chosen_effects(&self, alloc: &Allocation) -> HashMap<u32, u32> {
        let listed = alloc.nodes.iter().filter_map(|raw| self.resolve_node(raw)).filter_map(|id| Some((self.variant_parent(id)?, id)));
        alloc.mastery_effects.iter().copied().chain(listed).collect()
    }

    /// The Putrid Seeds (Mycelium Cores) of a build, each with the name the placeholders around
    /// its socket share (`proxyKey`).
    fn seeds<'a>(&'a self, alloc: &'a Allocation) -> impl Iterator<Item = (&'a SocketedJewel, &'a str)> {
        alloc.jewels.iter().filter(|j| j.base.eq_ignore_ascii_case("Mycelium Core")).filter_map(|jewel| {
            let linked = |n: &&TreeNode| n.incoming.contains(&jewel.socket) || n.out.iter().any(|l| l.id == jewel.socket);
            Some((jewel, self.nodes.iter().filter(linked).find_map(|n| n.proxy_key.as_deref())?))
        })
    }

    /// The notables Putrid Seeds grow: the anointable ones their texts name (`1 Added Passive
    /// Skill is Heart of Ice`), at the placeholders around their sockets. A seed that is not
    /// anointed names none, and its placeholders keep the name Mycelial Growth.
    fn grown_passives(&self, alloc: &Allocation) -> HashMap<u32, Grown> {
        let mut out = HashMap::new();
        for (jewel, layout) in self.seeds(alloc) {
            let names = jewel.lines.iter().filter_map(|l| l.strip_prefix("1 Added Passive Skill is ")).map(|n| n.split(" (").next().unwrap_or(n).trim());
            let Some(places) = GROWN_PASSIVES.iter().find(|places| self.node(places[0]).is_some_and(|n| n.proxy_key.as_deref() == Some(layout))) else { continue };
            for (place, name) in places.iter().zip(names) {
                let notable = self.nodes.iter().find(|n| n.kind == NodeKind::Notable && !n.recipe.is_empty() && n.name.eq_ignore_ascii_case(name));
                let (stats, icon) = match (notable, self.loose_node(name)) {
                    (Some(n), _) => (n.stats.clone(), n.icon.clone()),
                    (None, Some(n)) => (n.stats.clone(), n.icon.clone()),
                    (None, None) => (Vec::new(), None),
                };
                out.insert(*place, Grown { name: name.to_string(), stats, icon, jewel: jewel.name.clone() });
            }
        }
        out
    }

    /// Passive points a build spends in the main tree, cluster-jewel passives included: what a
    /// character must have earned to hold it.
    pub fn main_points(&self, alloc: &Allocation) -> PointsSpent {
        let held = self.held(alloc);
        self.points_of(&held, alloc, held.ids.iter().copied())
    }

    /// The main-tree points the passives `ids` of a build cost together.
    fn points_of(&self, held: &Held, alloc: &Allocation, ids: impl Iterator<Item = u32>) -> PointsSpent {
        let mut points = PointsSpent::default();
        ids.filter(|id| held.costs_point(self, *id)).for_each(|id| points.add(alloc.weapon_set_of(id)));
        points
    }

    /// What changes between two stages of a build: the passives `to` has and `from` has not,
    /// the ones it drops, and those on which another choice was made. Each list is in tree
    /// order (by id). Cluster-jewel passives are compared too; one whose place holds a
    /// different passive in the other stage counts as dropped and taken, and so does a PoE2
    /// passive bound to another weapon set. A passive bound to a set says so in its first line.
    pub fn diff(&self, from: &Allocation, to: &Allocation) -> TreeDiff {
        let (a, b) = (self.held(from), self.held(to));
        let a_set: HashSet<u32> = a.ids.iter().copied().collect();
        let b_set: HashSet<u32> = b.ids.iter().copied().collect();
        let same = |id: u32| a.entry(self, id).map(|e| e.name) == b.entry(self, id).map(|e| e.name) && from.weapon_set_of(id) == to.weapon_set_of(id);
        let listed = |held: &Held, other: &HashSet<u32>, alloc: &Allocation| -> Vec<SummaryEntry> {
            let mut list: Vec<SummaryEntry> = held
                .ids
                .iter()
                .filter(|id| !other.contains(id) || !same(**id))
                .filter_map(|id| {
                    let mut entry = held.chosen_entry(self, *id)?;
                    if let Some(set) = alloc.weapon_set_of(*id) {
                        entry.stats.insert(0, format!("Weapon set {set} only"));
                    }
                    Some(entry)
                })
                .collect();
            list.sort_by_key(|e| e.id);
            list
        };
        let added = listed(&b, &a_set, to);
        let removed = listed(&a, &b_set, from);
        let mut masteries: Vec<SummaryEntry> = a_set
            .intersection(&b_set)
            .filter(|id| same(**id) && a.choice(self, **id) != b.choice(self, **id))
            .filter_map(|id| Some(SummaryEntry { stats: b.choice(self, *id), ..b.entry(self, *id)? }))
            .collect();
        masteries.sort_by_key(|e| e.id);
        // What a stage costs beyond what both have. Ascendancy passives come out of their own points.
        let kept: Vec<u32> = a_set.intersection(&b_set).copied().filter(|id| same(*id)).collect();
        let beyond = |held: &Held, alloc: &Allocation| self.points_of(held, alloc, held.ids.iter().copied()).total() - self.points_of(held, alloc, kept.iter().copied()).total();
        TreeDiff {
            added_points: beyond(&b, to),
            removed_points: beyond(&a, from),
            unchanged: kept.len(),
            added,
            removed,
            masteries_changed: masteries,
        }
    }

    fn entry(&self, id: u32) -> Option<SummaryEntry> {
        let n = self.node(id)?;
        Some(SummaryEntry { id, name: n.name.clone(), stats: n.stats.clone(), kind: n.kind, x: n.x, y: n.y })
    }

    /// An order in which to take the passives of `alloc`, starting from what `previous` (an
    /// earlier stage of the same build, if any) already has.
    ///
    /// * Passives `previous` has and `alloc` drops come first, as refunds, the far end of each
    ///   branch before what it hangs on.
    /// * When [`Allocation::ordered`] is set (Build Planner files) the remaining passives keep
    ///   the build's own order.
    /// * Otherwise the source has no order (Path of Building saves a sorted id list), so one is
    ///   derived: starting at the class start and at what is already allocated, each step takes a
    ///   passive connected to an earlier one, following a branch to its end before going back.
    ///   Every step is therefore allocatable when its turn comes, but the author may have
    ///   intended another route. Cluster-jewel passives are reached through their socket.
    ///   Passives that cannot be reached that way (allocated through a jewel such as Thread of
    ///   Hope) come last.
    /// * Ascendancy passives are earned separately, so they are listed after the main tree,
    ///   flagged [`LevellingStep::ascendancy`].
    ///
    /// Class and ascendancy start nodes are not steps.
    pub fn levelling_order(&self, previous: Option<&Allocation>, alloc: &Allocation) -> Vec<LevellingStep> {
        let now = self.held(alloc);
        let target: HashSet<u32> = now.ids.iter().copied().collect();
        let earlier = previous.map(|p| self.held(p));
        let same = |id: u32| earlier.as_ref().is_some_and(|e| e.entry(self, id).map(|e| e.name) == now.entry(self, id).map(|e| e.name)) && previous.is_some_and(|p| p.weapon_set_of(id) == alloc.weapon_set_of(id));
        let have: HashSet<u32> = earlier.iter().flat_map(|e| e.ids.iter().copied()).filter(|id| target.contains(id) && same(*id)).collect();
        let step = |held: &Held, id: u32, refund: bool| -> Option<LevellingStep> {
            let e = held.entry(self, id)?;
            let node = self.node(id);
            (!matches!(e.kind, NodeKind::ClassStart | NodeKind::AscendancyStart)).then(|| LevellingStep {
                id,
                name: e.name,
                kind: e.kind,
                ascendancy: node.is_some_and(TreeNode::is_ascendancy),
                refund,
                free: node.is_some_and(|n| n.free),
                choice: if refund { Vec::new() } else { held.choice(self, id) },
                weapon_set: if refund { previous.and_then(|p| p.weapon_set_of(id)) } else { alloc.weapon_set_of(id) },
            })
        };
        let adds: Vec<u32> = if alloc.ordered { now.ids.iter().copied().filter(|id| !have.contains(id)).collect() } else { self.route(&now, &target, &have, alloc) };
        let (Some(p), Some(e)) = (previous, &earlier) else {
            return adds.into_iter().filter_map(|id| step(&now, id, false)).collect();
        };
        // Refunds go leaves first: the reverse of a route out from what stays to what goes, so
        // each one leaves the rest connected.
        let all: HashSet<u32> = e.ids.iter().copied().collect();
        let mut refunds: Vec<u32> = if all.iter().any(|id| !have.contains(id)) { self.route(e, &all, &have, p).into_iter().rev().collect() } else { Vec::new() };
        // A refund the game would refuse, because a kept passive hangs on it, waits for the new
        // passives that connect that one another way: refunds come first as long as one of them
        // leaves nothing cut off, then the next new passive is taken.
        let mastery = |id: u32| now.entry(self, id).or_else(|| e.entry(self, id)).is_none_or(|n| n.kind == NodeKind::Mastery);
        let neighbours = |id: u32| -> Vec<u32> { e.neighbours(self, id).chain(now.neighbours(self, id)).collect() };
        let mut held: HashSet<u32> = all.iter().copied().filter(|id| !mastery(*id)).collect();
        let anchors = self.anchors(&held.iter().copied().chain(adds.iter().copied()).collect(), p.class.as_deref().or(alloc.class.as_deref()));
        let web = Web::new(held.iter().copied().chain(anchors.iter().copied()).chain(adds.iter().copied()), &neighbours);
        let mut adds = adds.into_iter();
        let mut out: Vec<LevellingStep> = Vec::new();
        while !refunds.is_empty() {
            let allowed = if HUNT_OLD.load(std::sync::atomic::Ordering::Relaxed) {
                let pieces = self.pieces(&held, &anchors, &neighbours);
                refunds.iter().position(|r| {
                    let mut without = held.clone();
                    without.remove(r);
                    self.pieces(&without, &anchors, &neighbours) <= pieces
                })
            } else {
                let cuts = web.cuts(&held, &anchors);
                refunds.iter().position(|r| !held.contains(r) || anchors.contains(r) || !cuts.contains(r))
            };
            if let Some(i) = allowed {
                let id = refunds.remove(i);
                held.remove(&id);
                out.extend(step(e, id, true));
                continue;
            }
            match adds.next() {
                Some(id) => {
                    if !mastery(id) {
                        held.insert(id);
                    }
                    out.extend(step(&now, id, false));
                }
                // Nothing taken would let them go: they are listed as they are.
                None => out.extend(refunds.drain(..).filter_map(|id| step(e, id, true))),
            }
        }
        out.extend(adds.filter_map(|id| step(&now, id, false)));
        out
    }

    /// The start passives that hold `ids` to the tree: the class's start (or, with no class
    /// known, any next to them) and the ascendancy starts next to them.
    fn anchors(&self, ids: &HashSet<u32>, class: Option<&str>) -> HashSet<u32> {
        let class = class.map(str::trim).filter(|c| !c.is_empty());
        let next_to = |n: &TreeNode| ids.contains(&n.id) || n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied()).any(|l| ids.contains(&l));
        self.nodes
            .iter()
            .filter(|n| match n.kind {
                NodeKind::ClassStart => match class {
                    Some(c) => n.class_starts.iter().any(|s| s.eq_ignore_ascii_case(c)) || ids.contains(&n.id),
                    None => next_to(n),
                },
                NodeKind::AscendancyStart => next_to(n),
                _ => false,
            })
            .map(|n| n.id)
            .collect()
    }

    /// How many separate pieces `held` and the `anchors` form. A refund the game allows never
    /// makes more: taking a passive out of the middle of a path cuts off what hangs on it.
    fn pieces(&self, held: &HashSet<u32>, anchors: &HashSet<u32>, neighbours: &dyn Fn(u32) -> Vec<u32>) -> usize {
        let mut seen: HashSet<u32> = HashSet::new();
        let mut count = 0;
        for &first in held.iter().chain(anchors) {
            if !seen.insert(first) {
                continue;
            }
            count += 1;
            let mut stack = vec![first];
            while let Some(id) = stack.pop() {
                for next in neighbours(id) {
                    if (held.contains(&next) || anchors.contains(&next)) && seen.insert(next) {
                        stack.push(next);
                    }
                }
            }
        }
        count
    }

    /// The route of [`PassiveTree::levelling_order`] through `target` (the passives of `held`),
    /// starting from the class start and from `have`: the passives of `target` not in `have`,
    /// main tree first, then ascendancies, then the ones no walk reaches, by id.
    fn route(&self, held: &Held, target: &HashSet<u32>, have: &HashSet<u32>, alloc: &Allocation) -> Vec<u32> {
        let class = alloc.class.as_deref().map(str::trim).filter(|c| !c.is_empty());
        // An Ascendant's "Path of the …" passive lets the main tree be taken from another
        // class's start as well, and so do the Pathfinder's Path Seeker and a PoE2 jewel.
        let lines = target.iter().filter(|id| self.node(**id).is_some_and(TreeNode::is_ascendancy)).filter_map(|id| held.chosen_entry(self, *id)).flat_map(|e| e.stats);
        let other_starts: Vec<String> = lines
            .chain(alloc.jewels.iter().filter(|j| target.contains(&j.socket)).flat_map(|j| j.lines.iter().cloned()))
            .filter_map(|line| {
                let rest = line.strip_prefix("Can Allocate Passives from the ").or_else(|| line.strip_prefix("Can Allocate Passive Skills from the "))?;
                rest.split_once("'s starting point").map(|(class, _)| class.to_owned())
            })
            .collect();
        let ascendancy_of = |id: u32| self.node(id).is_some_and(TreeNode::is_ascendancy);
        let kind_of = |id: u32| held.generated.get(&id).map(|g| g.kind).or_else(|| self.node(id).map(|n| n.kind));
        let mut visited: HashSet<u32> = have.clone();
        let mut order: Vec<u32> = Vec::new();
        for ascendancy in [false, true] {
            // Where the walk may start: the start node (allocated or not) and everything already taken.
            let mut stack: Vec<u32> = have.iter().copied().filter(|id| ascendancy_of(*id) == ascendancy).collect();
            stack.sort_unstable_by(|a, b| b.cmp(a));
            let starts = self.nodes.iter().filter(|n| match (ascendancy, n.kind) {
                (false, NodeKind::ClassStart) => {
                    target.contains(&n.id) || n.class_starts.iter().any(|s| class.is_some_and(|c| s.eq_ignore_ascii_case(c)) || other_starts.iter().any(|o| s.eq_ignore_ascii_case(o)))
                }
                (true, NodeKind::AscendancyStart) => target.contains(&n.id) || n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied()).any(|l| target.contains(&l) && ascendancy_of(l)),
                _ => false,
            });
            for start in starts {
                visited.insert(start.id);
                stack.push(start.id);
            }
            while let Some(&top) = stack.last() {
                // A PoE1 mastery is reached from a notable but leads nowhere: the notables
                // around it are not connected through it.
                if kind_of(top).is_none_or(|k| k == NodeKind::Mastery) {
                    stack.pop();
                    continue;
                }
                let mut next: Vec<u32> = held
                    .neighbours(self, top)
                    .filter(|id| target.contains(id) && !visited.contains(id))
                    .filter(|id| ascendancy_of(*id) == ascendancy && kind_of(*id).is_some_and(|k| !matches!(k, NodeKind::ClassStart | NodeKind::AscendancyStart)))
                    .collect();
                next.sort_unstable();
                // A mastery is picked once its notable is taken, so it never opens a branch on its own.
                match next.iter().copied().find(|id| kind_of(*id) != Some(NodeKind::Mastery)).or(next.first().copied()) {
                    Some(id) => {
                        visited.insert(id);
                        order.push(id);
                        stack.push(id);
                    }
                    None => {
                        stack.pop();
                    }
                }
            }
        }
        let mut unreachable: Vec<u32> = held.ids.iter().copied().filter(|id| !visited.contains(id)).collect();
        unreachable.sort_unstable();
        order.extend(unreachable);
        order
    }

    /// The PoE2 `PassiveSkills` ids of a build's passives, in the build's order, for writing a
    /// Build Planner file. Ids without a string id in this tree are returned in the second list.
    pub fn string_ids(&self, alloc: &Allocation) -> (Vec<(u32, String)>, Vec<u32>) {
        let mut found = Vec::new();
        let mut missing = Vec::new();
        for id in self.allocated_ids(alloc) {
            match self.node(id).and_then(|n| n.string_id.clone()) {
                Some(s) => found.push((id, s)),
                None => missing.push(id),
            }
        }
        (found, missing)
    }
}

/// Difference between two stages of a build; see [`PassiveTree::diff`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeDiff {
    /// Passives the later stage adds.
    pub added: Vec<SummaryEntry>,
    /// Passives the later stage no longer has.
    pub removed: Vec<SummaryEntry>,
    /// Number of nodes both stages have, class and ascendancy start nodes included.
    pub unchanged: usize,
    /// Passives both stages have with another choice: a mastery's effect, or the option or
    /// attribute of a PoE2 passive. `stats` is the later stage's choice.
    pub masteries_changed: Vec<SummaryEntry>,
    /// Passive points the additions cost (start nodes, free nodes and ascendancy passives
    /// excluded), counted as [`PointsSpent`] does.
    pub added_points: u32,
    /// Passive points the removals give back.
    pub removed_points: u32,
}

/// One step of [`PassiveTree::levelling_order`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevellingStep {
    /// Node id.
    pub id: u32,
    /// Node name.
    pub name: String,
    /// Kind of node.
    pub kind: NodeKind,
    /// An ascendancy passive (taken with ascendancy points, independently of the main tree).
    pub ascendancy: bool,
    /// The passive is given up in this step rather than taken.
    pub refund: bool,
    /// Taking it costs no point.
    pub free: bool,
    /// What to choose on it: the attribute, or the lines of the effect. Empty where nothing is
    /// left to choose, or the build does not say what it chose.
    pub choice: Vec<String>,
    /// The PoE2 weapon set the passive is bound to.
    pub weapon_set: Option<u32>,
}

impl TreeLayout {
    /// Lays out `tree` for the build described by `alloc`.
    pub fn new(tree: &PassiveTree, alloc: &Allocation) -> Self {
        // What the build lists, resolved to numbers (string ids are PoE2 Build Planner ids).
        let resolved: Vec<(&String, Option<u32>)> = alloc.nodes.iter().map(|raw| (raw, tree.resolve_node(raw))).collect();
        let raw_ids: HashSet<u32> = resolved.iter().filter_map(|(_, id)| *id).collect();
        let cluster = tree.cluster_build(&raw_ids, alloc);
        let generated: HashMap<u32, &GeneratedNode> = cluster.nodes.iter().map(|n| (n.id, n)).collect();

        let selected = tree.chosen_effects(alloc);
        let grown = tree.grown_passives(alloc);
        let mut unknown_ids: Vec<String> = Vec::new();
        let mut allocated: HashSet<u32> = HashSet::new();
        let mut order: Vec<u32> = Vec::new();
        for (raw, id) in &resolved {
            // Old Path of Building numbering of cluster passives is translated first.
            let id = id.map(|id| cluster.legacy.get(&id).copied().filter(|to| generated.contains_key(to)).unwrap_or(id));
            match id.filter(|id| tree.node(*id).is_some() || generated.contains_key(id)) {
                Some(id) => {
                    if allocated.insert(id) {
                        order.push(id);
                    }
                }
                // A choice, not a passive.
                None if id.is_some_and(|id| tree.variant_parent(id).is_some()) => {}
                None => unknown_ids.push((*raw).clone()),
            }
        }
        for node in cluster.nodes.iter().filter(|n| n.imported) {
            if allocated.insert(node.id) {
                order.push(node.id);
            }
        }
        let unknown_allocated = unknown_ids.len() as u32;

        // Ascendancies to draw, lower-cased ids: the named ones plus any with an allocated node.
        let class = alloc.class.as_deref().map(str::trim).filter(|c| !c.is_empty());
        let mut shown: HashSet<String> = HashSet::new();
        let mut primary: Option<String> = None;
        for (i, name) in [&alloc.ascendancy, &alloc.secondary_ascendancy].into_iter().enumerate() {
            if let Some(id) = name.as_deref().and_then(|n| tree.resolve_ascendancy(class, n)) {
                shown.insert(id.to_ascii_lowercase());
                if i == 0 {
                    primary = Some(id.to_string());
                }
            }
        }
        for id in &allocated {
            if let Some(a) = tree.node(*id).and_then(|n| n.ascendancy.as_deref()) {
                shown.insert(a.to_ascii_lowercase());
            }
        }
        let is_shown = |a: &str| shown.contains(&a.to_ascii_lowercase());
        // A `.build` file names only the ascendancy: the class is the one it belongs to.
        let class: Option<String> = class.map(str::to_string).filter(|c| tree.classes().iter().any(|k| k.name.eq_ignore_ascii_case(c))).or_else(|| {
            let id = primary.as_deref()?;
            tree.classes().iter().find(|c| c.ascendancies.iter().any(|a| a.id == id)).map(|c| c.name.clone())
        });
        let class = class.as_deref();

        let starts_allocated = tree.nodes().iter().any(|n| n.kind == NodeKind::ClassStart && allocated.contains(&n.id));
        // PoE2 passives that only exist once a choice has been made: the passive and the effect to choose.
        let choices_of = |n: &TreeNode| n.requires_nodes.iter().filter_map(|id| Some((tree.variant_parent(*id)?, *id))).collect::<Vec<_>>().into_iter();
        // The placeholders a Putrid Seed in an allocated socket has turned into passives.
        let seeded: HashSet<&str> = tree.seeds(alloc).filter(|(jewel, _)| allocated.contains(&jewel.socket)).map(|(_, layout)| layout).collect();
        let placeholder = |n: &TreeNode| n.proxy && !n.proxy_key.as_deref().is_some_and(|k| seeded.contains(k));
        let visible = |n: &TreeNode| -> bool {
            if generated.contains_key(&n.id) {
                // Replaced by the copy placed on its cluster jewel's ring.
                return false;
            }
            if allocated.contains(&n.id) {
                return true;
            }
            if placeholder(n) {
                return false;
            }
            if let Some(a) = &n.ascendancy
                && !is_shown(a)
                && !n.options.iter().any(|o| o.ascendancy.as_deref().is_some_and(is_shown))
            {
                return false;
            }
            if let Some(a) = &n.requires_ascendancy
                && !is_shown(a)
            {
                return false;
            }
            // Passives behind a choice lie on top of those behind the other choices.
            if choices_of(n).any(|(parent, effect)| selected.get(&parent) != Some(&effect)) {
                return false;
            }
            if n.kind == NodeKind::ClassStart {
                return match class {
                    Some(c) => n.class_starts.iter().any(|s| s.eq_ignore_ascii_case(c)),
                    // Unknown class: the allocated start says which one it is.
                    None => !starts_allocated,
                };
            }
            true
        };

        let overrides: HashMap<u32, &NodeOverride> = alloc.overrides.iter().map(|o| (o.node, o)).collect();
        let jewels: HashMap<u32, &SocketedJewel> = alloc.jewels.iter().map(|j| (cluster.legacy.get(&j.socket).copied().unwrap_or(j.socket), j)).collect();
        let mut nodes: Vec<DrawNode> = Vec::new();
        let mut drawn: HashSet<u32> = HashSet::new();
        let (mut main_points, mut ascendancy_points, mut bloodline_points) = (PointsSpent::default(), 0u32, 0u32);
        let mut summary = TreeSummary::default();
        let entry = |n: &DrawNode| SummaryEntry { id: n.id, name: n.name.clone(), stats: n.stats.clone(), kind: n.kind, x: n.x, y: n.y };
        // Those replace placeholders in the same spots (Master at Arms: "Select a Warband to reveal…").
        let revealed: Vec<[f32; 2]> = tree.nodes().iter().filter(|n| choices_of(n).len() > 0 && visible(n)).map(|n| [n.x, n.y]).collect();
        let replaced = |n: &TreeNode| revealed.iter().any(|p| (p[0] - n.x).abs() < 1.0 && (p[1] - n.y).abs() < 1.0) && choices_of(n).len() == 0 && !allocated.contains(&n.id);
        for n in tree.nodes().iter().filter(|n| visible(n) && !replaced(n)) {
            let is_allocated = allocated.contains(&n.id);
            // PoE2 switchable nodes read differently for some classes and ascendancies.
            let option = n.options.iter().find(|o| {
                class.is_some_and(|c| o.key.eq_ignore_ascii_case(c)) || primary.as_deref().is_some_and(|a| o.key.eq_ignore_ascii_case(a))
            });
            let mut name = option.and_then(|o| o.name.clone()).unwrap_or_else(|| n.name.clone());
            let mut stats = option.and_then(|o| o.stats.clone()).unwrap_or_else(|| n.stats.clone());
            let mut icon = option.and_then(|o| o.icon.clone()).or_else(|| n.icon.clone());
            if is_allocated
                && let Some(chosen) = selected.get(&n.id).and_then(|e| tree.mastery_effect_text(n.id, *e))
            {
                // A PoE2 passive keeps what it grants whichever effect is chosen.
                if n.kind == NodeKind::Mastery {
                    stats.clear();
                }
                stats.extend_from_slice(chosen);
            } else if n.kind != NodeKind::Mastery && !n.mastery_effects.is_empty() {
                stats.push("One of:".into());
                stats.extend(n.mastery_effects.iter().map(|e| format!("• {}", e.stats.join("; "))));
            }
            // A PoE2 attribute passive reads as the attribute the build chose for it.
            let attribute = alloc.attributes.iter().find(|(id, _)| *id == n.id && is_allocated).map(|(_, a)| a.clone());
            if let Some(a) = &attribute {
                match n.choices.iter().find(|c| c.key.eq_ignore_ascii_case(a)) {
                    Some(choice) => {
                        stats = choice.stats.clone().unwrap_or_else(|| vec![format!("+5 to {a}")]);
                        icon = choice.icon.clone().or(icon);
                    }
                    None => {
                        let mut swapped = false;
                        for line in &mut stats {
                            if line.contains("any Attribute") {
                                *line = line.replace("any Attribute", a);
                                swapped = true;
                            }
                        }
                        if !swapped {
                            stats = vec![format!("+5 to {a}")];
                        }
                    }
                }
                name = a.clone();
            }
            // The trees of older PoE2 versions name this one after some passive of the ascendancy.
            if n.kind == NodeKind::AscendancyStart
                && option.is_none()
                && let Some(a) = n.ascendancy.as_deref().and_then(|a| tree.ascendancy(None, a))
            {
                name = a.name.clone();
            }
            if let Some(g) = grown.get(&n.id) {
                (name, stats) = (g.name.clone(), g.stats.clone());
                icon = g.icon.clone().or(icon);
            }
            // Tattoos and timeless jewels replace the passive outright.
            let changed = overrides.get(&n.id).filter(|_| !matches!(n.kind, NodeKind::ClassStart | NodeKind::AscendancyStart));
            if let Some(o) = changed {
                name = o.name.clone();
                stats = o.stats.clone();
                icon = o.icon.clone().or(icon);
            }
            let weapon_set = alloc.weapon_set_of(n.id).filter(|_| is_allocated);
            let jewel = jewels.get(&n.id).filter(|_| n.kind == NodeKind::JewelSocket);
            let node = DrawNode {
                id: n.id,
                x: n.x,
                y: n.y,
                radius_class: n.kind.radius_class(),
                kind: n.kind,
                allocated: is_allocated,
                name,
                stats,
                ascendancy: n.is_ascendancy(),
                attribute,
                weapon_set,
                mastery_chosen: is_allocated && n.kind == NodeKind::Mastery && selected.contains_key(&n.id),
                icon,
                reminder: n.reminder.clone(),
                flavour: n.flavour.clone(),
                changed_by: changed.map(|o| o.source.clone()).or_else(|| grown.get(&n.id).map(|g| g.jewel.clone())),
                generated: false,
                jewel: jewel.map(|j| j.name.clone()),
            };
            if is_allocated {
                match n.kind {
                    NodeKind::ClassStart | NodeKind::AscendancyStart => {}
                    _ if n.free => {}
                    _ if n.is_ascendancy() && n.bloodline => bloodline_points += 1,
                    _ if n.is_ascendancy() => ascendancy_points += 1,
                    _ => main_points.add(weapon_set),
                }
                match n.kind {
                    NodeKind::Keystone => summary.keystones.push(entry(&node)),
                    NodeKind::Notable => summary.notables.push(entry(&node)),
                    NodeKind::AscendancyNotable => summary.ascendancy_notables.push(entry(&node)),
                    // PoE2 cluster emblems are never allocated, so this is PoE1 only.
                    NodeKind::Mastery => {
                        let mut e = entry(&node);
                        if !node.mastery_chosen {
                            e.stats.clear();
                        }
                        summary.masteries.push(e);
                    }
                    NodeKind::JewelSocket => {
                        if let Some(j) = jewel {
                            let mut e = entry(&node);
                            e.name = j.name.clone();
                            e.stats = j.lines.clone();
                            summary.jewels.push(e);
                        }
                    }
                    _ => {}
                }
                if node.changed_by.is_some() {
                    summary.changed.push(entry(&node));
                }
            }
            drawn.insert(n.id);
            nodes.push(node);
        }
        // The passives built for cluster jewels.
        for g in &cluster.nodes {
            let is_allocated = allocated.contains(&g.id);
            let jewel = jewels.get(&g.id).filter(|_| g.kind == NodeKind::JewelSocket);
            let node = DrawNode {
                id: g.id,
                x: g.x,
                y: g.y,
                radius_class: g.kind.radius_class(),
                kind: g.kind,
                allocated: is_allocated,
                name: g.name.clone(),
                stats: g.stats.clone(),
                ascendancy: false,
                attribute: None,
                weapon_set: None,
                mastery_chosen: false,
                icon: g.icon.clone(),
                reminder: g.reminder.clone(),
                flavour: g.flavour.clone(),
                changed_by: None,
                generated: true,
                jewel: jewel.map(|j| j.name.clone()),
            };
            if is_allocated {
                if g.kind != NodeKind::Mastery {
                    main_points.add(None);
                }
                match g.kind {
                    NodeKind::Keystone => summary.keystones.push(entry(&node)),
                    NodeKind::Notable => summary.cluster_notables.push(entry(&node)),
                    NodeKind::JewelSocket => {
                        if let Some(j) = jewel {
                            let mut e = entry(&node);
                            e.name = j.name.clone();
                            e.stats = j.lines.clone();
                            summary.jewels.push(e);
                        }
                    }
                    _ => {}
                }
            }
            drawn.insert(g.id);
            nodes.push(node);
        }
        nodes.sort_by_key(|n| n.id);
        for list in [
            &mut summary.keystones,
            &mut summary.notables,
            &mut summary.ascendancy_notables,
            &mut summary.masteries,
            &mut summary.cluster_notables,
            &mut summary.jewels,
            &mut summary.changed,
        ] {
            list.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        }
        let names = |list: &[SummaryEntry]| list.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
        let (keystones, notables, ascendancy_notables) = (names(&summary.keystones), names(&summary.notables), names(&summary.ascendancy_notables));

        let mut edges: Vec<DrawEdge> = Vec::new();
        let mut seen: HashSet<(u32, u32)> = HashSet::new();
        // PoE2: passives the game draws no line to (the armour bonuses around Smith's Masterwork).
        let unconnected = |n: &TreeNode| n.flags.iter().any(|f| f == "hideConnection");
        let hidden_end = |n: &TreeNode| matches!(n.kind, NodeKind::ClassStart | NodeKind::Mastery) || placeholder(n);
        for from in tree.nodes().iter().filter(|n| drawn.contains(&n.id) && !generated.contains_key(&n.id) && !hidden_end(n)) {
            for link in &from.out {
                let Some(to) = tree.node(link.id).filter(|t| drawn.contains(&t.id) && !generated.contains_key(&t.id) && !hidden_end(t)) else { continue };
                if from.ascendancy != to.ascendancy || unconnected(from) || unconnected(to) || !seen.insert((from.id.min(to.id), from.id.max(to.id))) {
                    continue;
                }
                edges.push(DrawEdge {
                    from: [from.x, from.y],
                    to: [to.x, to.y],
                    arc: tree.link_arc(from, to, *link),
                    allocated: allocated.contains(&from.id) && allocated.contains(&to.id),
                    from_id: from.id,
                    to_id: to.id,
                });
            }
        }
        let position = |id: u32| generated.get(&id).map(|g| [g.x, g.y]).or_else(|| tree.node(id).map(|n| [n.x, n.y]));
        for (a, b, ring) in &cluster.edges {
            let (Some(from), Some(to)) = (position(*a), position(*b)) else { continue };
            if !drawn.contains(a) || !drawn.contains(b) || !seen.insert((*a.min(b), *a.max(b))) {
                continue;
            }
            let arc = ring.filter(|(_, radius)| *radius > 0.0).map(|(centre, radius)| {
                minor_arc([f64::from(centre[0]), f64::from(centre[1])], f64::from(radius), [f64::from(from[0]), f64::from(from[1])], [f64::from(to[0]), f64::from(to[1])])
            });
            edges.push(DrawEdge { from, to, arc, allocated: allocated.contains(a) && allocated.contains(b), from_id: *a, to_id: *b });
        }

        let bounds = Bounds::of(nodes.iter()).unwrap_or(Bounds { min: [0.0; 2], max: [0.0; 2] });
        let allocated_bounds = Bounds::of(nodes.iter().filter(|n| n.allocated));
        let allocated_main_bounds = Bounds::of(nodes.iter().filter(|n| n.allocated && !n.ascendancy));
        TreeLayout {
            nodes,
            edges,
            bounds,
            allocated_bounds,
            allocated_main_bounds,
            main_points,
            ascendancy_points,
            bloodline_points,
            keystones,
            notables,
            ascendancy_notables,
            unknown_allocated,
            unknown_ids,
            order,
            summary,
            total_points: tree.points(),
            clusters: cluster.graphs,
        }
    }

    /// The visible node closest to `(x, y)` within `max_dist` tree units of its centre,
    /// for hover hit-testing. A linear scan: a few thousand nodes at most.
    pub fn nearest(&self, x: f32, y: f32, max_dist: f32) -> Option<&DrawNode> {
        let dist2 = |n: &DrawNode| (n.x - x) * (n.x - x) + (n.y - y) * (n.y - y);
        self.nodes.iter().map(|n| (dist2(n), n)).filter(|(d, _)| *d <= max_dist * max_dist).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, n)| n)
    }

    /// Drawn node with the given id.
    pub fn node(&self, id: u32) -> Option<&DrawNode> {
        self.nodes.binary_search_by_key(&id, |n| n.id).ok().map(|i| &self.nodes[i])
    }
}

/// Cluster jewel data from `src/Data/ClusterJewels.lua` of Path of Building (MIT licence,
/// <https://github.com/PathOfBuildingCommunity/PathOfBuilding>), reduced to what placing the
/// passives needs. `S|size|tag|name|icon|mastery icon|stats|enchant text when it differs`,
/// `N|notable|sort order`, `K|keystone`, `O|proxy node|first orbit position per jewel size`.
/// `@` stands for `Art/2DArt/SkillIcons/passives/`.
const CLUSTER_TABLE: &str = r#"S|0|affliction_maximum_life|Life|@IncreasedMaximumLifeNode.png||4% increased maximum Life|
S|0|affliction_maximum_energy_shield|Energy Shield|@EnergyShieldNode.png||6% increased maximum Energy Shield|
S|0|affliction_maximum_mana|Mana|@MaxManaNode.png||6% increased maximum Mana|
S|0|affliction_armour|Armour|@ArmourNode.png||15% increased Armour|
S|0|affliction_evasion|Evasion|@EvasionNode.png||15% increased Evasion Rating|
S|0|affliction_chance_to_block_attack_damage|Chance to Block Attack Damage|@BlockAttackDmgNode.png||+2% Chance to Block Attack Damage|
S|0|affliction_chance_to_block_spell_damage|Chance to Block Spell Damage|@BlockSpellDmgNode.png||2% Chance to Block Spell Damage|
S|0|affliction_fire_resistance|Fire Resistance|@FireResistNode.png||+15% to Fire Resistance|
S|0|affliction_cold_resistance|Cold Resistance|@ColdResistNode.png||+15% to Cold Resistance|
S|0|affliction_lightning_resistance|Lightning Resistance|@LightningResistNode.png||+15% to Lightning Resistance|
S|0|affliction_chaos_resistance|Chaos Resistance|@ChaosResistNode.png||+12% to Chaos Resistance|
S|0|affliction_chance_to_dodge_attacks|Chance to Suppress Spell Damage|@DodgeAtksNode.png||+4% chance to Suppress Spell Damage|
S|0|affliction_strength|Strength|@plusstrength.png||+10 to Strength|
S|0|affliction_dexterity|Dexterity|@plusdexterity.png||+10 to Dexterity|
S|0|affliction_intelligence|Intelligence|@plusintelligence.png||+10 to Intelligence|
S|0|affliction_reservation_efficiency_small|Reservation Efficiency|@AuraEffectNode.png||6% increased Mana Reservation Efficiency of Skills|
S|0|affliction_curse_effect_small|Curse Effect|@CurseEffectNode.png||2% increased Effect of your Curses|
S|1|affliction_fire_damage_over_time_multiplier|Fire Damage over Time|@FireDamageOverTimeNode.png|@AltFireDamageMastery.png|12% increased Burning Damage|
S|1|affliction_chaos_damage_over_time_multiplier|Chaos Damage over Time|@ChaosDamageOverTimeNode.png|@AltChaosDamageMastery.png|12% increased Chaos Damage over Time|
S|1|affliction_physical_damage_over_time_multiplier|Physical Damage over Time|@PhysicalDamageOverTimeNode.png|@AltBloodMastery.png|12% increased Physical Damage over Time|
S|1|affliction_cold_damage_over_time_multiplier|Cold Damage over Time|@ColdDamageOverTimeNode.png|@AltColdDamageMastery.png|12% increased Cold Damage over Time|
S|1|affliction_damage_over_time_multiplier|Damage over Time|@DamageOverTimeNode.png|@AltDamageOverTimeMultiplierMastery.png|10% increased Damage over Time|
S|1|affliction_aura_effect|Aura Effect (Legacy)|@AuraEffectNode.png|@AltMasteryAuras.png|3% increased effect of Non-Curse Auras from your Skills|
S|1|affliction_curse_effect|Curse Effect (Legacy)|@CurseEffectNode.png|@AltMasteryCurse.png|2% increased Effect of your Curses|
S|1|affliction_damage_while_you_have_a_herald|Damage while you have a Herald|@DmgHeraldSkillsNode.png|@AltDamageWithHeraldMastery.png|10% increased Damage while affected by a Herald|
S|1|affliction_minion_damage_while_you_have_a_herald|Minion Damage while you have a Herald|@MinionDmgHeraldSkillsNode.png|@AltMinionDamageHeraldMastery.png|Minions deal 10% increased Damage while you are affected by a Herald|
S|1|affliction_warcry_buff_effect|Exerted Attack Damage|@IncreasedWarcryNode.png|@AltWarcryMastery.png|Exerted Attacks deal 20% increased Damage|
S|1|affliction_critical_chance|Critical Chance|@IncreaseCritChanceNode.png|@AltMasteryGroupCrit.png|15% increased Critical Strike Chance|
S|1|affliction_minion_life|Minion Life|@IncreaseMinionLifeNode.png|@AltMasteryGroupMinions.png|Minions have 12% increased maximum Life|
S|1|affliction_area_damage|Area Damage|@AreaDmgNode.png|@AltAreaDamageMastery.png|10% increased Area Damage|
S|1|affliction_projectile_damage|Projectile Damage|@ProjectileDmgNode.png|@AltMasteryProjectiles.png|10% increased Projectile Damage|
S|1|affliction_trap_and_mine_damage|Trap and Mine Damage|@TrapAndMineDmgNode.png|@AltMasteryTraps.png|12% increased Trap Damage~12% increased Mine Damage|
S|1|affliction_totem_damage|Totem Damage|@TotemDmgNode.png|@AltMasteryTotem.png|12% increased Totem Damage|
S|1|affliction_brand_damage|Brand Damage|@BrandDmgNode.png|@AltMasteryBrand.png|12% increased Brand Damage|
S|1|affliction_channelling_skill_damage|Channelling Skill Damage|@DmgWhenChannelSkillsNode.png|@AltMasteryChannelling.png|Channelling Skills deal 12% increased Damage|
S|1|affliction_flask_duration|Flask Duration|@FlaskDurationnode.png|@AltMasteryFlasks.png|6% increased Flask Effect Duration|
S|1|affliction_life_and_mana_recovery_from_flasks|Life and Mana recovery from Flasks|@LifeManaFlasksrecoverynode.png|@AltMasteryFlasks.png|10% increased Life Recovery from Flasks~10% increased Mana Recovery from Flasks|
S|2|affliction_axe_and_sword_damage|Axe and Sword Damage|@NodeAxeandSwordDamage.png|@AltMasteryGroupSwordAndAxe.png|Axe Attacks deal 12% increased Damage with Hits and Ailments~Sword Attacks deal 12% increased Damage with Hits and Ailments|
S|2|affliction_mace_and_staff_damage|Mace and Staff Damage|@NodeMaceandStaffDamage.png|@AltMasteryGroupMaceAndStaff.png|Staff Attacks deal 12% increased Damage with Hits and Ailments~Mace or Sceptre Attacks deal 12% increased Damage with Hits and Ailments|
S|2|affliction_dagger_and_claw_damage|Dagger and Claw Damage|@NodeDaggerandClawDamage.png|@AltDaggerClawDamageMastery.png|Claw Attacks deal 12% increased Damage with Hits and Ailments~Dagger Attacks deal 12% increased Damage with Hits and Ailments|
S|2|affliction_bow_damage|Bow Damage|@NodeBowDamage.png|@AltMasteryGroupBow.png|12% increased Damage with Bows~12% increased Damage Over Time with Bow Skills|
S|2|affliction_wand_damage|Wand Damage|@NodeWandDamage.png|@AltMasteryGroupWand.png|Wand Attacks deal 12% increased Damage with Hits and Ailments|
S|2|affliction_damage_with_two_handed_melee_weapons|Damage with Two Handed Weapons|@NodeTwoHandedMeleeDamage.png|@AltMasteryGroupTwoHands.png|12% increased Damage with Two Handed Weapons|
S|2|affliction_attack_damage_while_dual_wielding_|Attack Damage while Dual Wielding|@NodeDualWieldingDamage.png|@AltMasteryGroupDualWield.png|12% increased Attack Damage while Dual Wielding|
S|2|affliction_attack_damage_while_holding_a_shield|Attack Damage while holding a Shield|@NodeHoldingShieldDamage.png|@AltMasteryGroupShield.png|12% increased Attack Damage while holding a Shield|
S|2|affliction_attack_damage_|Attack Damage|@IncreasedAttackDamageNode.png|@AltAttackDamageMastery.png|10% increased Attack Damage|
S|2|affliction_spell_damage|Spell Damage|@IncreasedSpellDamageNode.png|@AltMasteryGroupCast.png|10% increased Spell Damage|
S|2|affliction_elemental_damage|Elemental Damage|@ElementalDamagenode.png|@AltMasteryElementalDamage.png|10% increased Elemental Damage|
S|2|affliction_physical_damage|Physical Damage|@PhysicalDamagenode2.png|@AltMasteryPhysicalDamage.png|12% increased Physical Damage|
S|2|affliction_fire_damage|Fire Damage|@FireDamagenode.png|@AltMasteryGroupFire.png|12% increased Fire Damage|
S|2|affliction_lightning_damage|Lightning Damage|@LightningDamagenode.png|@AltMasteryGroupLightning.png|12% increased Lightning Damage|
S|2|affliction_cold_damage|Cold Damage|@ColdDamagenode.png|@AltMasteryGroupCold.png|12% increased Cold Damage|
S|2|affliction_chaos_damage|Chaos Damage|@ChaosDamagenode.png|@AltMasteryChaos.png|12% increased Chaos Damage|
S|2|affliction_minion_damage|Minion Damage|@IncreasedMinionDamageNode.png|@AltMasteryGroupMinions.png|Minions deal 10% increased Damage|
N|Prodigious Defence|11274
N|Advance Guard|11275
N|Gladiatorial Combat|11276
N|Strike Leader|11277
N|Powerful Ward|11278
N|Enduring Ward|11279
N|Gladiator's Fortitude|11280
N|Precise Retaliation|11281
N|Veteran Defender|11282
N|Iron Breaker|11283
N|Deep Cuts|11284
N|Master the Fundamentals|11285
N|Force Multiplier|11286
N|Furious Assault|11287
N|Vicious Skewering|11288
N|Grim Oath|11289
N|Battle-Hardened|11290
N|Replenishing Presence|11291
N|Master of Command|11292
N|Spiteful Presence|11293
N|Purposeful Harbinger|11294
N|Destructive Aspect|11295
N|Electric Presence|11296
N|Volatile Presence|11297
N|Righteous Path|11298
N|Skullbreaker|11299
N|Pressure Points|11300
N|Overwhelming Malice|11301
N|Magnifier|11302
N|Savage Response|11303
N|Eye of the Storm|11304
N|Basics of Pain|11305
N|Quick Getaway|11306
N|Assert Dominance|11307
N|Vast Power|11308
N|Powerful Assault|11309
N|Intensity|11310
N|Titanic Swings|11311
N|Towering Threat|11312
N|Ancestral Echo|11313
N|Ancestral Reach|11314
N|Ancestral Might|11315
N|Ancestral Preservation|11316
N|Snaring Spirits|11317
N|Sleepless Sentries|11318
N|Ancestral Guidance|11319
N|Ancestral Inspiration|11320
N|Vital Focus|11321
N|Unrestrained Focus|11322
N|Unwavering Focus|11323
N|Enduring Focus|11324
N|Precise Focus|11325
N|Stoic Focus|11326
N|Hex Breaker|11327
N|Arcane Adept|11328
N|Distilled Perfection|11329
N|Spiked Concoction|11330
N|Fasting|11331
N|Mender's Wellspring|11332
N|Special Reserve|11333
N|Numbing Elixir|11334
N|Mob Mentality|11335
N|Cry Wolf|11336
N|Haunting Shout|11337
N|Lead By Example|11338
N|Provocateur|11339
N|Warning Call|11340
N|Rattling Bellow|11341
N|Bloodscent|11342
N|Run Through|11343
N|Wound Aggravation|11344
N|Overlord|11345
N|Expansive Might|11346
N|Weight Advantage|11347
N|Wind-up|11348
N|Fan of Blades|11349
N|Disease Vector|11350
N|Arcing Shot|11351
N|Tempered Arrowheads|11352
N|Broadside|11353
N|Explosive Force|11354
N|Opportunistic Fusilade|11355
N|Storm's Hand|11356
N|Battlefield Dominator|11357
N|Martial Mastery|11358
N|Surefooted Striker|11359
N|Graceful Execution|11360
N|Brutal Infamy|11361
N|Fearsome Warrior|11362
N|Combat Rhythm|11363
N|Hit and Run|11364
N|Insatiable Killer|11365
N|Mage Bane|11366
N|Martial Momentum|11367
N|Deadly Repartee|11368
N|Quick and Deadly|11369
N|Smite the Weak|11370
N|Heavy Hitter|11371
N|Martial Prowess|11372
N|Calamitous|11373
N|Devastator|11374
N|Fuel the Fight|11375
N|Drive the Destruction|11376
N|Feed the Fury|11377
N|Seal Mender|11378
N|Conjured Wall|11379
N|Arcane Heroism|11380
N|Practiced Caster|11381
N|Burden Projection|11382
N|Thaumophage|11383
N|Essence Rush|11384
N|Sap Psyche|11385
N|Sadist|11386
N|Corrosive Elements|11387
N|Doryani's Lesson|11388
N|Disorienting Display|11389
N|Prismatic Heart|11390
N|Widespread Destruction|11391
N|Master of Fire|11392
N|Smoking Remains|11393
N|Cremator|11394
N|Snowstorm|11395
N|Storm Drinker|11396
N|Paralysis|11397
N|Supercharge|11398
N|Blanketed Snow|11399
N|Cold to the Core|11400
N|Cold-Blooded Killer|11401
N|Touch of Cruelty|11402
N|Unwaveringly Evil|11403
N|Unspeakable Gifts|11404
N|Dark Ideation|11405
N|Unholy Grace|11406
N|Wicked Pall|11407
N|Renewal|11408
N|Raze and Pillage|11409
N|Rotten Claws|11410
N|Call to the Slaughter|11411
N|Skeletal Atrophy|11704
N|Hulking Corpses|11412
N|Vicious Bite|11413
N|Primordial Bond|11414
N|Blowback|11415
N|Fan the Flames|11416
N|Cooked Alive|11417
N|Burning Bright|11418
N|Wrapped in Flame|11419
N|Vivid Hues|11420
N|Rend|11421
N|Disorienting Wounds|11422
N|Compound Injury|11423
N|Blood Artist|14129
N|Phlebotomist|14130
N|Septic Spells|11424
N|Low Tolerance|11425
N|Steady Torment|11426
N|Eternal Suffering|11427
N|Eldritch Inspiration|11428
N|Wasting Affliction|11429
N|Haemorrhage|11430
N|Flow of Life|11431
N|Exposure Therapy|11432
N|Brush with Death|11433
N|Vile Reinvigoration|11434
N|Circling Oblivion|11435
N|Brewed for Potency|11436
N|Astonishing Affliction|11437
N|Cold Conduction|11438
N|Inspired Oppression|11439
N|Chilling Presence|11440
N|Deep Chill|11441
N|Blast-Freeze|11442
N|Thunderstruck|11443
N|Stormrider|11444
N|Overshock|11445
N|Evil Eye|11446
N|Evil Eye|11447
N|Forbidden Words|11448
N|Doedre's Spite|11449
N|Victim Maker|11450
N|Master of Fear|11451
N|Wish for Death|11452
N|Heraldry|11453
N|Endbringer|11454
N|Cult-Leader|11455
N|Empowered Envoy|11456
N|Dark Messenger|11457
N|Agent of Destruction|11458
N|Lasting Impression|11459
N|Self-Fulfilling Prophecy|11460
N|Invigorating Portents|11461
N|Pure Agony|11462
N|Disciples|11463
N|Dread March|11464
N|Blessed Rebirth|11465
N|Life from Death|11466
N|Feasting Fiends|11467
N|Bodyguards|11468
N|Follow-Through|11469
N|Streamlined|11470
N|Shrieking Bolts|11471
N|Eye to Eye|11472
N|Repeater|11473
N|Aerodynamics|11474
N|Chip Away|11475
N|Seeker Runes|11476
N|Remarkable|11477
N|Brand Loyalty|11478
N|Holy Conquest|11479
N|Grand Design|11480
N|Set and Forget|11481
N|Expert Sabotage|11482
N|Guerilla Tactics|11483
N|Expendability|11484
N|Arcane Pyrotechnics|11485
N|Surprise Sabotage|11486
N|Careful Handling|11487
N|Peak Vigour|11488
N|Fettle|11489
N|Feast of Flesh|11490
N|Sublime Sensation|11491
N|Surging Vitality|11492
N|Peace Amidst Chaos|11493
N|Adrenaline|11494
N|Wall of Muscle|11495
N|Mindfulness|11496
N|Liquid Inspiration|11497
N|Openness|11498
N|Daring Ideas|11499
N|Clarity of Purpose|11500
N|Scintillating Idea|11501
N|Holistic Health|11502
N|Genius|11503
N|Improvisor|11504
N|Stubborn Student|11505
N|Savour the Moment|11506
N|Energy From Naught|11507
N|Will Shaper|11508
N|Spring Back|11509
N|Conservation of Energy|11510
N|Heart of Iron|11511
N|Prismatic Carapace|11512
N|Militarism|11513
N|Second Skin|11514
N|Dragon Hunter|11515
N|Enduring Composure|11516
N|Prismatic Dance|11517
N|Natural Vigour|11518
N|Untouchable|11519
N|Shifting Shadow|11520
N|Readiness|11521
N|Confident Combatant|11522
N|Flexible Sentry|11523
N|Vicious Guard|11524
N|Mystical Ward|11525
N|Rote Reinforcement|11526
N|Mage Hunter|11527
N|Riot Queller|11528
N|One with the Shield|11529
N|Aerialist|11530
N|Elegant Form|11531
N|Darting Movements|11532
N|No Witnesses|11533
N|Molten One's Mark|11534
N|Fire Attunement|11535
N|Pure Might|11536
N|Blacksmith|11537
N|Non-Flammable|11538
N|Winter Prowler|11539
N|Hibernator|11540
N|Pure Guile|11541
N|Alchemist|11542
N|Antifreeze|11543
N|Wizardry|11544
N|Capacitor|11545
N|Pure Aptitude|11546
N|Sage|11547
N|Insulated|11548
N|Born of Chaos|11549
N|Antivenom|11550
N|Rot-Resistant|11551
N|Blessed|11552
N|Student of Decay|11553
N|Lord of Drought|12405
N|Blizzard Caller|12406
N|Tempt the Storm|12407
N|Misery Everlasting|12408
N|Exploit Weakness|12409
N|Self-Control|12414
N|Uncompromising|12415
N|Sublime Form|12416
N|Mortifying Aspect|12472
N|Frantic Aspect|12473
N|Introspection|12474
N|Hound's Mark|12410
N|Doedre's Gluttony|12411
N|Doedre's Apathy|12412
N|Master of the Maelstrom|12413
N|Aggressive Defence|15583
N|Holy Word|22467
N|Fiery Aegis|22468
K|Disciple of Kitava
K|Lone Messenger
K|Nature's Patience
K|Secrets of Suffering
K|Kineticism
K|Veteran's Awareness
K|Hollow Palm Technique
K|Pitfighter
O|43989|3,5,5
O|25134|0,11,11
O|30275|2,3,3
O|28650|1,1,1
O|48132|5,9,9
O|18756|4,7,7
O|55706|2,3,
O|26661|3,5,
O|13201|3,7,
O|40114|1,,
O|18361|2,,
O|7956|3,,
O|51233|5,9,
O|57194|5,11,
O|35853|0,1,
O|35313|4,,
O|44470|5,,
O|37147|0,,
O|25441|1,1,
O|28018|2,3,
O|53203|3,5,
O|3854|0,,
O|49951|1,,
O|22046|2,,
O|37898|5,11,
O|64166|1,1,
O|58355|2,3,
O|48128|5,,
O|27475|0,,
O|35070|1,,
O|35926|4,7,
O|33833|5,9,
O|50179|5,11,
O|36414|3,,
O|10643|4,,
O|56439|5,,
O|58194|3,5,
O|34013|4,7,
O|24452|5,9,
O|63754|2,,
O|54600|3,,
O|27819|4,,
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const POE1: &str = include_str!("../../../testdata/tree/poe1_3.30.0_trimmed.json");
    const POE2: &str = include_str!("../../../testdata/tree/poe2_pob_0_5_trimmed.json");

    fn poe1() -> PassiveTree {
        PassiveTree::from_json(Game::Poe1, POE1).unwrap()
    }

    fn poe2() -> PassiveTree {
        PassiveTree::from_json(Game::Poe2, POE2).unwrap()
    }

    fn close(node: &TreeNode, x: f32, y: f32, tolerance: f32) {
        assert!((node.x - x).abs() <= tolerance && (node.y - y).abs() <= tolerance, "{} {:?} at ({}, {}), expected ({x}, {y})", node.id, node.name, node.x, node.y);
    }

    #[test]
    fn a_cluster_jewels_kind_is_read_from_its_enchantment() {
        let large = ["Adds 8 Passive Skills (enchant)", "Added Small Passive Skills grant: 12% increased Physical Damage (enchant)", "{ Prefix Modifier \"Shining\" (Tier: 3) — Defences }"];
        assert_eq!(cluster_jewel_kind("Large Cluster Jewel", large), Some(("affliction_physical_damage", "Physical Damage")));
        // Small and medium curse jewels share their text; the size tells them apart.
        let curse = ["Added Small Passive Skills grant: 2% increased Effect of your Curses (enchant)"];
        assert_eq!(cluster_jewel_kind("Small Cluster Jewel", curse).map(|k| k.0), Some("affliction_curse_effect_small"));
        assert_eq!(cluster_jewel_kind("Medium Cluster Jewel", curse).map(|k| k.0), Some("affliction_curse_effect"));
        // A jewel from an older patch, with other numbers, is still known.
        assert_eq!(cluster_jewel_kind("Large Cluster Jewel", ["Added Small Passive Skills grant: 10% increased Physical Damage"]).map(|k| k.0), Some("affliction_physical_damage"));
        assert_eq!(cluster_jewel_kind("Large Cluster Jewel", ["Added Small Passive Skills grant: something new"]), None);
        assert_eq!(cluster_jewel_kind("Cobalt Jewel", large), None);
    }

    #[test]
    fn orbit_tables() {
        assert_eq!(orbit_angles_degrees(1), vec![0.0]);
        assert_eq!(orbit_angles_degrees(6), vec![0.0, 60.0, 120.0, 180.0, 240.0, 300.0]);
        let sixteen = orbit_angles_degrees(16);
        assert_eq!((sixteen[2], sixteen[6], sixteen[10], sixteen[14]), (45.0, 135.0, 225.0, 315.0));
        let forty = orbit_angles_degrees(40);
        assert_eq!(forty.len(), 40);
        assert_eq!((forty[4], forty[5], forty[6], forty[15], forty[39]), (40.0, 45.0, 50.0, 135.0, 350.0));
        assert!(forty.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(orbit_angles_degrees(72)[18], 90.0);
    }

    #[test]
    fn parses_poe1_kinds_and_metadata() {
        let tree = poe1();
        assert_eq!(tree.game(), Game::Poe1);
        assert_eq!(tree.skills_per_orbit(), [1, 6, 16, 16, 40, 72, 72]);
        assert_eq!(tree.orbit_radii(), [0.0, 82.0, 162.0, 335.0, 493.0, 662.0, 846.0]);
        assert_eq!(tree.classes().len(), 7);
        assert_eq!(tree.classes()[1].name, "Marauder");
        assert!(tree.classes()[1].ascendancies.iter().any(|a| a.id == "Juggernaut"));
        assert!(tree.alternate_ascendancies().iter().any(|a| a.id == "Oshabi" && a.name == "Oshabi Bloodline"));
        assert!(tree.node(0).is_none(), "the synthetic root is not a node");

        let kind = |id: u32| tree.node(id).unwrap().kind;
        assert_eq!(kind(47175), NodeKind::ClassStart);
        assert_eq!(tree.node(47175).unwrap().class_starts, ["Marauder"]);
        assert_eq!(kind(31628), NodeKind::Normal);
        assert_eq!(kind(58449), NodeKind::Notable);
        assert_eq!(kind(31961), NodeKind::Keystone);
        assert_eq!(tree.node(31961).unwrap().name, "Resolute Technique");
        assert_eq!(kind(26725), NodeKind::JewelSocket);
        assert_eq!(kind(44298), NodeKind::Mastery);
        assert_eq!(kind(17765), NodeKind::AscendancyStart);
        assert_eq!(kind(32115), NodeKind::AscendancyNormal);
        assert_eq!(kind(1734), NodeKind::AscendancyNotable);
        assert_eq!(tree.node(1734).unwrap().ascendancy.as_deref(), Some("Juggernaut"));
        assert!(tree.node(49951).unwrap().proxy, "position proxy");
        assert!(tree.node(36931).unwrap().proxy, "socket inside a proxy group");
        assert!(!tree.node(26725).unwrap().proxy);
        assert!(tree.node(30919).unwrap().free, "multiple-choice option");
        assert!(tree.node(31628).unwrap().icon.as_deref().unwrap().starts_with("Art/2DArt/SkillIcons/"));

        // Connections: `out` as listed, `incoming` derived.
        let start = tree.node(47175).unwrap();
        assert!(start.out.iter().any(|l| l.id == 31628) && start.out.iter().any(|l| l.id == 17765));
        assert!(tree.node(31628).unwrap().incoming.contains(&47175));
        assert!(tree.node(58449).unwrap().stats.iter().any(|s| s.contains("Physical Damage")));
    }

    /// Expected values were computed outside this crate (a Python script over the
    /// untrimmed 3.30.0 `data.json`, using the angle table of the export's README).
    #[test]
    fn poe1_positions() {
        let tree = poe1();
        // Orbit 0: the group centre.
        close(tree.node(47175).unwrap(), -2824.29, 1642.43, 0.01);
        // Orbit 3 (16 slots), index 12 = 270°: 335 units left of the centre.
        close(tree.node(31628).unwrap(), -3159.29, 1642.43, 0.01);
        // Orbit 3, index 9 = 210°.
        close(tree.node(50904).unwrap(), -2991.79, 1932.549, 0.01);
        // Orbit 2 (16 slots), index 13 = 300°, an index that differs from even spacing.
        close(tree.node(33098).unwrap(), -5267.486, 3726.59, 0.01);
        // Orbit 2, index 5 = 120° and index 7 = 150°.
        close(tree.node(62363).unwrap(), -6775.204, 2502.91, 0.01);
        close(tree.node(5152).unwrap(), -4354.9, 2564.176, 0.01);
        // Orbit 4 (40 slots): index 5 = 45° and index 15 = 135°, the irregular diagonals.
        close(tree.node(62595).unwrap(), -10507.696, 4477.646, 0.01);
        close(tree.node(56789).unwrap(), -10507.696, 5174.854, 0.01);
        // Orbit 4, index 17 = 150° and index 23 = 210°: past the diagonals, so off by one
        // or two slots against even spacing.
        close(tree.node(39916).unwrap(), -3458.46, -1470.619, 0.01);
        close(tree.node(31080).unwrap(), -3144.71, 3967.531, 0.01);
        // Orbit 1 (6 slots), index 1 = 60°.
        close(tree.node(49951).unwrap(), -10085.686, -116.185, 0.01);

        // Independent of any table: a node on orbit `o` is exactly `orbitRadii[o]` from its group.
        for n in tree.nodes() {
            let g = tree.group(n.group).unwrap();
            let r = f64::from(n.x - g.x).hypot(f64::from(n.y - g.y));
            assert!((r - f64::from(tree.orbit_radii()[n.orbit as usize])).abs() < 0.01, "{}", n.id);
        }
    }

    #[test]
    fn parses_poe2_kinds_and_metadata() {
        let tree = poe2();
        assert_eq!(tree.game(), Game::Poe2);
        assert_eq!(tree.skills_per_orbit(), [1, 12, 24, 24, 72, 72, 72, 24, 72, 144]);
        assert_eq!(tree.orbit_radii().len(), 10);
        let kind = |id: u32| tree.node(id).unwrap().kind;
        assert_eq!(kind(50459), NodeKind::ClassStart);
        assert_eq!(tree.node(50459).unwrap().class_starts, ["Ranger", "Huntress"]);
        assert_eq!(kind(3717), NodeKind::Normal);
        assert_eq!(kind(11578), NodeKind::Notable);
        assert_eq!(kind(52), NodeKind::Keystone);
        assert_eq!(kind(61419), NodeKind::JewelSocket);
        assert_eq!(kind(62628), NodeKind::Mastery);
        assert_eq!(kind(46990), NodeKind::AscendancyStart);
        assert_eq!(kind(3987), NodeKind::AscendancyNormal);
        assert_eq!(kind(30), NodeKind::AscendancyNotable);
        assert_eq!(kind(722), NodeKind::Normal, "attribute node");
        assert_eq!(tree.node(479).unwrap().requires_ascendancy.as_deref(), Some("Oracle"));
        // Shared Lich / Abyssal Lich notable.
        let shared = tree.node(59).unwrap();
        assert_eq!(shared.ascendancy.as_deref(), Some("Lich"));
        assert_eq!(shared.options[0].ascendancy.as_deref(), Some("Abyssal Lich"));
        // Class-specific replacement.
        let switch = tree.node(1143).unwrap();
        assert_eq!((switch.options[0].key.as_str(), switch.options[0].name.as_deref()), ("Druid", Some("Life Regeneration")));
        // The attribute choice list is not a switch.
        assert!(tree.node(722).unwrap().options.is_empty());
        // Connection orbits survive; the self-link and links to trimmed nodes do not.
        assert!(tree.node(10909).unwrap().out.iter().any(|l| l.id == 33053 && l.orbit == 3));
        assert!(tree.node(483).unwrap().out.iter().any(|l| l.id == 12601 && l.orbit == i32::MAX));
        assert!(tree.node(35653).unwrap().out.is_empty());
        assert!(tree.nodes().iter().all(|n| n.out.iter().all(|l| tree.node(l.id).is_some())));
    }

    /// Expected values are the `x`/`y` that GGG's own export
    /// (`grindinggear/poe2-skilltree-export` 0.5.2, which lists coordinates per node)
    /// gives for the same ids. That export uses slightly different orbit radii than the
    /// constants in Path of Building 2's file (164/334/488/657/839/250/1076 against
    /// 162/335/493/662/846/251/1080), so nodes off the group centre agree to within the
    /// radius difference, not exactly.
    #[test]
    fn poe2_positions_match_the_official_export() {
        let tree = poe2();
        // Orbit 0: exact.
        close(tree.node(50459).unwrap(), 1274.68, 735.845, 0.01);
        close(tree.node(52).unwrap(), -8682.17, -4609.88, 0.01);
        close(tree.node(11578).unwrap(), 3512.67, 4752.05, 0.01);
        close(tree.node(61419).unwrap(), 0.005, -7995.13, 0.01);
        // Orbit 2 (24 slots): radius differs by 2.
        close(tree.node(1140).unwrap(), 1492.14, 1566.92, 2.0);
        close(tree.node(35660).unwrap(), 1970.43, 1023.43, 2.0);
        // Orbit 3 (24 slots) and orbit 7 (24 slots): radius differs by 1.
        close(tree.node(10909).unwrap(), 1805.47, 2781.41, 1.0);
        close(tree.node(4313).unwrap(), 2262.88, 865.015, 1.0);
        close(tree.node(49691).unwrap(), 1583.2, 1143.67, 1.0);
        // Orbit 4 (72 slots): radius differs by 5.
        close(tree.node(28992).unwrap(), 2484.25, 991.319, 5.0);
        close(tree.node(5314).unwrap(), 0.005, -9183.2, 5.0);
        // Orbit 6 (72 slots): radius differs by 7.
        close(tree.node(16460).unwrap(), 3074.52, 536.065, 7.0);
        close(tree.node(48401).unwrap(), 1993.64, 2435.54, 7.0);
    }

    const POE2_EXPORT: &str = include_str!("../../../testdata/tree/poe2_1.0.0_trimmed.json");

    fn poe2_export() -> PassiveTree {
        PassiveTree::from_json(Game::Poe2, POE2_EXPORT).unwrap()
    }

    /// GGG's export states where every passive is and where every curved connection has its
    /// centre, so what is worked out here can be held against it.
    #[test]
    fn export_geometry_is_what_the_export_states() {
        let tree = poe2_export();
        let doc: Value = serde_json::from_str(POE2_EXPORT).unwrap();
        let (mut curved, mut straight) = (0, 0);
        for n in tree.nodes() {
            let source = &doc["nodes"][n.id.to_string()];
            close(n, source["x"].as_f64().unwrap() as f32, source["y"].as_f64().unwrap() as f32, 0.2);
            for c in source["connections"].as_array().into_iter().flatten() {
                let Some(to) = num_u32(&c["to"]).and_then(|id| tree.node(id)) else { continue };
                let link = n.out.iter().find(|l| l.id == to.id).unwrap();
                let arc = tree.link_arc(n, to, *link);
                match (c["orbitX"].as_f64(), c["orbitY"].as_f64()) {
                    // Half a circle fits either side, which the file does not say: drawn straight.
                    (Some(x), Some(y)) if (2.0 * (x - f64::from(n.x)) - f64::from(to.x - n.x)).hypot(2.0 * (y - f64::from(n.y)) - f64::from(to.y - n.y)) < 1.0 => {}
                    (Some(x), Some(y)) => {
                        let arc = arc.unwrap_or_else(|| panic!("{} to {} is curved", n.id, to.id));
                        let off = (f64::from(arc.centre[0]) - x).hypot(f64::from(arc.centre[1]) - y);
                        assert!(off < 8.0, "{} to {}: {off} from the stated centre", n.id, to.id);
                        curved += 1;
                    }
                    _ => {
                        assert!(arc.is_none(), "{} to {} is straight", n.id, to.id);
                        straight += 1;
                    }
                }
            }
        }
        assert!(curved > 20 && straight > 0, "{curved} curved, {straight} straight");
    }

    #[test]
    fn parses_the_official_poe2_export() {
        let tree = poe2_export();
        assert_eq!(tree.game(), Game::Poe2);
        // Ascendancies go by their names, as in Path of Building 2; the unnamed ones are not released.
        let duelist = tree.classes().iter().find(|c| c.name == "Duelist").unwrap();
        assert_eq!((duelist.integer_id, duelist.base_attributes), (Some(3), Some([11, 11, 7])));
        assert_eq!(duelist.ascendancies.iter().map(|a| (a.id.as_str(), a.internal_id.as_deref().unwrap())).collect::<Vec<_>>(), [("Master at Arms", "Duelist1"), ("Knight", "Duelist2")]);
        assert!(POE2_EXPORT.contains("Templar1"));
        assert!(tree.nodes().iter().all(|n| (n.kind == NodeKind::Mastery || !n.name.is_empty()) && n.string_id.is_some()));
        assert_eq!(tree.resolve_ascendancy(None, "Witch3b"), Some("Abyssal Lich"));

        let node = |id: u32| tree.node(id).unwrap();
        assert_eq!((node(50986).kind, node(50986).class_starts.as_slice()), (NodeKind::ClassStart, ["Duelist".to_string(), "Mercenary".to_string()].as_slice()));
        assert_eq!((node(52).kind, node(52).name.as_str()), (NodeKind::Keystone, "Zealot's Oath"));
        assert_eq!((node(16878).kind, node(16878).name.as_str()), (NodeKind::JewelSocket, "Jewel Socket"));
        assert_eq!(node(58058).kind, NodeKind::Mastery);
        assert_eq!(node(21218).requires_ascendancy.as_deref(), Some("Oracle"));
        assert_eq!((node(23710).kind, node(23710).name.as_str()), (NodeKind::AscendancyStart, "Lich"));
        assert!(node(9988).free, "Smith's Masterwork");
        assert_eq!(tree.node_by_string_id("marauder594").unwrap().id, 47175);
        // Attribute passives offer their three choices; the Witch reads some passives differently.
        assert!(node(20874).attribute);
        assert_eq!(node(20874).choices.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(), ["Strength", "Dexterity", "Intelligence"]);
        assert_eq!(node(20874).stats, ["+5 to any Attribute"]);
        let switch = &node(4739).options[0];
        assert_eq!((switch.key.as_str(), switch.name.as_deref(), switch.id), ("Witch", Some("Spell and Minion Damage"), Some(17306)));
        // Texts carry no markup, and a line each.
        assert!(tree.nodes().iter().flat_map(|n| n.stats.iter().chain([&n.name])).all(|l| !l.contains(['[', ']', '|', '{', '}', '\n']) && !l.contains("<underline>")));
        // It survives the cache.
        assert_eq!(PassiveTree::from_compact_json(&tree.to_compact_json()).unwrap(), tree);
    }

    #[test]
    fn export_ascendancies_lay_out() {
        let tree = poe2_export();
        // Abyssal Lich is drawn on Lich's passives.
        let lich = TreeLayout::new(&tree, &Allocation::default().class("Witch").ascendancy("Lich"));
        let abyssal = TreeLayout::new(&tree, &Allocation::default().class("Witch").ascendancy("Abyssal Lich"));
        let ids = |l: &TreeLayout| l.nodes.iter().filter(|n| n.ascendancy).map(|n| n.id).collect::<Vec<_>>();
        assert_eq!(ids(&lich), ids(&abyssal));
        assert_eq!(ids(&lich).len(), 19);
        assert_eq!((lich.node(23352).unwrap().name.as_str(), abyssal.node(23352).unwrap().name.as_str()), ("Rupture the Soul", "Rupture the Flesh"));
        assert_eq!(abyssal.node(23710).unwrap().name, "Abyssal Lich");

        // No lines to the bonuses around Smith's Masterwork.
        let smith = TreeLayout::new(&tree, &Allocation::default().class("Warrior").ascendancy("Smith of Kitava"));
        assert!(smith.node(64962).is_some());
        assert!(smith.edges.iter().all(|e| e.from_id != 64962 && e.to_id != 64962));
        assert!(smith.edges.iter().any(|e| e.from_id == 9988 || e.to_id == 9988));
    }

    #[test]
    fn export_choices() {
        let tree = poe2_export();
        let gemling = || Allocation::default().class("Mercenary").ascendancy("Gemling Legionnaire");
        // Unchosen: what there is to choose from.
        let open = TreeLayout::new(&tree, &gemling());
        assert_eq!(open.node(60287).unwrap().stats[..2], ["One of:", "• +2 to Level of all Skills with a Strength requirement"]);
        // Chosen, either as an effect or by its own id among the passives.
        let mut by_effect = gemling().mastery_effects(vec![(60287, 63259)]);
        by_effect.nodes = vec!["60287".into()];
        let mut by_id = gemling();
        by_id.nodes = vec!["60287".into(), "63259".into()];
        for alloc in [by_effect, by_id] {
            let layout = TreeLayout::new(&tree, &alloc);
            assert_eq!(layout.node(60287).unwrap().stats, ["+2 to Level of all Skills with a Dexterity requirement"]);
            assert_eq!((layout.unknown_allocated, layout.ascendancy_points), (0, 1));
        }
        // Master at Arms: the passives of a warband lie on top of those of the others, so only the chosen one's are drawn.
        let arms = || Allocation::default().class("Duelist").ascendancy("Master at Arms");
        // The last is the placeholder they replace.
        let shown = |l: &TreeLayout| [52449, 40578, 2349, 36093].map(|id| l.node(id).is_some());
        assert_eq!(shown(&TreeLayout::new(&tree, &arms())), [false, false, false, true]);
        assert_eq!(shown(&TreeLayout::new(&tree, &arms().mastery_effects(vec![(635, 19993)]))), [false, true, false, false]);
        let mut taken = arms();
        taken.nodes = vec!["2349".into()];
        assert_eq!(shown(&TreeLayout::new(&tree, &taken)), [false, false, true, false]);
    }

    #[test]
    fn steps_and_comparisons_name_what_was_chosen() {
        let tree = poe2_export();
        let gems = |skill: &str| format!("+2 to Level of all Skills with a {skill} requirement");
        let gemling = |effect: u32, attribute: &str| {
            let mut a = Allocation::new(["60287", "20874"]).class("Mercenary").ascendancy("Gemling Legionnaire").mastery_effects(vec![(60287, effect)]);
            a.attributes = vec![(20874, attribute.to_string())];
            a
        };
        let dexterity = gemling(63259, "Dexterity");
        let step = |id: u32| tree.levelling_order(None, &dexterity).into_iter().find(|s| s.id == id).unwrap();
        assert_eq!((step(20874).choice, step(60287).choice), (vec!["Dexterity".to_string()], vec![gems("Dexterity")]));
        // Against a stage with nothing the passives are new, with what to choose on them.
        let added = tree.diff(&Allocation::default(), &dexterity).added;
        let stats = |id: u32| &added.iter().find(|e| e.id == id).unwrap().stats;
        assert_eq!((stats(20874).as_slice(), stats(60287).as_slice()), (["Dexterity".to_string()].as_slice(), [gems("Dexterity")].as_slice()));
        // Against one that chose otherwise only the choices differ, and no point does.
        let other = tree.node(60287).unwrap().mastery_effects.iter().find(|e| e.stats == [gems("Strength")]).unwrap().effect;
        let diff = tree.diff(&gemling(other, "Strength"), &dexterity);
        assert_eq!((diff.added.len(), diff.removed.len(), diff.added_points, diff.removed_points), (0, 0, 0, 0));
        assert_eq!(diff.masteries_changed.iter().map(|e| (e.id, e.stats[0].clone())).collect::<Vec<_>>(), [(20874, "Dexterity".to_string()), (60287, gems("Dexterity"))]);
        assert!(tree.diff(&dexterity, &dexterity).masteries_changed.is_empty());
    }

    #[test]
    fn a_jewel_lets_the_tree_be_taken_from_another_start() {
        let tree = poe2_export();
        // 3936 is next to the Warrior's start, 4739 next to the Witch's.
        let mut warrior = Allocation::new(["3936", "4739", "26725", "5852", "9988"]).class("Warrior").ascendancy("Smith of Kitava");
        let place = |a: &Allocation| tree.levelling_order(None, a).iter().position(|s| s.id == 4739).unwrap();
        assert!(place(&warrior) > 1, "cut off from everything: last");
        warrior.jewels = vec![SocketedJewel { socket: 26725, name: "Split Personality".into(), base: "Ruby".into(), lines: vec!["Can Allocate Passive Skills from the Witch's starting point".into()] }];
        assert!(place(&warrior) <= 1);
        // Not while its socket is not taken.
        warrior.nodes.retain(|n| n != "26725");
        assert!(place(&warrior) > 1);
    }

    /// The passives around a socket with a Putrid Seed, cut from the 3.30 tree; the allocation and
    /// the jewel are those of a build Path of Building 2.69.1 saved.
    #[test]
    fn a_putrid_seed_grows_the_passives_its_text_names() {
        let tree = PassiveTree::from_json(Game::Poe1, include_str!("../../../testdata/tree/poe1_3.30.0_putrid_seed_trimmed.json")).unwrap();
        let names = ["Heart of Ice", "Corruption", "Barbarism", "Dervish"];
        let mut alloc = Allocation::new(["2491", "17101", "45087", "5428", "14289", "12572", "2062", "5375", "29007", "27212", "20723", "52611", "25220"]);
        let grown = |alloc: &Allocation| [45087, 12572, 27212, 25220].map(|id| TreeLayout::new(&tree, alloc).node(id).unwrap().clone());
        assert!(grown(&alloc).iter().all(|n| n.name == "Mycelial Growth" && n.changed_by.is_none()));
        let lines = names.iter().map(|n| format!("1 Added Passive Skill is {n} (enchant)")).chain(["Grows four random Passive Skills when Anointed".to_string()]).collect();
        alloc.jewels = vec![SocketedJewel { socket: 2491, name: "Putrid Seed".into(), base: "Mycelium Core".into(), lines }];
        let now = grown(&alloc);
        assert_eq!(now.each_ref().map(|n| n.name.as_str()), names);
        assert_eq!((now[0].stats.as_slice(), now[0].changed_by.as_deref()), (["30% increased Cold Damage".to_string(), "Damage Penetrates 6% Cold Resistance".to_string()].as_slice(), Some("Putrid Seed")));
        assert_eq!(TreeLayout::new(&tree, &alloc).notables, ["Barbarism", "Corruption", "Dervish", "Heart of Ice"]);
        let steps = tree.levelling_order(None, &alloc);
        assert!(names.iter().all(|name| steps.iter().any(|s| s.name == *name)), "{steps:?}");
        // What it grew is drawn with its lines, taken or not, as in Path of Building.
        let around = |alloc: &Allocation| {
            let layout = TreeLayout::new(&tree, alloc);
            let placeholders = layout.nodes.iter().filter(|n| tree.node(n.id).unwrap().proxy).count();
            (placeholders, layout.edges.iter().filter(|e| e.allocated).count(), layout.edges.len())
        };
        assert_eq!(around(&alloc), (12, 12, 12));
        let mut partly = alloc.clone();
        partly.nodes.retain(|n| !["27212", "20723", "52611", "25220"].contains(&n.as_str()));
        assert_eq!(around(&partly), (12, 8, 12));
        let barbarism = TreeLayout::new(&tree, &partly).node(27212).unwrap().clone();
        assert_eq!((barbarism.name.as_str(), barbarism.allocated), ("Barbarism", false));
        // Not while its socket is not taken. One that is not anointed has no names yet.
        partly.nodes.retain(|n| n != "2491");
        assert_eq!(around(&partly), (8, 0, 0));
        let mut plain = alloc.clone();
        plain.jewels[0].lines = vec!["Grows four random Passive Skills when Anointed".into()];
        assert_eq!((around(&plain), grown(&plain)[0].name.as_str()), ((12, 12, 12), "Mycelial Growth"));
        // The seed of another socket grows nothing here.
        alloc.jewels[0].socket = 32763;
        assert_eq!(grown(&alloc)[0].name, "Mycelial Growth");
        // The same file: texts without the game's links.
        assert_eq!(tree.node(59766).unwrap().stats, ["Damaging Ailments deal damage 15% Faster"]);
        assert!(tree.node(59501).unwrap().mastery_effects.iter().flat_map(|e| &e.stats).any(|l| l == "40% increased Blind Effect"));
    }

    #[test]
    fn export_icons_come_from_its_atlases() {
        let mut tree = poe2_export();
        assert!(tree.sprite_sheets().is_empty());
        let atlas = include_str!("../../../testdata/tree/poe2_1.0.0_skills_trimmed.json");
        tree.add_sprite_atlas(atlas, "https://example.invalid/skills.webp").unwrap();
        for n in tree.nodes().iter().filter(|n| matches!(n.kind, NodeKind::Normal | NodeKind::Notable | NodeKind::Keystone | NodeKind::AscendancyNormal | NodeKind::AscendancyNotable)) {
            let sprite = tree.node_sprite(n.icon.as_deref().unwrap(), n.kind, true).unwrap_or_else(|| panic!("{} {}", n.id, n.name));
            assert_eq!(sprite.sheet.url(), "https://example.invalid/skills.webp");
            assert!(sprite.rect[0] + sprite.rect[2] <= sprite.sheet.w && sprite.rect[1] + sprite.rect[3] <= sprite.sheet.h);
        }
        assert!(tree.add_sprite_atlas("{}", "").is_err() && tree.add_sprite_atlas("<html>", "").is_err());
    }

    #[test]
    fn compact_json_round_trips_and_is_small() {
        for (tree, source) in [(poe1(), POE1), (poe2(), POE2)] {
            let compact = tree.to_compact_json();
            // The fixtures are already stripped of sprites and art; real files shrink far more.
            assert!(compact.len() < source.len() * 2 / 3, "{} against {}", compact.len(), source.len());
            let back = PassiveTree::from_compact_json(&compact).unwrap();
            assert_eq!(back, tree);
            assert_eq!(back.node(47175).unwrap().name, "MARAUDER");
            assert_eq!(TreeLayout::new(&back, &Allocation::default()), TreeLayout::new(&tree, &Allocation::default()));
        }
        let other = poe1().to_compact_json().replacen(&format!("\"v\":{COMPACT_FORMAT}"), "\"v\":999", 1);
        assert!(PassiveTree::from_compact_json(&other).is_err());
        assert!(PassiveTree::from_compact_json("{}").is_err());
    }

    #[test]
    fn rejects_documents_that_are_not_trees() {
        assert!(PassiveTree::from_json(Game::Poe1, "404: Not Found").is_err());
        assert!(PassiveTree::from_json(Game::Poe1, "{}").is_err());
        assert!(PassiveTree::from_json(Game::Poe1, r#"{"nodes":{},"groups":{},"constants":{"orbitRadii":[0],"skillsPerOrbit":[1]}}"#).is_err());
        // Coordinates but neither constants nor the classes of GGG's PoE2 export.
        assert!(PassiveTree::from_json(Game::Poe2, r#"{"nodes":{"1":{"skill":1,"group":1,"x":0,"y":0}},"groups":{"1":{"x":0,"y":0}}}"#).is_err());
    }

    #[test]
    fn mastery_effects() {
        let tree = poe1();
        assert_eq!(tree.mastery_effect_text(44298, 48385).unwrap(), ["Exposure you inflict applies at least -18% to the affected Resistance"]);
        assert!(tree.mastery_effect_text(44298, 1).is_none());
        assert!(tree.mastery_effect_text(47175, 48385).is_none());
        assert_eq!(parse_mastery_effects("{44298,48385},{12345,54321}"), [(44298, 48385), (12345, 54321)]);
        assert_eq!(parse_mastery_effects(" {1, 2} , {x,3},{4,5"), [(1, 2), (4, 5)]);
        assert!(parse_mastery_effects("").is_empty());
    }

    #[test]
    fn resolves_ascendancy_names() {
        let tree = poe1();
        assert_eq!(tree.resolve_ascendancy(Some("Marauder"), "juggernaut"), Some("Juggernaut"));
        // The Ranger ascendancy displayed as "Warden" has id "Raider"; without the class
        // the id match wins and names the alternate ascendancy.
        assert_eq!(tree.resolve_ascendancy(Some("Ranger"), "Warden"), Some("Raider"));
        assert_eq!(tree.resolve_ascendancy(None, "Warden"), Some("Warden"));
        assert_eq!(tree.resolve_ascendancy(None, "Oshabi Bloodline"), Some("Oshabi"));
        assert_eq!(tree.resolve_ascendancy(None, "Nobody"), None);
        assert_eq!(tree.resolve_ascendancy(None, " "), None);
        assert_eq!(poe2().resolve_ascendancy(Some("Ranger"), "Deadeye"), Some("Deadeye"));
    }

    fn poe1_build() -> Allocation {
        // Start, two small passives, a notable, a mastery, the Juggernaut start with a
        // small passive and a notable, a cluster-jewel passive and garbage.
        Allocation::new(["47175", "31628", "33988", "58449", "44298", "17765", "49153", "1734", "65537", "abc"])
            .class("Marauder")
            .ascendancy("Juggernaut")
            .mastery_effects(parse_mastery_effects("{44298,4119}"))
    }

    #[test]
    fn layout_hides_other_classes_and_ascendancies() {
        let tree = poe1();
        let layout = TreeLayout::new(&tree, &poe1_build());
        let has = |id: u32| layout.node(id).is_some();
        assert!(has(47175) && has(31628) && has(31961) && has(26725) && has(44298));
        assert!(has(17765) && has(1734) && has(56789), "chosen ascendancy");
        assert!(!has(24528) && !has(38999), "Berserker");
        assert!(!has(41389) && !has(18519), "bloodline that was not chosen");
        assert!(!has(35754) && !has(30919), "Ascendant");
        assert!(!has(50459) && !has(58833) && !has(61525), "other class starts");
        assert!(!has(49951) && !has(36931) && !has(28018), "cluster placeholders");
        assert!(layout.nodes.windows(2).all(|w| w[0].id < w[1].id));

        let start = layout.node(47175).unwrap();
        assert_eq!((start.radius_class, start.allocated, start.ascendancy), (RadiusClass::Start, true, false));
        let notable = layout.node(1734).unwrap();
        assert_eq!((notable.radius_class, notable.kind, notable.ascendancy), (RadiusClass::Notable, NodeKind::AscendancyNotable, true));
        assert_eq!(layout.node(31961).unwrap().radius_class, RadiusClass::Keystone);
        assert_eq!(layout.node(26725).unwrap().radius_class, RadiusClass::Socket);
        assert_eq!(layout.node(31628).unwrap().radius_class, RadiusClass::Small);
        assert!(!layout.node(31961).unwrap().allocated);
        // The selected mastery effect replaces the (empty) stats of the mastery node.
        let mastery = layout.node(44298).unwrap();
        assert_eq!(mastery.radius_class, RadiusClass::Mastery);
        assert_eq!(mastery.stats, ["Prevent +60% of Reflected Elemental Damage"]);

        // A bloodline is drawn when named, or when one of its nodes is allocated.
        let named = TreeLayout::new(&tree, &poe1_build().secondary_ascendancy("Oshabi Bloodline"));
        assert!(named.node(41389).is_some() && named.node(18519).is_some() && named.node(1734).is_some());
        let implied = TreeLayout::new(&tree, &Allocation::new(["47175", "36393"]));
        assert!(implied.node(41389).is_some() && implied.node(1734).is_none());
        // Without a class, the allocated start decides; with nothing known every start is drawn.
        assert!(implied.node(47175).is_some() && implied.node(50459).is_none());
        let empty = TreeLayout::new(&tree, &Allocation::default());
        assert!(empty.node(47175).is_some() && empty.node(50459).is_some() && empty.node(17765).is_none());
        assert_eq!((empty.main_points.total(), empty.allocated_bounds), (0, None));
        // Allocated placeholders (a socketed cluster jewel) are kept.
        assert!(TreeLayout::new(&tree, &Allocation::new(["36931"])).node(36931).is_some());
    }

    #[test]
    fn layout_counts_and_summary() {
        let layout = TreeLayout::new(&poe1(), &poe1_build());
        assert_eq!(layout.unknown_allocated, 2);
        assert_eq!(layout.main_points.total(), 4, "31628, 33988, 58449 and the mastery; not the class start");
        assert_eq!(layout.ascendancy_points, 2, "not the ascendancy start");
        assert_eq!(layout.notables, ["Born to Fight"]);
        assert_eq!(layout.ascendancy_notables, ["Unflinching"]);
        assert!(layout.keystones.is_empty());
        let keystone = TreeLayout::new(&poe1(), &Allocation::new(["31961"]));
        assert_eq!(keystone.keystones, ["Resolute Technique"]);
        // Multiple-choice options are free; their parent costs a point.
        let choice = TreeLayout::new(&poe1(), &Allocation::new(["35754", "15435", "30919"]).class("Scion").ascendancy("Ascendant"));
        assert_eq!((choice.ascendancy_points, choice.main_points.total()), (1, 0));
        // The points of a bloodline are told apart from those of the ascendancy.
        let bloodline = TreeLayout::new(&poe1(), &Allocation::new(["17765", "49153", "41389", "18519", "32216"]).class("Marauder").ascendancy("Juggernaut"));
        assert_eq!((bloodline.ascendancy_points, bloodline.bloodline_points), (1, 2));
    }

    #[test]
    fn layout_edges_follow_the_hiding_rules() {
        let tree = poe1();
        let layout = TreeLayout::new(&tree, &poe1_build());
        let edge = |a: u32, b: u32| layout.edges.iter().find(|e| (e.from_id, e.to_id) == (a, b) || (e.from_id, e.to_id) == (b, a));
        assert!(edge(47175, 31628).is_none(), "class start to its first node");
        assert!(edge(47175, 17765).is_none(), "class start to ascendancy start");
        assert!(edge(13164, 44298).is_none(), "mastery link");
        assert!(layout.edges.iter().all(|e| e.from_id != 44298 && e.to_id != 44298));
        // Straight line between groups, allocated because both ends are.
        let line = edge(33988, 31628).unwrap();
        assert!(line.arc.is_none() && line.allocated);
        assert_eq!((line.from, line.to), ([-3452.99, 1795.43], [-3159.29, 1642.43]));
        // One allocated end is not enough.
        assert!(!edge(31628, 9511).unwrap().allocated);
        assert!(edge(17765, 49153).unwrap().allocated && edge(49153, 1734).unwrap().allocated);
        assert!(!edge(17765, 32115).unwrap().allocated);
        // Each connection once, both ends drawn.
        let mut pairs: Vec<(u32, u32)> = layout.edges.iter().map(|e| (e.from_id.min(e.to_id), e.from_id.max(e.to_id))).collect();
        let total = pairs.len();
        pairs.sort();
        pairs.dedup();
        assert_eq!(pairs.len(), total);
        assert!(layout.edges.iter().all(|e| layout.node(e.from_id).is_some() && layout.node(e.to_id).is_some()));
    }

    fn assert_arc_joins(edge: &DrawEdge) {
        let arc = edge.arc.unwrap();
        assert!(arc.start_angle < arc.end_angle && arc.end_angle - arc.start_angle <= std::f32::consts::PI + 1e-4);
        let points = arc.points(8);
        let (first, last) = (points[0], points[8]);
        let near = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).abs() < 0.5 && (p[1] - q[1]).abs() < 0.5;
        assert!((near(first, edge.from) && near(last, edge.to)) || (near(first, edge.to) && near(last, edge.from)), "{edge:?} {first:?} {last:?}");
    }

    #[test]
    fn same_orbit_connections_are_arcs_around_the_group() {
        let tree = poe1();
        let layout = TreeLayout::new(&tree, &Allocation::default().class("Marauder"));
        let edge = |a: u32, b: u32| *layout.edges.iter().find(|e| (e.from_id, e.to_id) == (a, b) || (e.from_id, e.to_id) == (b, a)).unwrap();
        // 32480 (orbit 2, index 4 = 90°) and 30335 (index 0 = 0°) of group 320.
        let quarter = edge(32480, 30335);
        let arc = quarter.arc.unwrap();
        assert_eq!((arc.centre, arc.radius), ([-3815.85, 1795.43], 162.0));
        // Straight up is -90° in screen-space atan2, due right is 0°.
        assert!((arc.start_angle + std::f32::consts::FRAC_PI_2).abs() < 1e-4 && arc.end_angle.abs() < 1e-4, "{arc:?}");
        assert_arc_joins(&quarter);
        // 15438 (index 15 = 330°) to 8426 (index 1 = 30°): the short way round crosses 0°.
        let across = edge(15438, 8426);
        let arc = across.arc.unwrap();
        assert!((arc.end_angle - arc.start_angle - std::f32::consts::FRAC_PI_3).abs() < 1e-3, "{arc:?}");
        assert_arc_joins(&across);
        // Every arc of the fixture joins its two nodes; different orbits never arc.
        let mut arcs = 0;
        for e in &layout.edges {
            let (a, b) = (tree.node(e.from_id).unwrap(), tree.node(e.to_id).unwrap());
            assert_eq!(e.arc.is_some(), a.group == b.group && a.orbit == b.orbit && a.orbit > 0, "{e:?}");
            if e.arc.is_some() {
                assert_arc_joins(e);
                arcs += 1;
            }
        }
        assert!(arcs >= 8, "{arcs}");
    }

    #[test]
    fn poe2_layout() {
        let tree = poe2();
        let alloc = Allocation::new(["50459", "13828", "1140", "61419", "46990", "3987", "30", "70000"]).class("Ranger").ascendancy("Deadeye");
        let layout = TreeLayout::new(&tree, &alloc);
        let has = |id: u32| layout.node(id).is_some();
        assert!(has(50459) && has(46990) && has(30) && has(52) && has(62628));
        assert!(!has(1583) && !has(16433), "Pathfinder");
        assert!(!has(23710) && !has(59), "Lich");
        assert!(!has(47175) && !has(54447), "other class starts");
        assert!(!has(479) && !has(483), "Oracle-only nodes");
        assert_eq!((layout.main_points.total(), layout.ascendancy_points, layout.unknown_allocated), (3, 2, 1));
        assert_eq!(layout.ascendancy_notables, ["Gathering Winds"]);
        assert_eq!(layout.node(61419).unwrap().radius_class, RadiusClass::Socket);

        let edge = |a: u32, b: u32| layout.edges.iter().find(|e| (e.from_id, e.to_id) == (a, b) || (e.from_id, e.to_id) == (b, a)).copied();
        assert!(edge(50459, 13828).is_none() && edge(50459, 46990).is_none(), "class start links");
        assert!(edge(35987, 32274).is_none(), "cluster emblem link");
        assert!(edge(13828, 1140).unwrap().allocated);
        assert!(edge(46990, 3987).unwrap().allocated && edge(3987, 30).unwrap().allocated);
        // `orbit: 3` bends the connection along the radius of orbit 3, between two groups.
        let bent = edge(10909, 33053).unwrap();
        assert_eq!(bent.arc.unwrap().radius, 335.0);
        assert_arc_joins(&bent);
        let other_side = edge(24825, 16460).unwrap();
        assert_eq!(other_side.arc.unwrap().radius, 335.0);
        assert_arc_joins(&other_side);
        // The sign picks the side: the centre of a positive orbit lies to the left of
        // the direction of travel in screen space (cross product of from→to and from→centre).
        let side = |e: &DrawEdge, from: u32| {
            let (a, b) = if e.from_id == from { (e.from, e.to) } else { (e.to, e.from) };
            let c = e.arc.unwrap().centre;
            ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).signum()
        };
        assert_eq!(side(&bent, 10909), -1.0);
        assert_eq!(side(&other_side, 24825), 1.0);
        // Same orbit of the same group with `orbit: 0`: an arc around the group centre.
        // 97 is at index 0 (0°) and 52442 at index 20 of 24 (300°) on orbit 2.
        let ring = edge(97, 52442).unwrap();
        let group = tree.group(tree.node(97).unwrap().group).unwrap();
        let arc = ring.arc.unwrap();
        assert_eq!((arc.centre, arc.radius), ([group.x, group.y], 162.0));
        assert!((arc.end_angle - arc.start_angle - std::f32::consts::FRAC_PI_3).abs() < 1e-3, "{arc:?}");
        assert_arc_joins(&ring);

        // Shared and locked nodes appear for their ascendancy.
        let lich = TreeLayout::new(&tree, &Allocation::default().class("Witch").ascendancy("Abyssal Lich"));
        assert!(lich.node(59).is_some(), "node shared with Lich");
        let oracle = TreeLayout::new(&tree, &Allocation::default().class("Druid").ascendancy("Oracle"));
        assert!(oracle.node(479).is_some());
        // `orbit: 2147483647` is a straight line even on the same orbit of the same group.
        let straight = oracle.edges.iter().find(|e| (e.from_id, e.to_id) == (483, 12601)).unwrap();
        assert!(straight.arc.is_none());
        assert_eq!(oracle.node(1143).unwrap().name, "Life Regeneration");
        assert_eq!(oracle.node(1143).unwrap().stats, ["Regenerate 0.2% of maximum Life per second"]);
        assert_eq!(layout.node(1143).unwrap().name, "Spell Critical Damage");
    }

    /// Manual check against the untrimmed downloads: set `SEXTANT_TREE_REAL` to a
    /// directory holding `poe1_*.json` (GGG export) and `pob2_*.json` (Path of Building 2)
    /// files, each optionally with a `<file>.positions` JSON map `{id: [x, y]}` computed
    /// by other means, then run `cargo test -p sextant-core real_trees -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the full tree files; see the doc comment"]
    fn real_trees() {
        let dir = std::env::var("SEXTANT_TREE_REAL").expect("SEXTANT_TREE_REAL");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            let game = match () {
                () if name.starts_with("poe1_") && name.ends_with(".json") => Game::Poe1,
                () if name.starts_with("pob2_") && name.ends_with(".json") => Game::Poe2,
                () => continue,
            };
            let source = std::fs::read_to_string(&path).unwrap();
            let tree = PassiveTree::from_json(game, &source).unwrap();
            let compact = tree.to_compact_json();
            assert_eq!(PassiveTree::from_compact_json(&compact).unwrap(), tree);
            let layout = TreeLayout::new(&tree, &Allocation::default());
            let arcs = layout.edges.iter().filter(|e| e.arc.is_some()).count();
            for e in layout.edges.iter().filter(|e| e.arc.is_some()) {
                assert_arc_joins(e);
            }
            let mut compared = 0;
            if let Ok(reference) = std::fs::read_to_string(format!("{}.positions", path.display())) {
                let reference: HashMap<String, [f64; 2]> = serde_json::from_str(&reference).unwrap();
                assert_eq!(reference.len(), tree.nodes().len(), "{name}");
                for (id, [x, y]) in &reference {
                    close(tree.node(id.parse().unwrap()).unwrap(), *x as f32, *y as f32, 0.01);
                    compared += 1;
                }
            }
            println!(
                "{name}: {} bytes -> {} compact; {} nodes, {} groups; default layout {} nodes, {} edges ({arcs} arcs); {compared} positions compared",
                source.len(),
                compact.len(),
                tree.nodes().len(),
                tree.groups().len(),
                layout.nodes.len(),
                layout.edges.len()
            );
            checked += 1;
        }
        assert!(checked > 0, "no tree files in {dir}");
    }

    #[test]
    fn bounds_and_hit_testing() {
        let tree = poe1();
        let layout = TreeLayout::new(&tree, &poe1_build());
        let all = layout.bounds;
        assert!(layout.nodes.iter().all(|n| n.x > all.min[0] && n.x < all.max[0] && n.y > all.min[1] && n.y < all.max[1]));
        let allocated = layout.allocated_bounds.unwrap();
        let main = layout.allocated_main_bounds.unwrap();
        // The Juggernaut subtree sits far to the left of the Marauder start.
        assert!(allocated.min[0] < -10800.0 && main.min[0] > -8500.0);
        assert!(main.width() < allocated.width() && main.height() > 0.0);
        assert!(all.min[0] <= allocated.min[0] && all.max[0] >= allocated.max[0]);
        let centre = main.centre();
        assert!(centre[0] > main.min[0] && centre[0] < main.max[0]);

        assert_eq!(layout.nearest(-2824.0, 1642.0, 30.0).unwrap().id, 47175);
        assert_eq!(layout.nearest(-3150.0, 1650.0, 30.0).unwrap().id, 31628);
        assert!(layout.nearest(-3000.0, 1500.0, 30.0).is_none());
        // Hidden nodes cannot be hit: the Ranger start is not part of this layout.
        assert!(layout.nearest(2844.17, 1642.43, 50.0).is_none());
        // An unlimited search still returns the closest node.
        assert_eq!(layout.nearest(-2800.0, 1600.0, 1.0e6).unwrap().id, 47175);
    }

    const POE1_3_13: &str = include_str!("../../../testdata/tree/poe1_3.13.0_clusters_trimmed.json");
    const POE1_3_9: &str = include_str!("../../../testdata/tree/poe1_3.9.0_sample.txt");
    const POE2_TITAN: &str = include_str!("../../../testdata/tree/poe2_pob_0_5_titan_trimmed.json");

    /// Before 3.10 GGG published the tree as a script (`var passiveSkillTreeData = {…};`)
    /// with short keys and no class list.
    #[test]
    fn reads_trees_older_than_3_10() {
        let tree = PassiveTree::from_json(Game::Poe1, POE1_3_9).unwrap();
        let start = tree.node(47175).unwrap();
        assert_eq!(start.kind, NodeKind::ClassStart);
        assert_eq!(start.class_starts, ["Marauder"]);
        assert_eq!(tree.classes().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Scion", "Marauder", "Ranger", "Witch", "Duelist", "Templar", "Shadow"]);
        let unflinching = tree.node(1734).unwrap();
        assert_eq!((unflinching.name.as_str(), unflinching.ascendancy.as_deref()), ("Unflinching", Some("Juggernaut")));
        assert!(!unflinching.stats.is_empty());
        let layout = TreeLayout::new(&tree, &Allocation::new(["47175"]).class("Marauder"));
        assert!(layout.edges.len() >= 5, "{}", layout.edges.len());
        assert!(layout.edges.iter().filter(|e| e.arc.is_some()).all(|e| e.arc.as_ref().is_some_and(|a| a.radius > 0.0)));
        // Old sprite tables are read too.
        assert!(tree.sprite_sheets().iter().any(|s| s.category == "normalActive"));
        let compact = tree.to_compact_json();
        assert_eq!(PassiveTree::from_compact_json(&compact).unwrap(), tree);
    }

    #[test]
    fn everything_the_tree_file_says_is_exposed() {
        let tree = poe1();
        let points = tree.points().unwrap();
        assert!(points.total > 100 && points.ascendancy >= 8, "{points:?}");
        assert_eq!(TreeLayout::new(&tree, &Allocation::default()).total_points, Some(points));
        assert_eq!(tree.jewel_slots().len(), 3);
        assert!(tree.constants().contains_key("classes") || tree.constants().contains_key("characterAttributes") || !tree.constants().is_empty());
        assert!(tree.stated_bounds().is_some());
        assert!(tree.nodes().iter().any(|n| !n.reminder.is_empty()), "no reminder text");
        let class = tree.classes().iter().find(|c| c.name == "Marauder").unwrap();
        assert!(class.base_attributes.is_some());

        // Sprites of a 3.13 file: the icon of a node is a rectangle on a sheet served by GGG.
        let old = PassiveTree::from_json(Game::Poe1, POE1_3_13).unwrap();
        let node = old.nodes().iter().find(|n| n.kind == NodeKind::Notable && n.icon.is_some()).unwrap();
        let sprite = old.node_sprite(node.icon.as_deref().unwrap(), node.kind, true).unwrap();
        assert_eq!(sprite.sheet.category, "notableActive");
        assert!(sprite.rect[2] > 0 && sprite.rect[3] > 0);
        assert!(sprite.sheet.url().starts_with("https://web.poecdn.com/image/"), "{}", sprite.sheet.url());
        // Cluster notables live outside the tree proper.
        assert_eq!(old.loose_node("Blanketed Snow").unwrap().kind, NodeKind::Notable);
        assert!(old.nodes().iter().any(|n| n.kind == NodeKind::Keystone && n.flavour.is_some()), "no flavour text");
        assert!(old.nodes().iter().any(|n| n.expansion.is_some_and(|e| e.size == 2)));

        // Path of Building 2: string ids, attribute passives, class numbers, texture arrays.
        let p2 = PassiveTree::from_json(Game::Poe2, POE2_TITAN).unwrap();
        assert_eq!(p2.node_by_string_id("Melee17").map(|n| n.id), Some(3936));
        assert!(p2.node(38323).unwrap().attribute);
        assert_eq!(p2.node(38323).unwrap().choices.iter().map(|c| c.key.as_str()).collect::<Vec<_>>().len(), 3);
        let warrior = p2.classes().iter().find(|c| c.name == "Warrior").unwrap();
        assert!(warrior.integer_id.is_some());
        assert_eq!(warrior.ascendancies.iter().find(|a| a.name == "Titan").unwrap().internal_id.as_deref(), Some("Warrior1"));
        assert_eq!(p2.class_of_ascendancy("Warrior1").map(|c| c.name.as_str()), Some("Warrior"));
        assert!(!p2.texture_arrays().is_empty());
        assert_eq!(PassiveTree::from_compact_json(&p2.to_compact_json()).unwrap(), p2);
    }

    /// Path of Building saves no order; the derived one must be followable step by step.
    #[test]
    fn stages_differ_and_the_levelling_order_can_be_followed() {
        let tree = PassiveTree::from_json(Game::Poe1, POE1_3_13).unwrap();
        // Walk outwards from the Marauder start to get two connected stages.
        let start = tree.nodes().iter().find(|n| n.class_starts.iter().any(|c| c == "Marauder")).unwrap().id;
        let mut walk = vec![start];
        let mut i = 0;
        while walk.len() < 12 && i < walk.len() {
            let n = tree.node(walk[i]).unwrap();
            for next in n.out.iter().map(|l| l.id).chain(n.incoming.iter().copied()) {
                let node = tree.node(next).unwrap();
                if !walk.contains(&next) && !node.is_ascendancy() && node.kind != NodeKind::ClassStart && node.kind != NodeKind::Mastery && !node.proxy && walk.len() < 12 {
                    walk.push(next);
                }
            }
            i += 1;
        }
        assert_eq!(walk.len(), 12, "the fixture has too few passives near the start");
        let ids = |list: &[u32]| list.iter().map(u32::to_string).collect::<Vec<_>>();
        // Path of Building writes its ids sorted, so the order of the list means nothing.
        let sorted = |list: &[u32]| {
            let mut list = list.to_vec();
            list.sort_unstable();
            Allocation::new(ids(&list)).class("Marauder")
        };
        // The last passive of the walk has nothing hanging on it, so it can be given up.
        let (early, late, full) = (sorted(&walk[..6]), sorted(&walk[..11]), sorted(&walk));
        let given_up = walk[11];

        let diff = tree.diff(&early, &late);
        assert_eq!((diff.added.len(), diff.removed.len(), diff.unchanged, diff.added_points, diff.removed_points), (5, 0, 6, 5, 0));
        let back = tree.diff(&full, &late);
        assert_eq!(back.removed.iter().map(|e| e.id).collect::<Vec<_>>(), [given_up]);
        assert_eq!((back.added.len(), back.unchanged, back.removed_points), (0, 11, 1));
        assert_eq!(tree.diff(&late, &late), TreeDiff { unchanged: 11, ..TreeDiff::default() });
        // Ascendancy passives are listed but cost no passive points.
        let notable = tree.nodes().iter().find(|n| n.is_ascendancy() && n.kind == NodeKind::AscendancyNotable).unwrap().id;
        let with_notable = sorted(&[&walk[..11], &[notable]].concat());
        let asc = tree.diff(&late, &with_notable);
        assert_eq!((asc.added.len(), asc.added_points), (1, 0));

        // Each step must sit next to something taken before it, a mastery not counting:
        // nothing is connected through one.
        let followable = |have: &mut HashSet<u32>, steps: &[LevellingStep], alloc: &Allocation| {
            let held = tree.held(alloc);
            for step in steps.iter().filter(|s| !s.refund) {
                let next_to = held.neighbours(&tree, step.id).any(|n| have.contains(&n) && tree.node(n).is_none_or(|n| n.kind != NodeKind::Mastery));
                assert!(next_to, "{} ({}) is taken before anything next to it", step.name, step.id);
                have.insert(step.id);
            }
        };
        let first = tree.levelling_order(None, &early);
        assert_eq!(first.len(), 5);
        assert!(first.iter().all(|s| !s.refund && !s.ascendancy));
        let mut have = HashSet::from([start]);
        followable(&mut have, &first, &early);
        // The next stage continues from what is there.
        let second = tree.levelling_order(Some(&early), &late);
        assert_eq!(second.len(), 5);
        followable(&mut have, &second, &late);
        // Going back a stage starts with what to give up.
        let third = tree.levelling_order(Some(&full), &late);
        assert_eq!(third.iter().map(|s| (s.id, s.refund)).collect::<Vec<_>>(), [(given_up, true)]);
        // A real build: every passive of the main tree is reached from the start.
        let build = crate::build::parse_pob_xml(include_str!("../../../testdata/builds/pob_real_perforate_berserker_clusters_3_13.xml")).unwrap();
        let alloc = build.allocation_in(0, &tree);
        let steps = tree.levelling_order(None, &alloc);
        let mut have: HashSet<u32> = tree.nodes().iter().filter(|n| n.kind == NodeKind::ClassStart || n.kind == NodeKind::AscendancyStart).map(|n| n.id).collect();
        let reachable = steps.iter().take_while(|s| !s.ascendancy).count();
        assert!(reachable > 60, "{reachable}");
        followable(&mut have, &steps[..reachable], &alloc);
        let ascendancy: Vec<&LevellingStep> = steps.iter().filter(|s| s.ascendancy).collect();
        assert_eq!(ascendancy.len(), 8);
        assert_eq!(steps.len(), tree.held(&alloc).ids.len() - 2, "all but the two start nodes");
        assert!(steps.iter().any(|s| tree.node(s.id).is_none()), "the cluster-jewel passives are steps too");
    }

    /// A weapon set point buys a passive in every weapon set, so only the set with the most
    /// passives costs points: Path of Building 2 shows `used - (set 1 + set 2 - the larger)`.
    #[test]
    fn weapon_set_passives_share_their_points() {
        // A level-90 Infernalist made in Path of Building 2 0.26: 72 passives for both sets, 7 for
        // the first and 4 for the second. It reports 83 passives and shows "79 / 123".
        let mut points = PointsSpent { shared: 72, ..PointsSpent::default() };
        assert_eq!(points.total(), 72);
        (0..7).for_each(|_| points.add(Some(1)));
        (0..4).for_each(|_| points.add(Some(2)));
        assert_eq!(points.total(), 79);

        let tree = poe2_export();
        let shared = [33556, 55473, 43164, 5710];
        let (first, second) = ([53443, 59767, 20645], [38323, 6015]);
        let alloc = |nodes: &[u32], sets: &[(u32, u32)]| Allocation { weapon_sets: sets.to_vec(), ..Allocation::new(nodes.iter().map(u32::to_string)).class("Warrior") };
        let sets: Vec<(u32, u32)> = first.iter().map(|id| (*id, 1)).chain(second.iter().map(|id| (*id, 2))).collect();
        let full = alloc(&[&shared[..], &first, &second].concat(), &sets);
        let spent = tree.main_points(&full);
        assert_eq!((spent.shared, spent.weapon_sets.get(&1), spent.weapon_sets.get(&2), spent.total()), (4, Some(&3), Some(&2), 7));
        assert_eq!(TreeLayout::new(&tree, &full).main_points, spent);

        // The second set's two passives cost the later stage nothing more than the first set's.
        let early = alloc(&[&shared[..], &first[..1]].concat(), &sets[..1]);
        let diff = tree.diff(&early, &full);
        assert_eq!((diff.added.len(), diff.added_points, diff.removed_points, diff.unchanged), (4, 2, 0, 5));
        assert!(diff.added.iter().all(|e| e.stats[0] == if second.contains(&e.id) { "Weapon set 2 only" } else { "Weapon set 1 only" }), "{:?}", diff.added);
        let steps = tree.levelling_order(Some(&early), &full);
        let mut step_sets: Vec<(u32, Option<u32>)> = steps.iter().map(|s| (s.id, s.weapon_set)).collect();
        step_sets.sort_unstable();
        assert_eq!(step_sets, [(6015, Some(2)), (20645, Some(1)), (38323, Some(2)), (59767, Some(1))]);

        // A passive kept for one set only has to be given up and taken again.
        let bound = tree.diff(&alloc(&[&shared[..], &first[..1]].concat(), &[]), &early);
        assert_eq!((bound.added.len(), bound.removed.len(), bound.added_points, bound.removed_points), (1, 1, 1, 1));
    }

    /// A PoE1 mastery is reached from a notable but connects nothing: the route may not cross
    /// it to the notables around it, and refunds give up the farthest passive first.
    #[test]
    fn the_route_does_not_cross_a_mastery_and_refunds_go_leaves_first() {
        let tree = poe1();
        let ids = |list: &[&str]| Allocation::new(list.iter().copied()).class("Marauder");
        // Elemental Damage → Physical and Lightning Damage → Divine Wrath → Elemental Mastery,
        // and Elemental Damage → Elemental Damage → Ailment Effect → Divine Judgement.
        let full = ids(&["29061", "7092", "14665", "44298", "55993", "41251", "13164"]);
        let steps = tree.levelling_order(Some(&ids(&["29061"])), &full);
        let mut have: HashSet<u32> = HashSet::from([29061]);
        for step in &steps {
            let node = tree.node(step.id).unwrap();
            let next_to = node.out.iter().map(|l| l.id).chain(node.incoming.iter().copied()).any(|n| have.contains(&n) && tree.node(n).is_some_and(|n| n.kind != NodeKind::Mastery));
            assert!(next_to, "{} is taken before anything it connects to", step.name);
            have.insert(step.id);
        }
        assert_eq!(steps.len(), 6);
        // Going back to the start gives up the far end of each branch before what it hangs on.
        let back = tree.levelling_order(Some(&full), &ids(&["29061"]));
        assert!(back.iter().all(|s| s.refund) && back.len() == 6);
        let at = |id: u32| back.iter().position(|s| s.id == id).unwrap();
        assert!(at(13164) < at(41251) && at(41251) < at(55993), "{back:?}");
        assert!(at(14665) < at(7092), "{back:?}");
    }

    /// A refund that a kept passive hangs on waits until the new path to that passive is taken.
    #[test]
    fn a_refund_waits_for_the_new_path_of_what_hangs_on_it() {
        let tree = poe1();
        let ids = |list: &[&str]| Allocation::new(list.iter().copied()).class("Marauder");
        // Elemental Damage → Elemental Damage → Ailment Effect → Divine Judgement, and the next
        // stage reaches Divine Judgement through Chance to Ignite, Freeze and Shock instead.
        let before = ids(&["29061", "55993", "41251", "13164"]);
        let after = ids(&["29061", "55993", "8198", "13164"]);
        let steps = tree.levelling_order(Some(&before), &after);
        let order: Vec<(u32, bool)> = steps.iter().map(|s| (s.id, s.refund)).collect();
        assert_eq!(order, [(8198, false), (41251, true)]);
        // A refund nothing hangs on still comes first.
        let steps = tree.levelling_order(Some(&ids(&["29061", "55993", "41251"])), &ids(&["29061", "55993", "8198"]));
        assert_eq!(steps.iter().map(|s| (s.id, s.refund)).collect::<Vec<_>>(), [(41251, true), (8198, false)]);
    }

    /// An Ascendant's "Path of the …" passive lets the main tree be taken from another start.
    #[test]
    fn a_path_of_passive_starts_the_route_at_another_class() {
        let mut tree = poe1();
        let path = tree.nodes.iter_mut().find(|n| n.id == 30919).unwrap();
        path.stats = vec!["Can Allocate Passives from the Templar's starting point".into()];
        let alloc = Allocation::new(["58833", "35754", "15435", "30919", "20228"]).class("Scion").ascendancy("Ascendant");
        let steps = tree.levelling_order(None, &alloc);
        assert_eq!((steps[0].id, steps[0].ascendancy), (20228, false), "{steps:?}");
    }
}
