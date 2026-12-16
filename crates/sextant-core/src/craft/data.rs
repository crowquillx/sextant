//! The PoE2 crafting tables the game's own export lacks: spawn weights, and which essence, alloy
//! or Liquid Emotion grants which modifier. Written by `tools/gen_craft.py`, which says where they
//! come from. The weights are estimates: players measured them, the game does not publish them.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::item::Affix;

/// How often the modifiers of one pool (an item class, or one defence type of an armour class)
/// come up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// The pool's own weights.
    Known,
    /// Nobody has measured this pool; each modifier takes its usual weight.
    Estimated,
    /// No weights at all.
    Unknown,
}

struct Weights {
    version: &'static str,
    estimated: Vec<&'static str>,
    unknown: Vec<&'static str>,
    usual: HashMap<&'static str, u32>,
    /// Where a pool differs: `None` is a modifier whose weight is not known there.
    own: HashMap<(&'static str, &'static str), Option<u32>>,
}

static WEIGHTS: LazyLock<Weights> = LazyLock::new(|| {
    let mut w = Weights { version: "", estimated: Vec::new(), unknown: Vec::new(), usual: HashMap::new(), own: HashMap::new() };
    for line in include_str!("poe2_weights.tsv").lines() {
        let mut cells = line.split('\t');
        let (Some(id), Some(value)) = (cells.next(), cells.next()) else { continue };
        match id {
            "#version" => w.version = value,
            "#estimated" => w.estimated = value.split('|').collect(),
            "#unknown" => w.unknown = value.split('|').collect(),
            _ => {
                let Ok(usual) = value.parse() else { continue };
                w.usual.insert(id, usual);
                w.own.extend(cells.filter_map(|c| c.split_once('=')).map(|(pool, weight)| ((id, pool), weight.parse().ok())));
            }
        }
    }
    w
});

/// Version of the game the tables were made for.
pub fn version() -> &'static str {
    WEIGHTS.version
}

/// The pools with weights to speak of: every armour class with a defence type, every other class
/// of weapons and jewellery. Written out because a pool missing here must read as unknown.
const PLAIN_POOLS: &[&str] = &[
    "Amulet", "Belt", "Bow", "Buckler", "Claw", "CrestShield", "Crossbow", "Dagger", "Flail", "Focus", "One Hand Axe", "One Hand Mace", "One Hand Sword", "Quiver", "Ring", "Sceptre",
    "Spear", "Staff", "Talisman", "Targe", "TowerShield", "TrapTool", "Two Hand Axe", "Two Hand Mace", "Two Hand Sword", "Wand", "Warstaff",
];

/// The pool of a base, with how much is known about it.
pub fn pool(item_class: &str, tags: &[String]) -> (String, Coverage) {
    let name = match item_class {
        "Body Armour" | "Boots" | "Gloves" | "Helmet" => {
            // `str_dex_armour`, not the `armour` every one of them has.
            let defence = tags.iter().find(|t| t.ends_with("_armour") && *t != "body_armour");
            format!("{item_class}/{}", defence.map(String::as_str).unwrap_or_default())
        }
        _ => item_class.to_owned(),
    };
    let coverage = if WEIGHTS.estimated.contains(&name.as_str()) {
        Coverage::Estimated
    } else if WEIGHTS.unknown.contains(&name.as_str()) || !(PLAIN_POOLS.contains(&item_class) || (name.contains('/') && !name.ends_with('/'))) {
        Coverage::Unknown
    } else {
        Coverage::Known
    };
    (name, coverage)
}

/// Spawn weight of a modifier in a pool, when it is known.
pub fn weight(mod_id: &str, pool: &str) -> Option<u32> {
    WEIGHTS.own.get(&(mod_id, pool)).copied().unwrap_or_else(|| WEIGHTS.usual.get(mod_id).copied())
}

/// What grants a known modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Essence,
    /// Like the essences for rare items.
    Alloy,
    /// A Liquid Emotion, the same for jewels.
    Emotion,
}

/// One modifier an essence (or the like) grants on some items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Essence {
    pub name: &'static str,
    pub source: Source,
    /// Takes a modifier away from a rare item first (the Perfect and corrupted essences, and
    /// everything else); the others upgrade a magic item.
    pub replaces: bool,
    /// Item classes; for a Liquid Emotion the jewel's base.
    pub classes: Vec<&'static str>,
    /// `None` when it may be either, or is not known.
    pub affix: Option<Affix>,
    pub groups: Vec<&'static str>,
    pub text: String,
}

impl Essence {
    /// Whether it has this modifier for a base.
    pub fn fits(&self, item_class: &str, base: &str) -> bool {
        self.classes.contains(&if self.source == Source::Emotion { base } else { item_class })
    }
}

/// Those whose modifier is also fractured, as their own descriptions say.
pub const FRACTURES: [&str; 3] = ["Essence of the Breach", "Potent Liquid Contempt", "Ancient Potent Liquid Contempt"];

/// Every essence and what it grants, weakest grade first; then the alloys and emotions.
pub static ESSENCES: LazyLock<Vec<Essence>> = LazyLock::new(|| {
    include_str!("poe2_essences.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let [name, action, classes, affix, groups, text] = l.split('\t').collect::<Vec<_>>().try_into().ok()?;
            Some(Essence {
                name,
                source: match action {
                    "alloy" => Source::Alloy,
                    "emotion" => Source::Emotion,
                    _ => Source::Essence,
                },
                replaces: action != "upgrade",
                classes: classes.split('|').collect(),
                affix: match affix {
                    "prefix" => Some(Affix::Prefix),
                    "suffix" => Some(Affix::Suffix),
                    _ => None,
                },
                groups: groups.split('|').filter(|g| !g.is_empty()).collect(),
                text: text.replace("\\n", "\n"),
            })
        })
        .collect()
});
