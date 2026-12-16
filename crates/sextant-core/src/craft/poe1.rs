//! "What can this currency do to this item?" for Path of Exile 1.
//!
//! [`Bench::new`] reads an item against the modifier table, [`Bench::outcome`] answers for one
//! [`Choice`]. The weights are the game's own, from its export, so the odds of a single draw are
//! exact. What the game does not publish, and players have worked out, is how many modifiers a
//! reforge gives (4, 5 or 6 at 8 : 3 : 1 on most rare items); the notes say where that matters.
//!
//! A new modifier is drawn by weight from the prefixes and suffixes together, among those with a
//! free slot whose group is not on the item yet. Two things are left out: tags that a modifier
//! adds count only for modifiers already on the item, not for those rolled together with it; and
//! elevated modifiers, which nothing but the Orb of Dominance makes, are not listed.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Added, AddedTier, Current, EssenceMod, Grade, Outcome, Target, allowance, overlap, side_index, side_name};
use crate::Game;
use crate::item::{Affix, Influence, ModKind, ParsedItem, Rarity};
use crate::modref::{BaseMods, FossilRecipe, ItemModLine, ModEntry, ModFamily, ModTable, ModTier, influence_tags, item_mods, pools, text_template};

/// A kind of crafting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Craft {
    Transmutation,
    Alteration,
    Augmentation,
    Regal,
    Alchemy,
    Chaos,
    Exalted,
    Annulment,
    Scouring,
    Bench,
    Essence,
    Fossil,
    /// Harvest's "reforge, including a ... modifier".
    Reforge,
    /// Harvest's "add a ... modifier and remove another".
    Swap,
    /// The six exalted orbs that bring an influence.
    Influence,
    /// Embers and ichors.
    Implicit,
    /// The three orbs that act on the side of the stronger Eldritch implicit.
    Eldritch,
    Veiled,
    Beast,
    Dominance,
    Fracturing,
    Vaal,
}

impl Craft {
    /// Every kind, the plain currencies first.
    pub const ALL: [Craft; 22] = [
        Craft::Transmutation,
        Craft::Alteration,
        Craft::Augmentation,
        Craft::Regal,
        Craft::Alchemy,
        Craft::Chaos,
        Craft::Exalted,
        Craft::Annulment,
        Craft::Scouring,
        Craft::Bench,
        Craft::Essence,
        Craft::Fossil,
        Craft::Reforge,
        Craft::Swap,
        Craft::Influence,
        Craft::Implicit,
        Craft::Eldritch,
        Craft::Veiled,
        Craft::Beast,
        Craft::Dominance,
        Craft::Fracturing,
        Craft::Vaal,
    ];

    /// Short label.
    pub fn label(self) -> &'static str {
        match self {
            Craft::Transmutation => "Transmute",
            Craft::Alteration => "Alteration",
            Craft::Augmentation => "Augment",
            Craft::Regal => "Regal",
            Craft::Alchemy => "Alchemy",
            Craft::Chaos => "Chaos",
            Craft::Exalted => "Exalt",
            Craft::Annulment => "Annul",
            Craft::Scouring => "Scour",
            Craft::Bench => "Bench",
            Craft::Essence => "Essence",
            Craft::Fossil => "Fossil",
            Craft::Reforge => "Harvest reforge",
            Craft::Swap => "Harvest add/remove",
            Craft::Influence => "Influence",
            Craft::Implicit => "Eldritch implicit",
            Craft::Eldritch => "Eldritch orb",
            Craft::Veiled => "Veiled",
            Craft::Beast => "Beast",
            Craft::Dominance => "Dominance",
            Craft::Fracturing => "Fracture",
            Craft::Vaal => "Vaal",
        }
    }

    /// The version to start with.
    pub fn first_grade(self) -> usize {
        if self == Craft::Essence { DEAFENING } else { 0 }
    }

    /// Its versions. Where it is one currency, the name is the currency's.
    pub fn grades(self) -> Vec<Grade> {
        let all = |list: &[(&'static str, &str)]| list.iter().map(|&(label, name)| Grade { label, name: name.to_owned(), min_level: 0, max_item_level: None }).collect::<Vec<_>>();
        let one = |name: &str| all(&[("Normal", name)]);
        match self {
            Craft::Transmutation => one("Orb of Transmutation"),
            Craft::Alteration => one("Orb of Alteration"),
            Craft::Augmentation => one("Orb of Augmentation"),
            Craft::Regal => one("Regal Orb"),
            Craft::Alchemy => one("Orb of Alchemy"),
            Craft::Chaos => one("Chaos Orb"),
            Craft::Exalted => one("Exalted Orb"),
            Craft::Annulment => one("Orb of Annulment"),
            Craft::Scouring => one("Orb of Scouring"),
            Craft::Dominance => one("Orb of Dominance"),
            Craft::Fracturing => one("Fracturing Orb"),
            Craft::Vaal => one("Vaal Orb"),
            Craft::Bench => one("Crafting bench"),
            Craft::Fossil => one("Fossils"),
            Craft::Essence => ESSENCE_TIERS.iter().map(|&label| Grade { label, name: format!("{label} essences"), min_level: 0, max_item_level: None }).collect(),
            Craft::Reforge => HARVEST
                .iter()
                .map(|h| Grade { label: h.label, name: format!("Reforge with a {} modifier", h.label), min_level: 0, max_item_level: None })
                .chain(all(&[("More likely", "Reforge, same types more likely"), ("Less likely", "Reforge, same types less likely")]))
                .collect(),
            Craft::Swap => {
                SWAPS.iter().map(|&(label, _)| Grade { label, name: format!("Add a {label} modifier, remove another"), min_level: 0, max_item_level: None }).collect()
            }
            Craft::Influence => INFLUENCES.iter().map(|&(label, _)| Grade { label, name: format!("{label}'s Exalted Orb"), min_level: 0, max_item_level: None }).collect(),
            Craft::Implicit => all(&[
                ("Lesser Ember", "Lesser Eldritch Ember"),
                ("Greater Ember", "Greater Eldritch Ember"),
                ("Grand Ember", "Grand Eldritch Ember"),
                ("Exceptional Ember", "Exceptional Eldritch Ember"),
                ("Lesser Ichor", "Lesser Eldritch Ichor"),
                ("Greater Ichor", "Greater Eldritch Ichor"),
                ("Grand Ichor", "Grand Eldritch Ichor"),
                ("Exceptional Ichor", "Exceptional Eldritch Ichor"),
            ]),
            Craft::Eldritch => all(&[("Chaos", "Eldritch Chaos Orb"), ("Exalt", "Eldritch Exalted Orb"), ("Annul", "Eldritch Orb of Annulment")]),
            Craft::Veiled => all(&[("Exalt", "Veiled Exalted Orb"), ("Chaos", "Veiled Chaos Orb"), ("Unveil", "Unveiling")]),
            Craft::Beast => all(&[("Add prefix, remove suffix", "Farric Wolf Alpha"), ("Add suffix, remove prefix", "Farric Lynx Alpha")]),
        }
    }
}

const ESSENCE_TIERS: [&str; 8] = ["Whispering", "Muttering", "Weeping", "Wailing", "Screaming", "Shrieking", "Deafening", "Corrupted"];
const DEAFENING: usize = 6;

/// A Harvest reforge: the kind of modifier it guarantees, its tag and what it costs.
struct Harvest {
    label: &'static str,
    tag: &'static str,
    cost: &'static str,
}

const fn harvest(label: &'static str, tag: &'static str, cost: &'static str) -> Harvest {
    Harvest { label, tag, cost }
}

const HARVEST: [Harvest; 17] = [
    harvest("Life", "life", "75 Wild Crystallised Lifeforce"),
    harvest("Defence", "defences", "75 Primal Crystallised Lifeforce"),
    harvest("Physical", "physical", "50 Vivid Crystallised Lifeforce"),
    harvest("Fire", "fire", "50 Wild Crystallised Lifeforce"),
    harvest("Cold", "cold", "50 Vivid Crystallised Lifeforce"),
    harvest("Lightning", "lightning", "50 Primal Crystallised Lifeforce"),
    harvest("Chaos", "chaos", "100 Vivid Crystallised Lifeforce"),
    harvest("Attack", "attack", "75 Wild Crystallised Lifeforce"),
    harvest("Caster", "caster", "75 Primal Crystallised Lifeforce"),
    harvest("Speed", "speed", "150 Vivid Crystallised Lifeforce"),
    harvest("Critical", "critical", "150 Primal Crystallised Lifeforce"),
    harvest("Minion", "minion", "200 Primal Crystallised Lifeforce and 3 Crystallised Rancour"),
    harvest("Elemental", "elemental", "200 Wild Crystallised Lifeforce and 1 Crystallised Rancour"),
    harvest("Attribute", "attribute", "200 Vivid Crystallised Lifeforce and 2 Crystallised Rancour"),
    harvest("Mana", "mana", "200 Primal Crystallised Lifeforce and 2 Crystallised Rancour"),
    harvest("Influence", INFLUENCE_TAG, "5000 Primal Crystallised Lifeforce and a Sacred Crystallised Lifeforce"),
    harvest("Drop", "drop", "200 Vivid Crystallised Lifeforce and 1 Crystallised Rancour"),
];

const SWAPS: [(&str, &str); 11] = [
    ("Life", "life"),
    ("Defence", "defences"),
    ("Physical", "physical"),
    ("Fire", "fire"),
    ("Cold", "cold"),
    ("Lightning", "lightning"),
    ("Chaos", "chaos"),
    ("Attack", "attack"),
    ("Caster", "caster"),
    ("Speed", "speed"),
    ("Critical", "critical"),
];

const INFLUENCES: [(&str, Influence); 6] = [
    ("Shaper", Influence::Shaper),
    ("Elder", Influence::Elder),
    ("Crusader", Influence::Crusader),
    ("Redeemer", Influence::Redeemer),
    ("Hunter", Influence::Hunter),
    ("Warlord", Influence::Warlord),
];

const INFLUENCE_TAG: &str = "influence_mod";
/// Most fossils a resonator holds.
const MOST_FOSSILS: usize = 4;

/// What the user picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub craft: Craft,
    /// Index into [`Craft::grades`]; one past the end means the last.
    pub grade: usize,
    /// Names of the [`Extra`]s in use.
    pub extras: BTreeSet<String>,
}

impl Choice {
    pub fn new(craft: Craft) -> Self {
        Self { craft, grade: craft.first_grade(), extras: BTreeSet::new() }
    }

    /// Puts a fossil into the resonator or takes it out; a full one takes no more.
    pub fn toggle(&mut self, extra: &str) {
        if !self.extras.remove(extra) && self.extras.len() < MOST_FOSSILS {
            self.extras.insert(extra.to_owned());
        }
    }
}

/// Something used along with a craft, any number at once: a fossil.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extra {
    pub name: String,
    /// `Pristine`.
    pub label: String,
    /// What it does, in the game's words.
    pub help: String,
}

/// More than any item has: text with more is not the game's, and is not worth the work.
const MOST_MODIFIERS: usize = 16;

/// How much of a side "cannot be changed".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lock {
    Open,
    /// This many of its modifiers, picked at random and not shown.
    Some(usize),
    All,
}

/// What the rules need to know about a modifier beyond [`Current`].
#[derive(Debug, Clone, Default)]
struct Trait {
    crafted: bool,
    veiled: bool,
    influence: bool,
    adds: Vec<String>,
}

/// An item laid out for crafting.
pub struct Bench<'a> {
    table: &'a ModTable,
    /// What can roll on it, at the level its modifiers are limited to.
    mods: BaseMods,
    item_level: Option<u32>,
    rarity: Rarity,
    pub current: Vec<Current>,
    traits: Vec<Trait>,
    magic_limits: [u32; 2],
    rare_limits: [u32; 2],
    locks: [Lock; 2],
    no_attack: bool,
    no_caster: bool,
    /// Implicit restrictions (such as Kinetic Wand's "Cannot roll Caster Modifiers"): they stay
    /// across reforges and are not metamods.
    implicit_no_attack: bool,
    implicit_no_caster: bool,
    multicraft: bool,
    influences: Vec<Influence>,
    /// Tiers of the Searing Exarch and Eater of Worlds implicits; 0 where there is one of an
    /// unknown tier.
    eldritch: [Option<u32>; 2],
    synthesised: bool,
    sealed: Option<&'static str>,
    /// The only currencies it takes, in the item's words: `Chaos Orbs, Vaal Orbs, Delirium Orbs
    /// and Chisels` on a Nightmare Map.
    only: Option<String>,
}

/// A family that may be drawn, with the tiers left to it and their weights.
struct Candidate<'a> {
    family: &'a ModFamily,
    tiers: Vec<(&'a ModTier, f64)>,
    weight: f64,
}

impl Candidate<'_> {
    fn side(&self) -> usize {
        side_index(self.family.affix)
    }
}

/// A state a craft starts rolling from: what is kept.
#[derive(Debug, Clone)]
struct Start {
    probability: f64,
    free: [u32; 2],
    groups: Vec<String>,
    /// Modifiers kept; they count towards how many the item ends up with.
    count: u32,
}

fn lock(text: &str, side: &str) -> Option<Lock> {
    let text = text.to_lowercase();
    if text == format!("{}es cannot be changed", side) || text == format!("{side} modifiers cannot be changed") {
        return Some(Lock::All);
    }
    let (n, rest) = text.split_once(' ')?;
    // The bench has the two kinds; another number is not the game's.
    let n = n.parse().ok().filter(|n| matches!(n, 1 | 2))?;
    (rest == format!("{side} modifier cannot be changed") || rest == format!("{side} modifiers cannot be changed")).then_some(Lock::Some(n))
}

/// Every choice of `n` out of `list`.
fn subsets(list: &[usize], n: usize) -> Vec<Vec<usize>> {
    if n >= list.len() {
        return vec![list.to_vec()];
    }
    if n == 0 {
        return vec![Vec::new()];
    }
    let mut out = subsets(&list[1..], n - 1);
    out.iter_mut().for_each(|s| s.insert(0, list[0]));
    out.extend(subsets(&list[1..], n));
    out
}

/// How many modifiers a full reforge ends with, for an item that may have `slots`.
fn totals(slots: u32) -> Vec<(f64, u32)> {
    match slots {
        0 => Vec::new(),
        1 => vec![(1.0, 1)],
        2 => vec![(0.5, 1), (0.5, 2)],
        3 => vec![(1.0, 3)],
        4 => vec![(0.65, 3), (0.35, 4)],
        5 => vec![(2.0 / 3.0, 4), (1.0 / 3.0, 5)],
        _ => vec![(8.0 / 12.0, 4), (3.0 / 12.0, 5), (1.0 / 12.0, 6)],
    }
}

fn eldritch_tier(name: &str) -> u32 {
    ["Lesser", "Greater", "Grand", "Exceptional", "Exquisite", "Perfect"].iter().position(|n| *n == name).map_or(0, |i| i as u32 + 1)
}

fn has(list: &[String], tag: &str) -> bool {
    list.iter().any(|t| t == tag)
}

/// What may be on the item next to a veiled prefix, and next to a veiled suffix: the groups taken,
/// with the probability of each case. No cases: no veil on that side.
type Beside = [Vec<(f64, Vec<String>)>; 2];

/// Groups one of which comes first, each with its chance to.
type Sure = Vec<(usize, f64)>;

impl<'a> Bench<'a> {
    /// Lays an item out. `mods` is what can roll on it, the tags of its influences, map tier or
    /// cluster enchantment included. `None` for what is not crafted: uniques, relics...
    pub fn new(table: &'a ModTable, mods: BaseMods, item: &ParsedItem) -> Option<Self> {
        if item.game != Game::Poe1 || !matches!(item.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) {
            return None;
        }
        let side = match mods.domain.as_str() {
            "item" | "heist_area" => 3,
            // Maps of today are `MapKey`; `Map` are those of before 3.30, one base per area.
            "area" if matches!(mods.item_class.as_str(), "Map" | "MapKey") => 3,
            "jewel" | "abyss_jewel" | "affliction_jewel" | "heist_npc" | "heist_trinket" => 2,
            // Never rare.
            "flask" | "tincture" => 0,
            _ => return None,
        };
        // The modifiers of ordinary jewels do not ask for an item level.
        let mut mods = if mods.domain == "jewel" { table.pool("jewel", &mods, None, &[]) } else { mods };
        let (current, traits) = current_mods(table, &mut mods, item);
        if current.len() > MOST_MODIFIERS {
            return None;
        }
        let rare_limits = if side == 0 { [0, 0] } else { allowance(item).map(|a| (side + a).max(0) as u32) };
        let [p, s] = rare_limits;
        let magic_limits = match () {
            _ if side > 0 && p >= s + 3 => [2, 0],
            _ if side > 0 && s >= p + 3 => [0, 2],
            _ => [1, 1],
        };
        let explicit_texts = || item.modifiers.iter().filter(|m| m.kind != ModKind::Implicit).flat_map(|m| m.text.lines());
        let implicit_texts = || item.modifiers.iter().filter(|m| m.kind == ModKind::Implicit).flat_map(|m| m.text.lines());
        let says = |what: &str| explicit_texts().any(|l| l.eq_ignore_ascii_case(what));
        let implicit_says = |what: &str| implicit_texts().any(|l| l.eq_ignore_ascii_case(what));
        let locks = ["prefix", "suffix"].map(|side| explicit_texts().find_map(|l| lock(l, side)).unwrap_or(Lock::Open));
        // Every choice of what a partial lock protects is worked out, so made-up text with many
        // modifiers would take long. The room above six is for a copy without details, where the
        // lines of one modifier can count as two.
        if locks.iter().any(|l| matches!(l, Lock::Some(_))) && current.len() > 9 {
            return None;
        }
        let eldritch = [Influence::SearingExarch, Influence::EaterOfWorlds].map(|of| {
            let tier = item.modifiers.iter().filter_map(|m| m.info.as_ref()).find(|i| i.eldritch == Some(of)).map(|i| i.eldritch_tier.as_deref().map_or(0, eldritch_tier));
            tier.or(item.influences.contains(&of).then_some(0))
        });
        let f = &item.flags;
        Some(Self {
            table,
            item_level: item.item_level,
            rarity: item.rarity.clone(),
            magic_limits,
            rare_limits,
            locks,
            no_attack: says("Cannot roll Attack Modifiers"),
            no_caster: says("Cannot roll Caster Modifiers"),
            implicit_no_attack: implicit_says("Cannot roll Attack Modifiers"),
            implicit_no_caster: implicit_says("Cannot roll Caster Modifiers"),
            multicraft: says("Can have up to 3 Crafted Modifiers"),
            influences: item.influences.iter().copied().filter(|i| !matches!(i, Influence::SearingExarch | Influence::EaterOfWorlds)).collect(),
            eldritch,
            synthesised: f.synthesised,
            sealed: if f.corrupted {
                Some("Corrupted items cannot be changed.")
            } else if f.mirrored {
                Some("Mirrored items cannot be changed.")
            } else if f.unmodifiable {
                Some("This item cannot be modified.")
            } else if f.unidentified {
                Some("Identify the item first.")
            } else {
                None
            },
            only: item.raw.lines().find_map(|l| l.trim().strip_prefix("Modifiable only with ")).map(str::to_owned),
            mods,
            current,
            traits,
        })
    }

    /// How many modifiers a reforge of the whole item ends with.
    fn totals(&self, limits: [u32; 2]) -> Vec<(f64, u32)> {
        let slots = limits[0] + limits[1];
        // Nightmare Maps never have fewer than six.
        if has(&self.mods.tags, "map_force_6_mods") { vec![(1.0, slots)] } else { totals(slots) }
    }

    fn limits(&self) -> [u32; 2] {
        match self.rarity {
            Rarity::Normal => [0, 0],
            Rarity::Magic => self.magic_limits,
            _ => self.rare_limits,
        }
    }

    /// Prefixes (or suffixes) on the item and how many it may have at its rarity.
    pub fn slots(&self, affix: Affix) -> (u32, u32) {
        (self.current.iter().filter(|c| c.affix == Some(affix)).count() as u32, self.limits()[side_index(affix)])
    }

    /// The fossils that work on the item; none for other crafts.
    pub fn extras(&self, craft: Craft) -> Vec<Extra> {
        if craft != Craft::Fossil {
            return Vec::new();
        }
        let fossils = self.table.recipes().fossils.iter().filter(|f| self.takes(f));
        fossils.map(|f| Extra { name: f.name.clone(), label: f.name.trim_end_matches(" Fossil").to_owned(), help: f.text.join("; ") }).collect()
    }

    fn takes(&self, f: &FossilRecipe) -> bool {
        let any = |tags: &[String]| overlap(tags, &self.mods.tags);
        // What a Tangled Fossil does is only known once the resonator is full.
        f.name != "Tangled Fossil" && (f.allowed_tags.is_empty() || any(&f.allowed_tags)) && !any(&f.forbidden_tags)
    }

    fn is_equipment(&self) -> bool {
        self.mods.domain == "item"
    }

    fn is_jewel(&self) -> bool {
        matches!(self.mods.domain.as_str(), "jewel" | "abyss_jewel" | "affliction_jewel")
    }

    fn takes_eldritch(&self) -> bool {
        matches!(self.mods.item_class.as_str(), "Body Armour" | "Boots" | "Gloves" | "Helmet")
    }

    /// Whether a "cannot be changed" or "cannot roll" modifier is on the item.
    fn metamod(&self) -> bool {
        self.no_attack || self.no_caster || self.locks != [Lock::Open, Lock::Open]
    }

    /// The modifiers a craft may keep, with the probability of each set. Fractured ones always
    /// stay; `locks` says whether "cannot be changed" is heeded.
    fn kept(&self, locks: bool) -> Vec<(f64, Vec<usize>)> {
        let side = |affix: Affix| -> Vec<Vec<usize>> {
            let on: Vec<usize> = (0..self.current.len()).filter(|&i| self.current[i].affix == Some(affix)).collect();
            match self.locks[side_index(affix)] {
                Lock::All if locks => vec![on],
                Lock::Some(n) if locks => subsets(&on, n),
                _ => vec![Vec::new()],
            }
        };
        let (prefixes, suffixes) = (side(Affix::Prefix), side(Affix::Suffix));
        let each = 1.0 / (prefixes.len() * suffixes.len()) as f64;
        let mut out = Vec::new();
        for p in &prefixes {
            for s in &suffixes {
                let mut set: Vec<usize> = (0..self.current.len()).filter(|i| self.current[*i].fractured || p.contains(i) || s.contains(i)).collect();
                set.sort_unstable();
                out.push((each, set));
            }
        }
        out
    }

    fn free(&self, limits: [u32; 2], kept: &[usize]) -> [u32; 2] {
        let mut left = limits;
        for &i in kept {
            match self.current[i].affix {
                Some(a) => left[side_index(a)] = left[side_index(a)].saturating_sub(1),
                // Which slot it takes is not known, only that it takes one.
                None => {
                    let i = usize::from(left[1] > left[0]);
                    left[i] = left[i].saturating_sub(1);
                }
            }
        }
        left
    }

    fn start(&self, probability: f64, limits: [u32; 2], kept: &[usize]) -> Start {
        let groups = kept.iter().flat_map(|&i| self.current[i].groups.iter().cloned()).collect();
        Start { probability, free: self.free(limits, kept), groups, count: kept.len() as u32 }
    }

    fn everything(&self) -> Vec<usize> {
        (0..self.current.len()).collect()
    }

    /// What can roll next to the kept modifiers, whose tags count.
    fn pool(&self, kept: &[usize], extra: &[&str]) -> BaseMods {
        let adds: Vec<&str> = kept.iter().flat_map(|&i| self.traits[i].adds.iter().map(String::as_str)).chain(extra.iter().copied()).collect();
        if adds.is_empty() { self.mods.clone() } else { self.table.pool(&self.mods.domain, &self.mods, self.mods.item_level, &adds) }
    }

    fn candidates<'m>(&self, mods: &'m BaseMods, factor: impl Fn(&ModFamily, &ModTier) -> f64) -> Vec<Candidate<'m>> {
        self.candidates_with(mods, [self.no_attack || self.implicit_no_attack, self.no_caster || self.implicit_no_caster], factor)
    }

    fn candidates_with<'m>(&self, mods: &'m BaseMods, no_roll: [bool; 2], factor: impl Fn(&ModFamily, &ModTier) -> f64) -> Vec<Candidate<'m>> {
        let barred = |f: &ModFamily| (no_roll[0] && has(&f.tags, "attack")) || (no_roll[1] && has(&f.tags, "caster"));
        mods.prefixes
            .iter()
            .chain(&mods.suffixes)
            .filter(|f| !barred(f))
            .filter_map(|family| {
                let tiers: Vec<(&ModTier, f64)> =
                    family.tiers.iter().filter(|t| t.allowed).map(|t| (t, f64::from(t.weight) * factor(family, t))).filter(|(_, w)| *w > 0.0).collect();
                let weight = tiers.iter().map(|(_, w)| w).sum();
                (weight > 0.0).then_some(Candidate { family, tiers, weight })
            })
            .collect()
    }

    /// Whether "Cannot roll Attack/Caster" stays in place during a reforge (either as an implicit or
    /// because it is guaranteed kept by a lock or fracture).
    fn kept_no_roll(&self, sure: &[usize]) -> [bool; 2] {
        let kept = |what: &str| sure.iter().any(|&i| self.current[i].text.lines().any(|l| l.eq_ignore_ascii_case(what)));
        [self.implicit_no_attack || kept("Cannot roll Attack Modifiers"), self.implicit_no_caster || kept("Cannot roll Caster Modifiers")]
    }

    /// Draws modifiers from each start until the item has as many as `totals` says. With `first`,
    /// one of the candidates it accepts comes before the others. `None` when that cannot be.
    fn roll(&self, pool: &[Candidate], starts: &[Start], totals: &[(f64, u32)], first: Option<&dyn Fn(&ModFamily) -> bool>) -> Option<Vec<Added>> {
        let mut merged: Vec<Start> = Vec::with_capacity(starts.len());
        for s in starts {
            let mut groups = s.groups.clone();
            groups.sort_unstable();
            groups.dedup();
            match merged.iter_mut().find(|m| m.free == s.free && m.count == s.count && m.groups == groups) {
                Some(m) => m.probability += s.probability,
                None => merged.push(Start { groups, ..*s }),
            }
        }
        let units = self.units(pool);
        let mut chances = vec![0.0; pool.len()];
        let mut reachable = vec![false; pool.len()];
        let open = |start: &Start, without: Option<usize>| -> Vec<usize> {
            (0..pool.len()).filter(|&i| start.free[pool[i].side()] > 0 && without != Some(units[i]) && !overlap(&pool[i].family.groups, &start.groups)).collect()
        };
        let run = |free: [u32; 2], open: &[usize], count: u32| -> Vec<f64> {
            let counts: Vec<(f64, u32)> = totals.iter().map(|&(p, n)| (p, n.saturating_sub(count))).collect();
            let draws: Vec<Draw> = open.iter().map(|&i| Draw { side: pool[i].side(), unit: units[i], weight: pool[i].weight }).collect();
            rolled(&draws, free, &counts)
        };
        let mut add = |i: usize, chance: f64| {
            chances[i] += chance;
            reachable[i] |= chance > 0.0;
        };
        let mut possible = first.is_none();
        for start in &merged {
            let all = open(start, None);
            let Some(first) = first else {
                for (&i, chance) in all.iter().zip(run(start.free, &all, start.count)) {
                    add(i, start.probability * chance);
                }
                continue;
            };
            let heads: Vec<usize> = all.iter().copied().filter(|&i| first(pool[i].family)).collect();
            let total: f64 = heads.iter().map(|&i| pool[i].weight).sum();
            if heads.is_empty() {
                continue;
            }
            possible = true;
            for side in 0..2 {
                let mut free = start.free;
                free[side] = free[side].saturating_sub(1);
                let rest: Vec<usize> = all.iter().copied().filter(|&i| free[pool[i].side()] > 0).collect();
                let mut weights: HashMap<usize, [f64; 2]> = HashMap::new();
                for &i in &rest {
                    weights.entry(units[i]).or_default()[pool[i].side()] += pool[i].weight;
                }
                // What follows depends only on the group of the first one, and is the same for
                // groups of the same weight with their places swapped.
                let mut alike: Vec<([f64; 2], Sure)> = Vec::new();
                for &i in heads.iter().filter(|&&i| pool[i].side() == side) {
                    let share = start.probability * pool[i].weight / total;
                    add(i, share);
                    let weight = weights.get(&units[i]).copied().unwrap_or_default();
                    let at = alike.iter().position(|a| a.0 == weight).unwrap_or_else(|| {
                        alike.push((weight, Vec::new()));
                        alike.len() - 1
                    });
                    match alike[at].1.iter_mut().find(|m| m.0 == units[i]) {
                        Some(m) => m.1 += share,
                        None => alike[at].1.push((units[i], share)),
                    }
                }
                for (_, members) in alike {
                    let model = members[0];
                    let sum: f64 = members.iter().map(|m| m.1).sum();
                    let share_of = |i: usize| members.iter().find(|m| m.0 == units[i]).map_or(0.0, |m| m.1);
                    let others: Vec<usize> = rest.iter().copied().filter(|&i| units[i] != model.0).collect();
                    let found = run(free, &others, start.count + 1);
                    // The chance per weight of a member that was not first.
                    let mut each = [0.0; 2];
                    for (&i, chance) in others.iter().zip(found) {
                        add(i, chance * (sum - share_of(i)));
                        if share_of(i) > 0.0 {
                            each[pool[i].side()] = chance / pool[i].weight;
                        }
                    }
                    for &i in rest.iter().filter(|&&i| units[i] == model.0) {
                        add(i, each[pool[i].side()] * pool[i].weight * (sum - model.1));
                    }
                }
            }
        }
        possible.then(|| sorted((0..pool.len()).filter(|&i| reachable[i]).map(|i| added(&pool[i], chances[i])).collect()))
    }

    /// Numbers the candidates so that those that cannot be on an item together share a number.
    fn units(&self, pool: &[Candidate]) -> Vec<usize> {
        // A small cluster jewel takes one notable, though each has a group of its own.
        let one_notable = has(&self.mods.tags, "expansion_jewel_small");
        let mut by_group: HashMap<&str, usize> = HashMap::new();
        let mut out: Vec<usize> = Vec::with_capacity(pool.len());
        for (i, c) in pool.iter().enumerate() {
            let notable = (one_notable && has(&c.family.adds, "has_affliction_notable")).then_some("\0notable");
            let names: Vec<&str> = c.family.groups.iter().map(String::as_str).chain(notable).collect();
            let known: Vec<usize> = names.iter().filter_map(|n| by_group.get(n).copied()).collect();
            let unit = known.iter().copied().min().unwrap_or(i);
            out.iter_mut().filter(|u| known.contains(u)).for_each(|u| *u = unit);
            by_group.values_mut().filter(|u| known.contains(u)).for_each(|u| *u = unit);
            by_group.extend(names.into_iter().map(|n| (n, unit)));
            out.push(unit);
        }
        out
    }

    /// One more modifier next to all the item has.
    fn add_one(&self, limits: [u32; 2], only: Option<Affix>, extra: &[&str], keep: impl Fn(&ModFamily) -> bool) -> Vec<Added> {
        self.add_from(self.pool(&self.everything(), extra), limits, only, keep)
    }

    /// [`Bench::add_one`] out of other modifiers than the item's own pool.
    fn add_from(&self, mods: BaseMods, limits: [u32; 2], only: Option<Affix>, keep: impl Fn(&ModFamily) -> bool) -> Vec<Added> {
        let all = self.everything();
        let mut start = self.start(1.0, limits, &all);
        if let Some(side) = only {
            start.free[1 - side_index(side)] = 0;
        }
        let pool = self.candidates(&mods, |f, _| if keep(f) { 1.0 } else { 0.0 });
        self.roll(&pool, &[start], &[(1.0, all.len() as u32 + 1)], None).unwrap_or_default()
    }

    /// A reforge of the whole item that keeps what it must.
    fn reforge(&self, limits: [u32; 2], factor: impl Fn(&ModFamily, &ModTier) -> f64, first: Option<&dyn Fn(&ModFamily) -> bool>) -> Option<Vec<Added>> {
        let kept = self.kept(true);
        let starts: Vec<Start> = kept.iter().map(|(p, set)| self.start(*p, limits, set)).collect();
        // Only a full lock or a fracture makes it certain which tags stay.
        let sure: Vec<usize> = self.everything().into_iter().filter(|i| kept.iter().all(|(_, set)| set.contains(i))).collect();
        let mods = self.pool(&sure, &[]);
        // Harvest's type-guaranteed reforges respect "Cannot roll Attack/Caster" (3.27); plain
        // Chaos/Alteration reforges wipe that suffix first unless suffixes cannot be changed.
        let no_roll = if first.is_some() { [self.no_attack || self.implicit_no_attack, self.no_caster || self.implicit_no_caster] } else { self.kept_no_roll(&sure) };
        self.roll(&self.candidates_with(&mods, no_roll, factor), &starts, &self.totals(limits), first)
    }

    /// The modifiers one of which may be removed, with the chance of each.
    fn removable(&self, locks: bool, may: impl Fn(usize) -> bool) -> Vec<Target> {
        let mut chances = vec![0.0; self.current.len()];
        for (p, kept) in self.kept(locks) {
            let open: Vec<usize> = (0..self.current.len()).filter(|i| !kept.contains(i) && may(*i)).collect();
            open.iter().for_each(|&i| chances[i] += p / open.len() as f64);
        }
        chances.into_iter().enumerate().filter(|(_, c)| *c > 0.0).map(|(index, chance)| Target { index, chance }).collect()
    }

    /// Why a craft cannot be used on the item as it is, whatever its version.
    pub fn blocked(&self, craft: Craft) -> Option<String> {
        if let Some(why) = self.sealed {
            return Some(why.into());
        }
        if let Some(only) = self.only.as_ref().filter(|only| !craft.grades().iter().any(|g| only.contains(&format!("{}s", g.name)))) {
            return Some(format!("This item takes only {only}."));
        }
        let (normal, magic, rare) = (self.rarity == Rarity::Normal, self.rarity == Rarity::Magic, self.rarity == Rarity::Rare);
        let needs = |what: &str| Some(format!("Needs a {what} item."));
        let full = self.free(self.limits(), &self.everything()) == [0, 0];
        let full_text = || Some("Every prefix and suffix slot is taken.".to_owned());
        let conquered = || (!self.influences.is_empty()).then(|| "Does not work on influenced items.".to_owned());
        match craft {
            Craft::Regal | Craft::Alchemy | Craft::Chaos | Craft::Exalted if self.rare_limits == [0, 0] => Some("Flasks and tinctures cannot be Rare.".into()),
            Craft::Influence if !self.is_equipment() => Some("Works on equipment only.".into()),
            Craft::Essence if !self.table.recipes().essences.iter().any(|e| self.essence_mod(&e.mods).is_some()) => Some("No essence works on this kind of item.".into()),
            Craft::Fossil | Craft::Reforge | Craft::Swap | Craft::Beast | Craft::Fracturing | Craft::Veiled if !(self.is_equipment() || self.is_jewel()) => {
                Some("Works on equipment and jewels only.".into())
            }
            Craft::Implicit | Craft::Eldritch | Craft::Dominance if !self.takes_eldritch() => Some("Works on body armours, boots, gloves and helmets only.".into()),
            Craft::Transmutation if !normal => needs("Normal"),
            Craft::Alchemy if !normal => needs("Normal"),
            Craft::Alteration | Craft::Augmentation | Craft::Regal if !magic => needs("Magic"),
            Craft::Chaos | Craft::Exalted | Craft::Influence | Craft::Reforge | Craft::Swap | Craft::Beast | Craft::Fracturing if !rare => needs("Rare"),
            Craft::Annulment | Craft::Scouring | Craft::Dominance if normal => needs("Magic or Rare"),
            Craft::Essence | Craft::Fossil if magic => needs("Normal or Rare"),
            Craft::Essence | Craft::Fossil if self.metamod() => Some("Does not work while the item has a “cannot be changed” or “cannot roll” modifier.".into()),
            Craft::Augmentation | Craft::Exalted | Craft::Influence | Craft::Swap if full => full_text(),
            Craft::Annulment | Craft::Scouring | Craft::Beast if self.current.iter().all(|c| c.fractured) => Some("There is no modifier it could remove.".into()),
            Craft::Influence if !self.influences.is_empty() => Some("The item already has an influence.".into()),
            Craft::Influence | Craft::Fracturing if self.current.iter().any(|c| c.fractured) => Some("The item has a fractured modifier.".into()),
            Craft::Influence | Craft::Fracturing if self.synthesised => Some("Does not work on synthesised items.".into()),
            Craft::Influence if self.eldritch != [None, None] => Some("Does not work on items with Eldritch implicits.".into()),
            Craft::Swap | Craft::Implicit | Craft::Fracturing => conquered().or_else(|| {
                (craft == Craft::Fracturing && self.current.len() < 4).then(|| "Needs at least four modifiers.".into())
            }),
            Craft::Eldritch => self.dominant().err().map(str::to_owned),
            Craft::Dominance if self.traits.iter().filter(|t| t.influence).count() < 2 => Some("Needs at least two influenced modifiers.".into()),
            _ => None,
        }
    }

    /// The side the Eldritch orbs act on: the Searing Exarch's prefixes or the Eater of Worlds'
    /// suffixes, whichever implicit is of the higher tier.
    fn dominant(&self) -> Result<Affix, &'static str> {
        match self.eldritch {
            [None, None] => Err("Needs an Eldritch implicit."),
            [Some(_), None] => Ok(Affix::Prefix),
            [None, Some(_)] => Ok(Affix::Suffix),
            [Some(0), Some(_)] | [Some(_), Some(0)] => Err("The tiers of the two Eldritch implicits are not known. Copy the item with its modifier details."),
            [Some(a), Some(b)] if a == b => Err("Needs one Eldritch implicit to be of a higher tier than the other."),
            [Some(a), Some(b)] => Ok(if a > b { Affix::Prefix } else { Affix::Suffix }),
        }
    }

    /// What the chosen craft does to the item.
    pub fn outcome(&self, choice: &Choice) -> Outcome {
        let blocked = |why: String| Outcome { blocked: Some(why), ..Outcome::default() };
        if let Some(why) = self.blocked(choice.craft) {
            return blocked(why);
        }
        let mut out = Outcome::default();
        let plain = |_: &ModFamily, _: &ModTier| 1.0;
        let any = |_: &ModFamily| true;
        let grade = choice.grade.min(choice.craft.grades().len().saturating_sub(1));
        let mut reforged = None;
        match choice.craft {
            Craft::Transmutation | Craft::Alteration => {
                out.adds = self.reforge(self.magic_limits, plain, None).unwrap_or_default();
                reforged = Some(self.magic_limits);
            }
            Craft::Alchemy | Craft::Chaos => {
                out.adds = self.reforge(self.rare_limits, plain, None).unwrap_or_default();
                reforged = Some(self.rare_limits);
            }
            Craft::Augmentation | Craft::Exalted | Craft::Regal => {
                out.adds = self.add_one(if choice.craft == Craft::Regal { self.rare_limits } else { self.limits() }, None, &[], any);
                if out.adds.is_empty() {
                    return blocked("No modifier can be added at this item level.".into());
                }
            }
            Craft::Annulment => {
                out.targets = self.removable(true, |_| true);
                if out.targets.is_empty() {
                    return blocked("There is no modifier it could remove.".into());
                }
            }
            Craft::Scouring => self.scour(&mut out),
            Craft::Fracturing => {
                out.targets = (0..self.current.len()).map(|index| Target { index, chance: 1.0 / self.current.len() as f64 }).collect();
                out.notes.push("The modifier it picks can never be changed again. “Cannot be changed” modifiers do not steer it.".into());
            }
            Craft::Influence => {
                let tags = influence_tags(&self.mods.item_class, &[INFLUENCES[grade].1]);
                let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
                out.adds = self.add_one(self.rare_limits, None, &tags, |f| has(&f.tags, INFLUENCE_TAG));
                if out.adds.is_empty() {
                    return blocked("This influence has no modifier for the item.".into());
                }
                out.notes.push("The new modifier is sure to be one of the influence's own, and the item keeps the influence.".into());
            }
            Craft::Swap => {
                let (label, tag) = SWAPS[grade];
                out.adds = self.add_one(self.rare_limits, None, &[], |f| has(&f.tags, tag));
                if out.adds.is_empty() {
                    return blocked(format!("No {label} modifier can be added."));
                }
                out.targets = self.removable(true, |_| true);
                out.notes.push("The new modifier is added first; then one of the others is removed.".into());
                out.notes.push(format!("Costs {} and a Sacred Crystallised Lifeforce.", swap_cost(label)));
            }
            Craft::Beast => {
                let (add, remove) = if grade == 0 { (Affix::Prefix, Affix::Suffix) } else { (Affix::Suffix, Affix::Prefix) };
                if self.free(self.rare_limits, &self.everything())[side_index(add)] == 0 {
                    return blocked(format!("There is no free {} slot.", side_name(add)));
                }
                // The beast's level counts, not the item's, and it is not known here.
                let tags: Vec<&str> = self.traits.iter().flat_map(|t| t.adds.iter().map(String::as_str)).collect();
                out.adds = self.add_from(self.table.pool(&self.mods.domain, &self.mods, None, &tags), self.rare_limits, Some(add), any);
                out.targets = self.removable(true, |i| self.current[i].affix == Some(remove));
                if out.targets.is_empty() {
                    out.notes.push(format!("There is no {} it could remove, so nothing is lost.", side_name(remove)));
                }
                let highest = out.adds.iter().flat_map(|a| &a.tiers).map(|t| t.level).max().unwrap_or(0);
                out.notes.push(format!("The beast's level limits the new modifier, not the item's. These chances are for a beast of level {highest} or more; a lower one cannot give the best tiers."));
            }
            Craft::Reforge => {
                reforged = Some(self.rare_limits);
                match HARVEST.get(grade) {
                    Some(h) => {
                        let guaranteed = |f: &ModFamily| has(&f.tags, h.tag);
                        match self.reforge(self.rare_limits, plain, Some(&guaranteed)) {
                            Some(adds) => out.adds = adds,
                            None => return blocked(format!("No {} modifier can roll on this item.", h.label)),
                        }
                        out.notes.push(format!("One of the modifiers is sure to be a {} one. Costs {}.", h.label, h.cost));
                    }
                    None => {
                        let more = grade == HARVEST.len();
                        out.adds = self.reforge_like(more);
                        let (word, factor) = if more { ("more", "ten times") } else { ("less", "a tenth of") };
                        out.notes.push(format!("How much {word} likely is not published: these chances take {factor} the usual weight for the types the item has, which is what Craft of Exile assumes."));
                        out.notes.push("Costs 200 Wild Crystallised Lifeforce.".into());
                        reforged = None;
                    }
                }
            }
            Craft::Fossil => {
                reforged = Some(self.rare_limits);
                if let Err(why) = self.fossils(choice, &mut out) {
                    return blocked(why);
                }
                if choice.extras.is_empty() {
                    reforged = None;
                }
            }
            Craft::Essence => self.essences(grade, &mut out),
            Craft::Bench => self.bench(&mut out),
            Craft::Implicit => {
                let (domain, whose) = if grade < 4 { (pools::EXARCH, "Searing Exarch") } else { (pools::EATER, "Eater of Worlds") };
                let tier = grade % 4 + 1;
                // Each currency rules out the tiers that are not its own; the tags count backwards.
                let others: Vec<String> = (1..=6).filter(|t| *t != tier).map(|t| format!("no_tier_{}_eldritch_implicit", 7 - t)).collect();
                let others: Vec<&str> = others.iter().map(String::as_str).collect();
                let mods = self.table.pool(domain, &self.mods, None, &others);
                let list: Vec<Added> = shares(&mods)
                    .into_iter()
                    .map(|mut a| {
                        // Counted as everywhere else: the best is 1.
                        a.tiers.iter_mut().for_each(|t| t.tier = 7 - tier as u32);
                        a
                    })
                    .collect();
                out.implicits.push((format!("{whose} implicits"), list));
                if self.item_level.is_some_and(|l| l < 75) {
                    out.notes.push("The game data gives these implicits level 75. Whether that keeps them off an item of a lower level is not known.".into());
                }
                out.notes.push(match self.eldritch {
                    [None, None] => "It replaces the item's implicits.".into(),
                    _ => format!("It replaces the {whose} implicit, if there is one, and leaves the other one."),
                });
            }
            Craft::Eldritch => {
                let side = match self.dominant() {
                    Ok(side) => side,
                    Err(why) => return blocked(why.into()),
                };
                if let Err(why) = self.eldritch(side, grade, &mut out) {
                    return blocked(why);
                }
            }
            Craft::Veiled => match self.veiled(grade, &mut out) {
                Ok(true) => reforged = Some(self.rare_limits),
                Ok(false) => {}
                Err(why) => return blocked(why),
            },
            Craft::Dominance => {
                let mut chances = vec![0.0; self.current.len()];
                let mut usable = 0.0;
                for (p, kept) in self.kept(true) {
                    let open: Vec<usize> = (0..self.current.len()).filter(|i| !kept.contains(i) && self.traits[*i].influence).collect();
                    if open.len() >= 2 {
                        usable += p;
                        open.iter().for_each(|&i| chances[i] += p / open.len() as f64);
                    }
                }
                if usable == 0.0 {
                    return blocked("“Cannot be changed” modifiers protect all but one influenced modifier.".into());
                }
                out.targets = chances.into_iter().enumerate().filter(|(_, c)| *c > 0.0).map(|(index, c)| Target { index, chance: c / usable }).collect();
                out.notes.push("One of these is removed and one of the others raised a tier, each equally likely. The best tier becomes an elevated modifier.".into());
                if usable < 1.0 - 1e-9 {
                    out.notes.push("It can only be used if the locked modifiers leave at least two influenced ones open.".into());
                }
            }
            Craft::Vaal => self.vaal(&mut out),
        }
        if let Some(limits) = reforged {
            self.reforge_notes(limits, &mut out);
        }
        if self.is_jewel() && reforged.is_some() && self.mods.domain != "affliction_jewel" {
            out.notes.push("Modifiers for one weapon type rule out those for another. The chances leave that aside and can be off by a percentage point or two.".into());
        }
        if self.current.iter().any(|c| c.affix.is_none()) {
            out.notes.push("Some of the item's modifiers could not be told to be a prefix or a suffix, so the free slots are approximate.".into());
        }
        if !out.adds.is_empty() && self.one_damage_type() {
            out.notes.push("This base does not roll modifiers of other damage types, which the chances leave aside.".into());
        }
        out
    }

    /// The four rings whose implicit rules out other damage types.
    fn one_damage_type(&self) -> bool {
        matches!(self.mods.base.as_str(), "Cryonic Ring" | "Enthalpic Ring" | "Synaptic Ring" | "Fugitive Ring")
    }

    fn reforge_notes(&self, limits: [u32; 2], out: &mut Outcome) {
        if out.adds.is_empty() {
            return;
        }
        let always_full = self.totals(limits).iter().all(|t| t.1 == limits[0] + limits[1]);
        out.notes.push(match limits[0] + limits[1] {
            6 if always_full => "Six modifiers. Each percentage is the chance that the modifier is among them.".into(),
            6 if self.mods.domain == "area" => "Four, five or six modifiers. How often is not published; these chances take 8 : 3 : 1, as players have counted on equipment. Each is the chance that the modifier is among them.".into(),
            2 => "One or two modifiers, taken to be equally likely. Each percentage is the chance that the modifier is among them.".into(),
            3 => "Three modifiers. Each percentage is the chance that the modifier is among them.".into(),
            4 => "Three or four modifiers. How often is not published; these chances take 65 to 35, as Craft of Exile does. Each is the chance that the modifier is among them.".into(),
            5 => "Four or five modifiers. How often is not published; these chances take 2 to 1, as Craft of Exile does. Each is the chance that the modifier is among them.".to_owned(),
            _ => "Four, five or six modifiers (8 : 3 : 1, as players have counted). Each percentage is the chance that the modifier is among them.".into(),
        });
        if self.current.is_empty() {
            return;
        }
        let random = self.locks.iter().any(|l| matches!(l, Lock::Some(_)));
        let kept = self.kept(true);
        let sure = (0..self.current.len()).filter(|i| kept.iter().all(|(_, set)| set.contains(i))).count();
        out.notes.push(match (sure, random) {
            (0, false) => "The item's present modifiers are replaced.".into(),
            (_, true) => "The modifiers that “cannot be changed” are picked at random; the chances allow for each case.".into(),
            (1, false) => "One of the present modifiers stays, the others are replaced.".into(),
            (n, false) => format!("{n} of the present modifiers stay, the others are replaced."),
        });
    }

    fn scour(&self, out: &mut Outcome) {
        let mut gone = vec![0.0; self.current.len()];
        let kept = self.kept(true);
        for (p, kept) in &kept {
            (0..gone.len()).filter(|i| !kept.contains(i)).for_each(|i| gone[i] += p);
        }
        out.targets = gone.iter().enumerate().filter(|(_, c)| **c > 0.0).map(|(index, &chance)| Target { index, chance }).collect();
        if out.targets.is_empty() {
            out.blocked = Some("There is no modifier it could remove.".into());
            return;
        }
        let left = |n: usize| kept.iter().any(|(_, set)| set.len() == n);
        let many = kept.iter().any(|(_, set)| set.len() > 1);
        out.notes.push(
            match (left(0), left(1), many) {
                (true, _, _) => "The item becomes Normal.",
                (_, true, true) => "The other modifiers stay. The item becomes Magic if only one does, and keeps its rarity otherwise.",
                (_, true, false) => "The other modifier stays, and the item is Magic.",
                _ => "The other modifiers stay, and so does the item's rarity.",
            }
            .into(),
        );
    }

    /// Harvest's reforge that favours, or avoids, the types of modifier the item has.
    fn reforge_like(&self, more: bool) -> Vec<Added> {
        let like = |f: &ModFamily| self.current.iter().any(|c| overlap(&c.groups, &f.groups));
        let least = if self.is_jewel() { 3 } else { 4 };
        let total = (self.current.len() as u32).max(least).min(self.rare_limits[0] + self.rare_limits[1]);
        let kept = self.kept(true);
        let starts: Vec<Start> = kept.iter().map(|(p, set)| self.start(*p, self.rare_limits, set)).collect();
        let sure: Vec<usize> = self.everything().into_iter().filter(|i| kept.iter().all(|(_, set)| set.contains(i))).collect();
        let mods = self.pool(&sure, &[]);
        let pool = self.candidates_with(&mods, self.kept_no_roll(&sure), |f, _| match (like(f), more) {
            (false, _) => 1.0,
            (true, true) => 10.0,
            (true, false) => 0.1,
        });
        self.roll(&pool, &starts, &[(1.0, total)], None).unwrap_or_default()
    }

    fn fossils(&self, choice: &Choice, out: &mut Outcome) -> Result<(), String> {
        let used: Vec<&FossilRecipe> = self.table.recipes().fossils.iter().filter(|f| choice.extras.contains(&f.name) && self.takes(f)).collect();
        if used.is_empty() {
            out.notes.push("Pick up to four fossils for the resonator.".into());
            return Ok(());
        }
        let opulent = used.iter().any(|f| f.text.iter().any(|t| t == "No Tagless modifiers"));
        let lucky = used.iter().any(|f| f.lucky);
        let factor = |f: &ModFamily, t: &ModTier| {
            if opulent && f.tags.iter().all(|t| t == INFLUENCE_TAG) {
                return 0.0;
            }
            let (mut more, mut less) = (0.0, 1.0);
            for fossil in &used {
                let of = || fossil.weights.iter().filter(|(tag, _)| has(&f.tags, tag)).map(|(_, w)| f64::from(*w) / 100.0);
                if of().any(|w| w == 0.0) {
                    return 0.0;
                }
                // At most one positive and one negative multiplier from each fossil, however many of its tags match.
                if let Some(w) = of().find(|w| *w > 1.0) {
                    more += w;
                }
                if let Some(w) = of().find(|w| *w < 1.0) {
                    less *= w;
                }
            }
            let high = if lucky { (1.0 + (f64::from(t.required_level) - 40.0) / 100.0).max(0.0) } else { 1.0 };
            if more > 0.0 { more * less * high } else { less * high }
        };
        let kept = self.kept(true);
        let mods = self.pool(&kept[0].1, &[]);
        let delve = self.table.pool(pools::DELVE, &self.mods, self.mods.item_level, &[]);
        let names = |pick: fn(&FossilRecipe) -> &Vec<String>| -> Vec<&String> { used.iter().flat_map(|f| pick(f)).collect() };
        let (joining, forced) = (names(|f| &f.added), names(|f| &f.forced));
        let of = |f: &ModFamily, list: &[&String]| f.tiers.iter().any(|t| list.iter().any(|id| **id == t.mod_id));
        let mut pool = self.candidates(&mods, factor);
        pool.extend(self.candidates(&delve, |f, t| if of(f, &joining) { factor(f, t) } else { 0.0 }));
        let mut starts: Vec<Start> = kept.iter().map(|(p, set)| self.start(*p, self.rare_limits, set)).collect();
        let mut sure = Vec::new();
        for family in delve.prefixes.iter().chain(&delve.suffixes).filter(|f| of(f, &forced)) {
            let side = side_index(family.affix);
            if starts.iter().any(|s| s.free[side] == 0 || overlap(&s.groups, &family.groups)) {
                return Err("There is no room for the modifier the fossil adds.".into());
            }
            for s in &mut starts {
                s.free[side] -= 1;
                s.count += 1;
                s.groups.extend(family.groups.iter().cloned());
            }
            sure.extend(self.candidates(&delve, |f, _| if std::ptr::eq(f, family) { 1.0 } else { 0.0 }).iter().map(|c| added(c, 1.0)));
        }
        if used.iter().any(|f| f.corrupted_essence) {
            let found: Vec<&ModEntry> =
                self.table.recipes().essences.iter().filter(|e| e.corrupted).filter_map(|e| self.essence_mod(&e.mods)).filter(|m| entry_factor(m, &factor) > 0.0).collect();
            let mut fitted: Vec<&ModEntry> = Vec::new();
            let ways: Vec<Start> = starts
                .iter()
                .flat_map(|s| {
                    let fit: Vec<&&ModEntry> = found.iter().filter(|m| s.free[side_index(m.affix)] > 0 && !overlap(&m.groups, &s.groups)).collect();
                    let each = s.probability / fit.len().max(1) as f64;
                    fit.into_iter()
                        .map(|m| {
                            if !fitted.iter().any(|x| std::ptr::eq(*x, *m)) {
                                fitted.push(*m);
                            }
                            let mut next = Start { probability: each, count: s.count + 1, ..s.clone() };
                            next.free[side_index(m.affix)] -= 1;
                            next.groups.extend(m.groups.iter().cloned());
                            next
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            if ways.is_empty() {
                return Err("No corrupted essence modifier can be added.".into());
            }
            starts = ways;
            let list = fitted.iter().map(|m| Added { chance: None, ..entry_added(m) }).collect();
            out.implicits.push(("One of these corrupted essence modifiers".into(), list));
            out.notes.push("How often each corrupted essence modifier comes is not published; the chances of the others take them as equally likely.".into());
        }
        let total = self.totals(self.rare_limits);
        out.adds = sorted(sure.into_iter().chain(self.roll(&pool, &starts, &total, None).unwrap_or_default()).collect());
        let boosted: Vec<(&&FossilRecipe, &String)> = used.iter().flat_map(|f| f.weights.iter().filter(|(_, w)| *w > 100).map(move |(tag, _)| (f, tag))).collect();
        let together = |f: &ModFamily| boosted.iter().filter(|(_, tag)| has(&f.tags, tag)).map(|(f, _)| f.name.as_str()).collect::<BTreeSet<_>>().len() > 1;
        if pool.iter().any(|c| together(c.family)) {
            out.notes.push("Where two fossils favour the same modifier their bonuses are added up. That is how most players read it; it is not published.".into());
        }
        let torn = |f: &ModFamily| used.iter().any(|u| [true, false].iter().all(|up| u.weights.iter().any(|(tag, w)| (*w > 100) == *up && *w != 0 && *w != 100 && has(&f.tags, tag))));
        if pool.iter().any(|c| torn(c.family)) {
            out.notes.push("Where a fossil favours one type of a modifier and disfavours another, both are taken to count, as Craft of Exile does; it is not published.".into());
        }
        if lucky {
            out.notes.push("The Sanctified Fossil's pull towards high modifiers is what players have measured, not a published number.".into());
        }
        for f in &used {
            match f.name.as_str() {
                "Bloodstained Fossil" => {
                    out.implicits.push(("Corrupted implicits".into(), self.corrupted_implicits()));
                    out.notes.push("The item is corrupted and gains one of the implicits listed.".into());
                }
                "Fractured Fossil" => {
                    if !self.influences.is_empty() || self.synthesised || self.current.iter().any(|c| c.fractured) {
                        return Err("The Fractured Fossil does not work on influenced, synthesised or fractured items.".into());
                    }
                    out.notes.push("A random modifier of the result is fractured.".into());
                }
                "Gilded Fossil" => out.notes.push("Adds an implicit that raises what vendors pay.".into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// The modifier an essence grants on the item's class.
    fn essence_mod(&self, mods: &std::collections::BTreeMap<String, String>) -> Option<&'a ModEntry> {
        let class = self.mods.item_class.as_str();
        // The export leaves these two out; they get what the plain kinds get.
        let like = match class {
            "Rune Dagger" => "Dagger",
            "Warstaff" => "Staff",
            _ => class,
        };
        mods.get(class).or_else(|| mods.get(like)).and_then(|id| self.table.mod_by_id(id))
    }

    fn essences(&self, grade: usize, out: &mut Outcome) {
        if self.rarity == Rarity::Rare && grade < 4 {
            out.blocked = Some(format!("{} essences need a Normal item.", ESSENCE_TIERS[grade]));
            return;
        }
        let kept = self.kept(true).swap_remove(0).1;
        let free = self.free(self.rare_limits, &kept);
        let tier = grade as u32 + 1;
        let fits = self.table.recipes().essences.iter().filter(|e| if e.corrupted { grade > DEAFENING } else { e.level == tier });
        out.essences = fits
            .filter_map(|e| {
                let m = self.essence_mod(&e.mods)?;
                let blocked = if kept.iter().any(|&i| overlap(&self.current[i].groups, &m.groups)) {
                    Some("a fractured modifier is of its kind".to_owned())
                } else {
                    (free[side_index(m.affix)] == 0).then(|| "no free slot".to_owned())
                };
                Some(EssenceMod { name: e.name.clone(), cost: Vec::new(), affix: Some(m.affix), text: m.text.clone(), blocked })
            })
            .collect();
        if out.essences.is_empty() {
            out.blocked = Some(format!("No {} essence works on this kind of item.", ESSENCE_TIERS[grade]));
            return;
        }
        out.essences.sort_by(|a, b| (a.blocked.is_some(), a.affix.map(side_index), &a.name).cmp(&(b.blocked.is_some(), b.affix.map(side_index), &b.name)));
        out.notes.push("The item is reforged as a Rare item with the modifier shown; the others are random, as from a Chaos Orb.".into());
        if let Some(cap) = self.table.recipes().essences.iter().find(|e| !e.corrupted && e.level == tier).and_then(|e| e.level_cap) {
            out.notes.push(format!("The random modifiers roll as if the item were level {cap} at most."));
        }
    }

    fn bench(&self, out: &mut Outcome) {
        let limits = if self.rarity == Rarity::Rare { self.rare_limits } else { self.magic_limits };
        let crafted: Vec<usize> = (0..self.current.len()).filter(|&i| self.traits[i].crafted).collect();
        // Without "up to 3 Crafted Modifiers" a new one takes the place of the old, unless there are
        // several or it is fractured.
        let replaces = !self.multicraft && crafted.len() == 1 && !self.current[crafted[0]].fractured;
        let stays: Vec<usize> = self.everything().into_iter().filter(|i| !replaces || !crafted.contains(i)).collect();
        let free = self.free(limits, &stays);
        let too_many = if self.multicraft { crafted.len() >= 3 } else { !crafted.is_empty() && !replaces };
        // Only the best version the item's level allows: each has cheaper, weaker ones.
        let mut best: Vec<(&ModEntry, &crate::modref::BenchRecipe)> = Vec::new();
        for recipe in self.table.recipes().bench.iter().filter(|r| has(&r.classes, &self.mods.item_class)) {
            let Some(m) = self.table.mod_by_id(&recipe.mod_id).filter(|m| self.item_level.is_none_or(|l| l >= m.required_level)) else { continue };
            let template = text_template(&m.text);
            match best.iter_mut().find(|(b, _)| b.affix == m.affix && b.mod_type == m.mod_type && b.groups == m.groups && text_template(&b.text) == template) {
                Some(b) if (strength(m), m.required_level) > (strength(b.0), b.0.required_level) => *b = (m, recipe),
                Some(_) => {}
                None => best.push((m, recipe)),
            }
        }
        out.essences = best
            .into_iter()
            .map(|(m, recipe)| {
                let blocked = if stays.iter().any(|&i| overlap(&self.current[i].groups, &m.groups)) {
                    Some("the item has one of its kind".to_owned())
                } else if too_many {
                    Some(if self.multicraft { "three crafted modifiers already" } else { "its crafted modifier cannot be replaced" }.to_owned())
                } else {
                    (free[side_index(m.affix)] == 0).then(|| format!("no free {} slot", side_name(m.affix)))
                };
                EssenceMod { name: m.text.lines().collect::<Vec<_>>().join(", "), cost: recipe.cost.clone(), affix: Some(m.affix), text: String::new(), blocked }
            })
            .collect();
        if out.essences.is_empty() {
            out.blocked = Some("The crafting bench has no modifier for this item.".into());
            return;
        }
        out.essences.sort_by_key(|e| (e.blocked.is_some(), e.affix.map(side_index)));
        if replaces {
            out.notes.push("It takes the place of the crafted modifier the item has, for one more Orb of Scouring.".into());
        }
        if self.rarity == Rarity::Normal {
            out.notes.push("The item becomes Magic.".into());
        }
        out.notes.push("The best version for the item's level is shown; many have cheaper, weaker ones. Some recipes must be found first.".into());
    }

    fn eldritch(&self, side: Affix, grade: usize, out: &mut Outcome) -> Result<(), String> {
        let on = |i: usize| self.current[i].affix == Some(side);
        let limits = if self.rarity == Rarity::Rare { self.rare_limits } else { self.magic_limits };
        let what = if side == Affix::Prefix { "prefixes" } else { "suffixes" };
        match grade {
            0 | 1 if self.rarity != Rarity::Rare => return Err("Needs a Rare item.".into()),
            0 => {
                let stays: Vec<usize> = self.everything().into_iter().filter(|&i| !on(i) || self.current[i].fractured).collect();
                let mut start = self.start(1.0, limits, &stays);
                start.free[1 - side_index(side)] = 0;
                let mods = self.pool(&stays, &[]);
                out.adds = self.roll(&self.candidates(&mods, |_, _| 1.0), &[start], &self.totals(limits), None).unwrap_or_default();
                out.notes.push(format!("Only the {what} are reforged. How many come is not published; these chances take the usual 4, 5 or 6 for the whole item, as Craft of Exile does."));
            }
            1 => {
                if self.free(limits, &self.everything())[side_index(side)] == 0 {
                    return Err(format!("There is no free {} slot.", side_name(side)));
                }
                out.adds = self.add_one(limits, Some(side), &[], |_| true);
            }
            _ => {
                if self.rarity == Rarity::Normal {
                    return Err("Needs a Magic or Rare item.".into());
                }
                out.targets = self.removable(true, on);
                if out.targets.is_empty() {
                    return Err(format!("There is no {} it could remove.", side_name(side)));
                }
            }
        }
        out.notes.push(format!("It acts on the {what}, because the {} implicit is the stronger one.", if side == Affix::Prefix { "Searing Exarch" } else { "Eater of Worlds" }));
        Ok(())
    }

    /// The veiled orbs and unveiling. `true` when the item is reforged.
    fn veiled(&self, grade: usize, out: &mut Outcome) -> Result<bool, String> {
        let veils: Vec<usize> = (0..self.current.len()).filter(|&i| self.traits[i].veiled).collect();
        if grade > 1 {
            if veils.is_empty() {
                return Err("The item has no veiled modifier.".into());
            }
            let others = self.groups_of((0..self.current.len()).filter(|i| !veils.contains(i)));
            let beside = [Affix::Prefix, Affix::Suffix].map(|a| if veils.iter().any(|&i| self.current[i].affix.is_none_or(|b| b == a)) { vec![(1.0, others.clone())] } else { Vec::new() });
            self.unveils(beside, out);
            return Ok(false);
        }
        if self.rarity != Rarity::Rare {
            return Err("Needs a Rare item.".into());
        }
        let room = |free: [u32; 2]| [Affix::Prefix, Affix::Suffix].into_iter().filter(|a| free[side_index(*a)] > 0).collect::<Vec<_>>();
        if grade == 0 {
            if !veils.is_empty() {
                return Err("The item already has a veiled modifier.".into());
            }
            out.targets = self.removable(true, |_| true);
            if out.targets.is_empty() {
                return Err("There is no modifier it could remove.".into());
            }
            let mut beside: Beside = Default::default();
            for t in &out.targets {
                let left: Vec<usize> = self.everything().into_iter().filter(|i| *i != t.index).collect();
                let open = room(self.free(self.rare_limits, &left));
                for side in &open {
                    beside[side_index(*side)].push((t.chance / open.len() as f64, self.groups_of(left.iter().copied())));
                }
            }
            self.unveils(beside, out);
            out.notes.insert(0, "One modifier is removed, then a veiled one is added.".into());
            return Ok(false);
        }
        let kept = self.kept(true);
        // Since 3.30.0b a Veiled Chaos Orb can reroll an item whose veiled modifier is not protected.
        if kept.iter().any(|(_, set)| veils.iter().any(|v| set.contains(v))) {
            return Err("The item already has a veiled modifier.".into());
        }
        let mut starts = Vec::new();
        for (p, set) in &kept {
            let start = self.start(*p, self.rare_limits, set);
            let open = room(start.free);
            for side in &open {
                let mut next = Start { probability: *p / open.len() as f64, count: start.count + 1, ..start.clone() };
                next.free[side_index(*side)] -= 1;
                starts.push((side_index(*side), next));
            }
        }
        if starts.is_empty() {
            return Err("There is no room for a veiled modifier.".into());
        }
        let sure: Vec<usize> = self.everything().into_iter().filter(|i| kept.iter().all(|(_, set)| set.contains(i))).collect();
        let mods = self.pool(&sure, &[]);
        let pool = self.candidates_with(&mods, self.kept_no_roll(&sure), |_, _| 1.0);
        let totals = self.totals(self.rare_limits);
        // Unveiling cannot offer what shares a group with another of the new modifiers.
        let hidden = self.hidden();
        let veils = self.candidates_with(&hidden, [false, false], |_, t| self.plain_veil(t));
        let mut beside: Beside = Default::default();
        for (side, start) in &starts {
            let matters: HashSet<&str> = veils.iter().filter(|c| c.side() == *side).flat_map(|c| c.family.groups.iter().map(String::as_str)).collect();
            beside[*side].extend(groups_rolled(&pool, start, &totals, &matters).into_iter().map(|(p, groups)| (start.probability * p, groups)));
        }
        let starts: Vec<Start> = starts.into_iter().map(|(_, start)| start).collect();
        out.adds = self.roll(&pool, &starts, &totals, None).unwrap_or_default();
        self.unveils(beside, out);
        out.notes.insert(0, "One of the modifiers is veiled, a prefix or a suffix with equal chance.".into());
        Ok(true)
    }

    fn groups_of(&self, these: impl Iterator<Item = usize>) -> Vec<String> {
        these.flat_map(|i| self.current[i].groups.iter().cloned()).collect()
    }

    /// What a veil on this item can hide.
    fn hidden(&self) -> BaseMods {
        self.table.pool(pools::UNVEILED, &self.mods, None, &[])
    }

    /// 1 for what a plain veil gives: other names are a Syndicate member's own.
    fn plain_veil(&self, t: &ModTier) -> f64 {
        f64::from(self.is_jewel() || matches!(t.name.as_str(), "Chosen" | "of the Order"))
    }

    /// What a veiled modifier of each side can turn into: the chance that a modifier is among the
    /// three offered.
    fn unveils(&self, beside: Beside, out: &mut Outcome) {
        let mods = self.hidden();
        let pool = self.candidates_with(&mods, [false, false], |_, t| self.plain_veil(t));
        for (affix, ways) in [Affix::Prefix, Affix::Suffix].into_iter().zip(beside) {
            let list: Vec<&Candidate> = pool.iter().filter(|c| c.family.affix == affix).collect();
            let weights: Vec<f64> = list.iter().map(|c| c.weight).collect();
            // Sharing a group is no chain here: one can share a group with each of two others
            // that may well come together.
            let clashes: Vec<Vec<bool>> = (0..list.len()).map(|a| (0..list.len()).map(|b| a == b || overlap(&list[a].family.groups, &list[b].family.groups)).collect()).collect();
            let total: f64 = ways.iter().map(|w| w.0).sum();
            // Many cases leave the same modifiers open.
            let mut cases: BTreeMap<Vec<bool>, f64> = BTreeMap::new();
            for (p, taken) in &ways {
                *cases.entry(list.iter().map(|c| !overlap(&c.family.groups, taken)).collect()).or_default() += p / total;
            }
            let mut chances = vec![0.0; list.len()];
            for (open, p) in &cases {
                offered(&weights, &clashes, open, *p, 3, &mut chances);
            }
            let list = sorted(list.iter().zip(chances).filter(|(_, chance)| *chance > 0.0).map(|(c, chance)| added(c, chance)).collect());
            if !list.is_empty() {
                out.implicits.push((format!("Unveiling a {}", side_name(affix)), list));
            }
        }
        if out.implicits.is_empty() {
            out.notes.push("No modifier is known that a veil on this item could hide.".into());
        } else {
            out.notes.push("Unveiling offers three modifiers to choose from; each percentage is the chance that the modifier is one of the three.".into());
        }
    }

    fn corrupted_implicits(&self) -> Vec<Added> {
        // A cluster jewel takes the implicits of the other jewels.
        let domain = if self.mods.domain == "affliction_jewel" { "jewel" } else { &self.mods.domain };
        shares(&self.table.pool(&pools::corrupted(domain), &self.mods, self.item_level, &[]))
    }

    fn vaal(&self, out: &mut Outcome) {
        let quarter = Some(0.25);
        let implicit = || ("Gains a corrupted implicit".to_owned(), quarter);
        out.results = match self.mods.domain.as_str() {
            "item" => vec![
                ("Nothing but the corruption".into(), quarter),
                ("A corrupted implicit replaces an implicit".into(), quarter),
                ("Becomes Rare with six new modifiers; sockets and links are rerolled".into(), quarter),
                ("A white socket becomes coloured, if there is one".into(), quarter),
            ],
            "jewel" if matches!(self.mods.base.as_str(), "Cobalt Jewel" | "Crimson Jewel" | "Viridian Jewel") => vec![
                ("Nothing but the corruption".into(), quarter),
                implicit(),
                ("Becomes Rare with new modifiers".into(), quarter),
                ("Becomes a unique jewel that only corruption makes".into(), quarter),
            ],
            "jewel" | "abyss_jewel" | "affliction_jewel" => vec![("Nothing but the corruption".into(), Some(0.5)), implicit(), ("Becomes Rare with new modifiers".into(), quarter)],
            "area" => vec![
                ("Nothing but the corruption".into(), quarter),
                implicit(),
                ("Becomes Rare with new modifiers, and below tier 16 half the time a tier higher".into(), quarter),
                ("Gains two random modifiers".into(), quarter),
            ],
            "flask" => vec![("Quality goes up or down by up to 10".into(), None)],
            _ => vec![("What it does to this kind of item is not known.".into(), None)],
        };
        let list = self.corrupted_implicits();
        if !list.is_empty() {
            out.implicits.push(("Corrupted implicits".into(), list));
            out.notes.push("The four outcomes are equally likely as far as players can tell; it is not published. The implicits' percentages hold once it gives an implicit.".into());
        }
        out.notes.push("The item is corrupted either way and can hardly be changed any more.".into());
        if self.metamod() && self.is_equipment() {
            out.notes.push("“Cannot be changed” and “cannot roll” modifiers are heeded if it turns the item Rare.".into());
        }
    }
}

/// Draws from what is `open` until `draws` are drawn, each ruling out what it clashes with, and adds
/// up how often each comes.
fn offered(weights: &[f64], clashes: &[Vec<bool>], open: &[bool], probability: f64, draws: u32, out: &mut [f64]) {
    let total: f64 = weights.iter().zip(open).filter(|(_, open)| **open).map(|(w, _)| w).sum();
    for i in (0..weights.len()).filter(|&i| open[i]) {
        let p = probability * weights[i] / total;
        out[i] += p;
        if draws > 1 {
            let left: Vec<bool> = open.iter().zip(&clashes[i]).map(|(open, clash)| *open && !clash).collect();
            offered(weights, clashes, &left, p, draws - 1, out);
        }
    }
}

/// The groups the modifiers of a reforge take, as far as they are in `matters`, each case with its
/// probability and the groups taken from the start. The draws are followed one by one, case by
/// case; a modifier of no such group only counts for the place it takes, and each one drawn lessens
/// the weight of those left on its side by what they weigh on average.
fn groups_rolled(pool: &[Candidate], start: &Start, totals: &[(f64, u32)], matters: &HashSet<&str>) -> Vec<(f64, Vec<String>)> {
    // Those that cannot be told apart by what they rule out: side, groups, weight.
    let mut kinds: Vec<(usize, Vec<&str>, f64)> = Vec::new();
    // The others of each side: their weight, and what one that is drawn weighs.
    let mut rest = [(0.0f64, 0.0f64); 2];
    for c in pool.iter().filter(|c| start.free[c.side()] > 0 && !overlap(&c.family.groups, &start.groups)) {
        let mut groups: Vec<&str> = c.family.groups.iter().map(String::as_str).filter(|g| matters.contains(g)).collect();
        groups.sort_unstable();
        if groups.is_empty() {
            rest[c.side()].0 += c.weight;
            rest[c.side()].1 += c.weight * c.weight;
        } else if let Some(kind) = kinds.iter_mut().find(|k| k.0 == c.side() && k.1 == groups) {
            kind.2 += c.weight;
        } else {
            kinds.push((c.side(), groups, c.weight));
        }
    }
    let rest = rest.map(|(sum, squares)| (sum, if sum > 0.0 { squares / sum } else { 0.0 }));
    let most = totals.iter().map(|t| t.1).max().unwrap_or(0);
    // The kinds drawn, in order of their numbers, and how many others on each side.
    let mut states: BTreeMap<(Vec<u16>, [u32; 2]), f64> = BTreeMap::from([((Vec::new(), [0, 0]), 1.0)]);
    let mut ends: BTreeMap<Vec<u16>, f64> = BTreeMap::new();
    for count in start.count..=most.max(start.count) {
        let stops: f64 = totals.iter().filter(|t| t.1 == count || (t.1 < count && count == start.count)).map(|t| t.0).sum();
        for ((drawn, _), p) in states.iter().filter(|_| stops > 0.0) {
            *ends.entry(drawn.clone()).or_default() += stops * p;
        }
        let mut next: BTreeMap<(Vec<u16>, [u32; 2]), f64> = BTreeMap::new();
        for ((drawn, others), p) in states {
            let mut left = [start.free[0].saturating_sub(others[0]), start.free[1].saturating_sub(others[1])];
            for &k in &drawn {
                left[kinds[k as usize].0] = left[kinds[k as usize].0].saturating_sub(1);
            }
            let plain = [0, 1].map(|side| if left[side] > 0 { (rest[side].0 - f64::from(others[side]) * rest[side].1).max(0.0) } else { 0.0 });
            let free = |k: &usize| {
                let (side, groups, _) = &kinds[*k];
                left[*side] > 0 && drawn.iter().all(|&d| !kinds[d as usize].1.iter().any(|g| groups.contains(g)))
            };
            let open: Vec<usize> = (0..kinds.len()).filter(free).collect();
            let total: f64 = plain.iter().sum::<f64>() + open.iter().map(|&k| kinds[k].2).sum::<f64>();
            if total <= 0.0 {
                *next.entry((drawn, others)).or_default() += p;
                continue;
            }
            for side in (0..2).filter(|&side| plain[side] > 0.0) {
                let mut others = others;
                others[side] += 1;
                *next.entry((drawn.clone(), others)).or_default() += p * plain[side] / total;
            }
            for k in open {
                let mut drawn = drawn.clone();
                drawn.insert(drawn.partition_point(|&d| (d as usize) < k), k as u16);
                *next.entry((drawn, others)).or_default() += p * kinds[k].2 / total;
            }
        }
        states = next;
    }
    let groups = |drawn: Vec<u16>| start.groups.iter().cloned().chain(drawn.iter().flat_map(|&k| kinds[k as usize].1.iter().map(|g| (*g).to_owned()))).collect();
    ends.into_iter().map(|(drawn, p)| (p, groups(drawn))).collect()
}

fn swap_cost(label: &str) -> &'static str {
    match label {
        "Fire" => "15000 Wild Crystallised Lifeforce",
        "Cold" | "Physical" => "15000 Vivid Crystallised Lifeforce",
        "Lightning" => "15000 Primal Crystallised Lifeforce",
        "Life" | "Attack" => "17500 Wild Crystallised Lifeforce",
        "Defence" | "Caster" => "17500 Primal Crystallised Lifeforce",
        "Chaos" => "17500 Vivid Crystallised Lifeforce",
        "Speed" => "20000 Vivid Crystallised Lifeforce",
        _ => "20000 Primal Crystallised Lifeforce",
    }
}

fn strength(m: &ModEntry) -> u64 {
    m.stats.iter().map(|s| s.max.abs() as u64).sum()
}

/// A fossil's factor for a modifier that is no family of the item's pool.
fn entry_factor(m: &ModEntry, factor: &impl Fn(&ModFamily, &ModTier) -> f64) -> f64 {
    let family = entry_family(m);
    factor(&family, &family.tiers[0])
}

fn entry_family(m: &ModEntry) -> ModFamily {
    let tier = ModTier {
        mod_id: m.id.clone(),
        name: m.name.clone(),
        tier: 1,
        rank: 1,
        required_level: m.required_level,
        text: m.text.clone(),
        stats: m.stats.clone(),
        weight: 1,
        allowed: true,
        guards: Vec::new(),
    };
    ModFamily {
        affix: m.affix,
        groups: m.groups.clone(),
        mod_type: m.mod_type.clone(),
        template: String::new(),
        other_wordings: Vec::new(),
        tags: m.tags.clone(),
        adds: m.adds.clone(),
        tiers: vec![tier],
        present: false,
        present_tier: None,
        present_between: None,
    }
}

fn entry_added(m: &ModEntry) -> Added {
    Added { affix: m.affix, text: m.text.clone(), chance: None, tiers: Vec::new(), desecrated: false, lord: None, rival: None }
}

fn added(c: &Candidate, chance: f64) -> Added {
    let tiers: Vec<AddedTier> =
        c.tiers.iter().map(|(t, w)| AddedTier { tier: t.tier, level: t.required_level, text: t.text.clone(), chance: Some(chance * w / c.weight) }).collect();
    Added { affix: c.family.affix, text: tiers.first().map(|t| t.text.clone()).unwrap_or_default(), chance: Some(chance), tiers, desecrated: false, lord: None, rival: None }
}

fn sorted(mut list: Vec<Added>) -> Vec<Added> {
    list.sort_by(|a, b| side_index(a.affix).cmp(&side_index(b.affix)).then(b.chance.unwrap_or(-1.0).total_cmp(&a.chance.unwrap_or(-1.0))));
    list
}

/// Implicits of which one comes, each with its share of the weight.
fn shares(mods: &BaseMods) -> Vec<Added> {
    let weight = |f: &ModFamily| f.allowed_weight() as f64;
    let total: f64 = mods.prefixes.iter().map(weight).sum();
    let list = mods.prefixes.iter().filter(|f| weight(f) > 0.0).map(|family| {
        let tiers = family.tiers.iter().filter(|t| t.allowed).map(|t| (t, f64::from(t.weight))).collect();
        added(&Candidate { family, tiers, weight: weight(family) }, weight(family) / total)
    });
    sorted(list.collect())
}

/// Something that may be drawn: on a side, and one of a unit of which only one can be had.
#[derive(Debug, Clone, Copy)]
struct Draw {
    side: usize,
    unit: usize,
    weight: f64,
}

/// Most slots a side can have, and one for the count of none.
const MOST: usize = 7;
/// Something for each number of prefixes and suffixes taken.
type Taken = [[f64; MOST]; MOST];

/// What has become of a unit at some time, each for the two sides: prefix, suffix.
#[derive(Clone, Copy, Default)]
struct Arrival {
    /// Chance to have arrived on a side, while neither is full.
    on: [f64; 2],
    /// The same when the other side is full, where it may have been turned away.
    beside_full: [f64; 2],
    /// Chance to have arrived on neither, while neither is full, and when the other side is.
    none: f64,
    none_beside_full: [f64; 2],
}

impl Arrival {
    /// The chances to be on a side when these sides are full.
    fn on(&self, full: [bool; 2]) -> [f64; 2] {
        match full {
            [false, false] => self.on,
            [true, false] => [0.0, self.beside_full[1]],
            [false, true] => [self.beside_full[0], 0.0],
            [true, true] => [0.0, 0.0],
        }
    }
}

/// The chance of each to be drawn when `counts` (probability, number) says how many are, each draw
/// by weight among what is left, a full side out of the running.
///
/// Drawing by weight without putting back is the same as letting every unit arrive at a random
/// time, at a rate equal to its weight, and taking them in that order. At a given time the units
/// have arrived independently of each other, so how many slots are taken follows from going over
/// the units once, and the chance of one of them is the integral over the time it arrives.
///
/// A unit with members on both sides is turned away where one is full and can still come on the
/// other. The units of one side go first, so it is known for how long a side has been full, which
/// is exact for one such unit and very close for several.
fn rolled(draws: &[Draw], free: [u32; 2], counts: &[(f64, u32)]) -> Vec<f64> {
    let caps = free.map(|f| (f as usize).min(MOST - 1));
    let mut ids: Vec<usize> = draws.iter().map(|d| d.unit).collect();
    ids.sort_unstable();
    ids.dedup();
    let both = |id: &usize| (0..2).all(|side| draws.iter().any(|d| d.unit == *id && d.side == side && d.weight > 0.0));
    let (last, mut ids): (Vec<usize>, Vec<usize>) = ids.into_iter().partition(both);
    let single = ids.len();
    ids.extend(last);
    let place: Vec<usize> = draws.iter().map(|d| ids.iter().position(|id| *id == d.unit).unwrap_or(0)).collect();
    let n = ids.len();
    let mut weight = vec![[0.0f64; 2]; n];
    for (d, &u) in draws.iter().zip(&place) {
        weight[u][d.side] += d.weight;
    }
    let sum = |w: &[f64; 2]| w[0] + w[1];
    let total: f64 = weight.iter().map(sum).sum();
    let least = weight.iter().flatten().copied().filter(|w| *w > 0.0).fold(f64::INFINITY, f64::min);
    let most = counts.iter().filter(|c| c.0 > 0.0).map(|c| c.1).max().unwrap_or(0);
    if draws.is_empty() || most == 0 || total <= 0.0 {
        return vec![0.0; draws.len()];
    }
    // With these many taken, the chance that one more of a side still has a place.
    let mut place_left = [[[0.0f64; MOST]; MOST]; 2];
    for i in 0..=caps[0] {
        for j in 0..=caps[1] {
            let open: f64 = counts.iter().filter(|c| i + j < c.1 as usize).map(|c| c.0).sum();
            place_left[0][i][j] = if i < caps[0] { open } else { 0.0 };
            place_left[1][i][j] = if j < caps[1] { open } else { 0.0 };
        }
    }
    // The distribution after one more unit.
    let after = |from: &Taken, unit: &Arrival| {
        let mut to = [[0.0; MOST]; MOST];
        for i in 0..=caps[0] {
            for j in 0..=caps[1] {
                let on = unit.on([i == caps[0], j == caps[1]]);
                to[i][j] += from[i][j] * (1.0 - on[0] - on[1]);
                to[(i + 1).min(caps[0])][j] += from[i][j] * on[0];
                to[i][(j + 1).min(caps[1])] += from[i][j] * on[1];
            }
        }
        to
    };
    // And the other way round: what a value known after the unit is worth before it.
    let before = |of: &Taken, unit: &Arrival| {
        let mut to = [[0.0; MOST]; MOST];
        for i in 0..=caps[0] {
            for j in 0..=caps[1] {
                let on = unit.on([i == caps[0], j == caps[1]]);
                to[i][j] = of[i][j] * (1.0 - on[0] - on[1]) + of[(i + 1).min(caps[0])][j] * on[0] + of[i][(j + 1).min(caps[1])] * on[1];
            }
        }
        to
    };
    let mut share = vec![[0.0f64; 2]; n];
    let mut arrived = vec![Arrival::default(); n];
    let mut taken = vec![[[0.0f64; MOST]; MOST]; n + 1];
    taken[0][0][0] = 1.0;
    let mut worth = vec![place_left; n + 1];
    // For the units of both sides: the chance to have been turned away by a side, and that to have
    // come on the other after it.
    let (mut turned, mut came) = (vec![[0.0f64; 2]; n], vec![[0.0f64; 2]; n]);
    let (mut earlier, mut was_full) = (0.0, [0.0f64; 2]);
    // Evenly spaced in the logarithm of time, which suits weights of any size.
    const STEP: f64 = 0.3;
    let (from, to) = ((1e-6 / total).ln(), (30.0 / least).ln());
    for step in 0..=((to - from) / STEP).ceil() as usize {
        let time = (from + step as f64 * STEP).exp();
        let gone = |w: f64| (-w * earlier).exp() - (-w * time).exp();
        for u in 0..single {
            let w = sum(&weight[u]);
            let on = weight[u].map(|side| -(-w * time).exp_m1() * side / w);
            let none = (-w * time).exp();
            arrived[u] = Arrival { on, beside_full: on, none, none_beside_full: [none; 2] };
            taken[u + 1] = after(&taken[u], &arrived[u]);
        }
        let singles = &taken[single];
        let full = [singles[caps[0]].iter().sum::<f64>(), singles.iter().map(|row| row[caps[1]]).sum()];
        for u in single..n {
            let w = sum(&weight[u]);
            let none = (-w * time).exp();
            let on = weight[u].map(|side| -(-w * time).exp_m1() * side / w);
            let mut now = Arrival { on, beside_full: on, none, none_beside_full: [none; 2] };
            for side in 0..2 {
                let other = 1 - side;
                let before = turned[u][other];
                turned[u][other] += gone(weight[u][other]) * (was_full[other] + full[other]) / 2.0;
                came[u][side] += gone(weight[u][side]) * (before + turned[u][other]) / 2.0;
                if full[other] > 0.0 {
                    let alone = (-weight[u][side] * time).exp();
                    now.beside_full[side] = (on[side] + came[u][side] / full[other]).min(1.0 - alone);
                    now.none_beside_full[side] = (none + alone * turned[u][other] / full[other]).min(alone);
                }
            }
            arrived[u] = now;
            taken[u + 1] = after(&taken[u], &arrived[u]);
        }
        (earlier, was_full) = (time, full);
        for u in (0..n).rev() {
            worth[u] = [before(&worth[u + 1][0], &arrived[u]), before(&worth[u + 1][1], &arrived[u])];
        }
        for u in 0..n {
            for side in (0..2).filter(|s| weight[u][*s] > 0.0) {
                for i in 0..=caps[0] {
                    for j in 0..=caps[1] {
                        let beside_full = [j == caps[1], i == caps[0]][side];
                        let none = if beside_full { arrived[u].none_beside_full[side] } else { arrived[u].none };
                        share[u][side] += taken[u][i][j] * worth[u + 1][side][i][j] * none * time * STEP;
                    }
                }
            }
        }
    }
    draws.iter().zip(&place).map(|(d, &u)| (d.weight * share[u][d.side]).min(1.0)).collect()
}

/// The item's prefixes and suffixes, each with what the modifier table knows about it.
fn current_mods(table: &ModTable, mods: &mut BaseMods, item: &ParsedItem) -> (Vec<Current>, Vec<Trait>) {
    let (mut out, mut traits): (Vec<Current>, Vec<Trait>) = Default::default();
    let mut found = item_mods(item);
    let veiled = |text: &str| text.starts_with("Veiled ") || text == "Veiled";
    found.retain(|(m, _)| !veiled(&m.text));
    let lines: Vec<ItemModLine> = found.iter().map(|(_, l)| l.clone()).collect();
    let hits = mods.mark_existing(&lines);
    let mut elsewhere = Elsewhere { table, by_text: HashMap::new() };
    let mut seen: Vec<(Affix, usize)> = Vec::new();
    let mut skip_until = 0usize;
    for (i, (first, line)) in found.iter().enumerate() {
        if i < skip_until {
            continue;
        }
        let crafted = first.kind == ModKind::Crafted;
        let mut line = line.clone();
        let mut entry = None;
        // The lines of a hybrid one, again. Try the joined text first: one of its lines can read
        // as another modifier of its own. Where all of them do, they are taken for ordinary ones:
        // life next to mana is far more often two prefixes than one that was veiled.
        if first.info.is_none() && line.affix.is_none() {
            for k in (2..=3).rev() {
                if i + k > found.len() || !found[i..i + k].iter().all(|(m, l)| m.kind == first.kind && l.affix.is_none()) {
                    continue;
                }
                if !crafted && hits[i..i + k].iter().all(Option::is_some) {
                    continue;
                }
                let both = ItemModLine { text: found[i..i + k].iter().map(|(_, l)| l.text.as_str()).collect::<Vec<_>>().join("\n"), ..line.clone() };
                if let Some(e) = elsewhere.find(crafted, &both) {
                    entry = Some(e);
                    line = both;
                    skip_until = i + k;
                    break;
                }
            }
        }
        if entry.is_none() && (crafted || hits[i].is_none()) {
            entry = elsewhere.find(crafted, &line);
        }
        let hit = hits[i].filter(|_| entry.is_none());
        // Without annotations the lines of a hybrid modifier come apart; they are one modifier.
        if let Some(h) = hit.filter(|_| line.affix.is_none())
            && let Some(at) = seen.iter().position(|s| *s == (h.affix, h.family))
        {
            out[at].text.push('\n');
            out[at].text.push_str(&line.text);
            continue;
        }
        let family = hit.map(|h| &mods.families(h.affix)[h.family]);
        seen.push(hit.map_or((Affix::Prefix, usize::MAX), |h| (h.affix, h.family)));
        let tags = family.map(|f| f.tags.clone()).or(entry.map(|e| e.tags.clone())).unwrap_or_default();
        let elevated = line.name.as_deref().is_some_and(|n| n.contains("Elevated"));
        traits.push(Trait {
            crafted,
            veiled: false,
            influence: elevated || has(&tags, INFLUENCE_TAG),
            adds: family.map(|f| f.adds.clone()).or(entry.map(|e| e.adds.clone())).unwrap_or_default(),
        });
        out.push(Current {
            affix: line.affix.or(hit.map(|h| h.affix)).or(entry.map(|e| e.affix)),
            text: line.text.clone(),
            level: hit.and_then(|h| h.tier).zip(family).map(|(t, f)| f.tiers[t].required_level),
            groups: family.map(|f| f.groups.clone()).or(entry.map(|e| e.groups.clone())).unwrap_or_default(),
            tags,
            fractured: first.kind == ModKind::Fractured,
            desecrated: false,
        });
    }
    for m in item.modifiers.iter().filter(|m| m.kind != ModKind::Implicit && veiled(&m.text)) {
        let affix = m.info.as_ref().and_then(|i| i.affix).or(if m.text.contains("Prefix") {
            Some(Affix::Prefix)
        } else if m.text.contains("Suffix") {
            Some(Affix::Suffix)
        } else {
            None
        });
        traits.push(Trait { veiled: true, ..Trait::default() });
        out.push(Current { affix, text: m.text.clone(), level: None, groups: Vec::new(), tags: Vec::new(), fractured: false, desecrated: false });
    }
    (out, traits)
}

/// Looks for modifiers that do not roll by themselves: bench crafts on the one hand, what comes
/// from veils, essences and fossils on the other.
struct Elsewhere<'a> {
    table: &'a ModTable,
    by_text: HashMap<(bool, String), Vec<&'a ModEntry>>,
}

impl<'a> Elsewhere<'a> {
    fn find(&mut self, crafted: bool, line: &ItemModLine) -> Option<&'a ModEntry> {
        if !self.by_text.keys().any(|(c, _)| *c == crafted) {
            let wanted = |m: &&ModEntry| if crafted { m.domain == pools::CRAFTED } else { matches!(m.domain.as_str(), pools::UNVEILED | pools::ESSENCE | pools::DELVE) };
            for m in self.table.mods().iter().filter(wanted) {
                self.by_text.entry((crafted, text_template(&m.text))).or_default().push(m);
            }
        }
        let list = self.by_text.get(&(crafted, text_template(&line.text)))?;
        let fits = || list.iter().filter(|m| line.affix.is_none_or(|a| a == m.affix));
        fits().find(|m| line.name.as_deref() == Some(m.name.as_str())).or_else(|| fits().next()).copied()
    }
}

#[cfg(test)]
#[path = "poe1_tests.rs"]
mod tests;
