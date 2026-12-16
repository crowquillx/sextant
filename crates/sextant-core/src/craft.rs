//! "What can this currency do to this item?" for Path of Exile 2.
//!
//! [`Bench::new`] reads an item against the modifier table: which prefixes and suffixes it has,
//! how many it may have, what else can roll on it. [`Bench::outcome`] then answers for one
//! [`Choice`] of currency, grade and omens: what it may add with which odds, what it may take
//! away, or why it cannot be used at all.
//!
//! The rules are the ones the currencies' own descriptions state. Two need saying:
//!
//! * A minimum modifier level (Greater and Perfect orbs, Ancient bones) drops the lower tiers of a
//!   modifier, never the modifier, and the currency does not work on items below that level. The
//!   game says so under "Minimum Modifier Level"; that of a modifier with no tier high enough it
//!   is the best one that stays is how players read it.
//! * A new modifier is drawn from the prefixes and suffixes together, by weight, among those with
//!   a free slot whose group is not on the item yet.
//!
//! The game does not publish its weights; those in [`data`] are what players have measured. Where
//! there are none, odds are left out instead of guessed, and where too much of what can come up has
//! none, all of them are.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item::{Affix, ModKind, ParsedItem, Rarity};
use crate::modref::{BaseMods, ExistingMod, ModEntry, ModFamily, ModTable, item_mods, pools, text_template};

pub mod data;
pub mod poe1;

use data::{Coverage, Source};

/// A kind of crafting currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Orb {
    Transmutation,
    Augmentation,
    Regal,
    Alchemy,
    Exalted,
    Chaos,
    Annulment,
    Fracturing,
    Essence,
    /// An abyssal bone: which one depends on the item.
    Bone,
    /// Turns one resistance into another.
    Flux,
    Divine,
    Chance,
    /// The Vaal Orb, or what does its work where it does not: see [`Bench::grades`].
    Vaal,
}

impl Orb {
    /// Every kind, in the order a craft usually uses them.
    pub const ALL: [Orb; 14] = [
        Orb::Transmutation,
        Orb::Augmentation,
        Orb::Regal,
        Orb::Alchemy,
        Orb::Exalted,
        Orb::Chaos,
        Orb::Annulment,
        Orb::Fracturing,
        Orb::Essence,
        Orb::Bone,
        Orb::Flux,
        Orb::Divine,
        Orb::Chance,
        Orb::Vaal,
    ];

    /// Short label.
    pub fn label(self) -> &'static str {
        match self {
            Orb::Transmutation => "Transmute",
            Orb::Augmentation => "Augment",
            Orb::Regal => "Regal",
            Orb::Alchemy => "Alchemy",
            Orb::Exalted => "Exalt",
            Orb::Chaos => "Chaos",
            Orb::Annulment => "Annul",
            Orb::Fracturing => "Fracture",
            Orb::Essence => "Essence",
            Orb::Bone => "Bone",
            Orb::Flux => "Flux",
            Orb::Divine => "Divine",
            Orb::Chance => "Chance",
            Orb::Vaal => "Vaal",
        }
    }

    /// The omens that change what it does. Those that only matter on some items come last, so that
    /// [`Bench::omens`] can leave them out.
    pub fn omens(self) -> &'static [Omen] {
        match self {
            Orb::Regal => &[Omen::Sinistral, Omen::Dextral, Omen::Homogenising],
            Orb::Alchemy => &[Omen::Sinistral, Omen::Dextral],
            Orb::Exalted => &[Omen::Sinistral, Omen::Dextral, Omen::Greater, Omen::Homogenising, Omen::Catalysing],
            Orb::Chaos => &[Omen::Sinistral, Omen::Dextral, Omen::Whittling],
            Orb::Annulment => &[Omen::Sinistral, Omen::Dextral, Omen::Greater, Omen::Light],
            Orb::Essence => &[Omen::Sinistral, Omen::Dextral],
            Orb::Bone => &[Omen::Sinistral, Omen::Dextral, Omen::Sovereign, Omen::Liege, Omen::Blackblooded],
            Orb::Divine => &[Omen::Sanctification, Omen::Blessed],
            Orb::Chance => &[Omen::Chance, Omen::Ancients],
            _ => &[],
        }
    }
}

/// An omen, by what it does; its full name depends on the currency it is for ([`Omen::name`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Omen {
    /// Prefixes only.
    Sinistral,
    /// Suffixes only.
    Dextral,
    /// Twice.
    Greater,
    /// A modifier of a type the item already has.
    Homogenising,
    /// Removes the lowest level modifier.
    Whittling,
    /// Removes only desecrated modifiers.
    Light,
    /// Guarantees an Ulaman modifier.
    Sovereign,
    /// Guarantees an Amanamu modifier.
    Liege,
    /// Guarantees a Kurgal modifier.
    Blackblooded,
    /// Uses up catalyst quality to make modifiers of its type likelier.
    Catalysing,
    /// Sanctifies the item.
    Sanctification,
    /// Implicit modifiers only.
    Blessed,
    /// The item is not destroyed.
    Chance,
    /// Always a unique, of any base of the item's class.
    Ancients,
}

impl Omen {
    /// The omen's name in game, with a currency.
    pub fn name(self, orb: Orb) -> String {
        let first = match self {
            Omen::Whittling => return "Omen of Whittling".into(),
            Omen::Light => return "Omen of Light".into(),
            Omen::Sovereign => return "Omen of the Sovereign".into(),
            Omen::Liege => return "Omen of the Liege".into(),
            Omen::Blackblooded => return "Omen of the Blackblooded".into(),
            Omen::Sinistral => "Sinistral",
            Omen::Dextral => "Dextral",
            Omen::Greater => "Greater",
            Omen::Homogenising => "Homogenising",
            Omen::Catalysing => "Catalysing",
            Omen::Sanctification => return "Omen of Sanctification".into(),
            Omen::Blessed => return "Omen of the Blessed".into(),
            Omen::Chance => return "Omen of Chance".into(),
            Omen::Ancients => return "Omen of the Ancients".into(),
        };
        let deed = match orb {
            Orb::Regal => "Coronation",
            Orb::Alchemy => "Alchemy",
            Orb::Chaos => "Erasure",
            Orb::Annulment => "Annulment",
            Orb::Essence => "Crystallisation",
            Orb::Bone => "Necromancy",
            _ => "Exaltation",
        };
        format!("Omen of {first} {deed}")
    }

    /// What it does, in a word or two.
    pub fn label(self, orb: Orb) -> &'static str {
        match self {
            Omen::Sinistral if orb == Orb::Alchemy => "Most prefixes",
            Omen::Dextral if orb == Orb::Alchemy => "Most suffixes",
            Omen::Sinistral if matches!(orb, Orb::Chaos | Orb::Annulment | Orb::Essence) => "Removes prefix",
            Omen::Dextral if matches!(orb, Orb::Chaos | Orb::Annulment | Orb::Essence) => "Removes suffix",
            Omen::Sinistral => "Prefix only",
            Omen::Dextral => "Suffix only",
            Omen::Greater => "Two at once",
            Omen::Homogenising => "Same type",
            Omen::Whittling => "Lowest level",
            Omen::Light => "Desecrated only",
            Omen::Sovereign => "Ulaman",
            Omen::Liege => "Amanamu",
            Omen::Blackblooded => "Kurgal",
            Omen::Catalysing => "Catalyst's type",
            Omen::Sanctification => "Sanctify",
            Omen::Blessed => "Implicits only",
            Omen::Chance => "Never destroyed",
            Omen::Ancients => "Always unique",
        }
    }

    /// Whether the two ask for opposite things, so choosing one drops the other.
    fn excludes(self, other: Omen) -> bool {
        let group = |o: Omen| match o {
            Omen::Sinistral | Omen::Dextral => 1,
            Omen::Sovereign | Omen::Liege | Omen::Blackblooded => 2,
            Omen::Sanctification | Omen::Blessed => 3,
            Omen::Chance | Omen::Ancients => 4,
            _ => 0,
        };
        self != other && group(self) != 0 && group(self) == group(other)
    }

    fn lord(self) -> Option<Lord> {
        match self {
            Omen::Sovereign => Some(Lord::Ulaman),
            Omen::Liege => Some(Lord::Amanamu),
            Omen::Blackblooded => Some(Lord::Kurgal),
            _ => None,
        }
    }
}

/// The Abyssal lord a desecrated modifier belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lord {
    Ulaman,
    Amanamu,
    Kurgal,
}

impl Lord {
    const ALL: [Lord; 3] = [Lord::Ulaman, Lord::Amanamu, Lord::Kurgal];

    /// Name as the game writes it.
    pub fn label(self) -> &'static str {
        match self {
            Lord::Ulaman => "Ulaman",
            Lord::Amanamu => "Amanamu",
            Lord::Kurgal => "Kurgal",
        }
    }

    /// Whose a desecrated modifier is by its name (`Amanamu's`, `of Amanamu`), and the other lord
    /// the game's data ties it to where the two disagree: a dozen mace modifiers among others are
    /// tagged as Ulaman's and named after Amanamu or Kurgal.
    fn of(m: &ModEntry) -> Option<(Lord, Option<Lord>)> {
        let named = Lord::ALL.into_iter().find(|l| m.name.contains(l.label()));
        let tagged = m.spawn_weights.iter().find_map(|(tag, _)| {
            let of = tag.strip_suffix("_mod")?;
            Lord::ALL.into_iter().find(|l| l.label().eq_ignore_ascii_case(of))
        });
        let lord = named.or(tagged)?;
        Some((lord, tagged.filter(|t| *t != lord)))
    }
}

/// One version of a currency: the plain, Greater or Perfect orb, or a bone's three ages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grade {
    /// `Greater`.
    pub label: &'static str,
    /// The item's full name, `Greater Exalted Orb`.
    pub name: String,
    /// Its minimum modifier level, 0 for none.
    pub min_level: u32,
    /// The highest item level it works on.
    pub max_item_level: Option<u32>,
}

/// What the user picked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub orb: Orb,
    /// Index into [`Bench::grades`]; one past the end means the last.
    pub grade: usize,
    pub omens: BTreeSet<Omen>,
}

impl Choice {
    /// The plain currency without omens.
    pub fn new(orb: Orb) -> Self {
        Self { orb, grade: 0, omens: BTreeSet::new() }
    }

    /// Turns an omen on (dropping those it contradicts) or off.
    pub fn toggle(&mut self, omen: Omen) {
        if !self.omens.remove(&omen) {
            self.omens.retain(|o| !omen.excludes(*o));
            self.omens.insert(omen);
        }
    }

    fn has(&self, omen: Omen) -> bool {
        self.omens.contains(&omen) && self.orb.omens().contains(&omen)
    }

    /// The side a Sinistral or Dextral omen restricts it to.
    fn side(&self) -> Option<Affix> {
        match (self.has(Omen::Sinistral), self.has(Omen::Dextral)) {
            (true, _) => Some(Affix::Prefix),
            (_, true) => Some(Affix::Suffix),
            _ => None,
        }
    }
}

/// A prefix or suffix the item has.
#[derive(Debug, Clone, PartialEq)]
pub struct Current {
    /// `None` when neither the copied text nor the modifier table could tell.
    pub affix: Option<Affix>,
    pub text: String,
    /// Modifier level, when its tier was recognised.
    pub level: Option<u32>,
    pub groups: Vec<String>,
    /// What it is about, as the game tells it (`life`, `attack`).
    pub tags: Vec<String>,
    pub fractured: bool,
    pub desecrated: bool,
}

/// One tier that can come up.
#[derive(Debug, Clone, PartialEq)]
pub struct AddedTier {
    pub tier: u32,
    pub level: u32,
    pub text: String,
    /// Chance of exactly this tier, 0 to 1.
    pub chance: Option<f64>,
}

/// A modifier a currency can add.
#[derive(Debug, Clone, PartialEq)]
pub struct Added {
    pub affix: Affix,
    /// Text of the best tier that can come up.
    pub text: String,
    /// Chance that it ends up on the item, 0 to 1; `None` where its weight is not known.
    pub chance: Option<f64>,
    /// Tiers that can come up, best first.
    pub tiers: Vec<AddedTier>,
    /// Comes only from desecration.
    pub desecrated: bool,
    /// Whose it is by its name.
    pub lord: Option<Lord>,
    /// Another lord the game's data gives it to, which leaves open whose omen brings it.
    pub rival: Option<Lord>,
}

/// A modifier of the item a currency acts on.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// Index into [`Bench::current`].
    pub index: usize,
    /// Chance that it is the one, 0 to 1.
    pub chance: f64,
}

/// Something that adds one known modifier to the item: an essence, a bench craft.
#[derive(Debug, Clone, PartialEq)]
pub struct EssenceMod {
    pub name: String,
    /// Currency names and amounts, where using it costs more than itself.
    pub cost: Vec<(String, u32)>,
    /// `None` when it may be either, or is not known.
    pub affix: Option<Affix>,
    pub text: String,
    /// Why it cannot be used on the item as it is.
    pub blocked: Option<String>,
}

/// What a currency does to the item.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outcome {
    /// Why it cannot be used; everything else is empty then.
    pub blocked: Option<String>,
    /// What can happen, where that is more than one kind of thing, with the chance of each when
    /// known.
    pub results: Vec<(String, Option<f64>)>,
    /// Modifiers it can add, likeliest first within prefixes, then suffixes.
    pub adds: Vec<Added>,
    /// Modifiers it can remove (or fracture), in the item's order.
    pub targets: Vec<Target>,
    pub essences: Vec<EssenceMod>,
    /// Implicits, enchantments and others apart from the rest, by heading (`Corruption
    /// enchantments`).
    pub implicits: Vec<(String, Vec<Added>)>,
    /// The chances in [`Outcome::adds`] are upper bounds: some of what can come up has no weight.
    pub at_most: bool,
    /// What the lists do not say.
    pub notes: Vec<String>,
}

/// One modifier in so many may be without a weight; with more, the others' chances would be far
/// too high. On wands and staves eight of the twelve kinds of prefix are.
const MOST_UNMEASURED: usize = 4;

/// An item laid out for crafting.
#[derive(Debug, Clone)]
pub struct Bench {
    mods: BaseMods,
    desecrated: BaseMods,
    /// Lord of each desecrated modifier, and the one the game's data names instead.
    lords: HashMap<String, (Lord, Option<Lord>)>,
    rarity: Rarity,
    pub current: Vec<Current>,
    /// Tags each of [`Bench::current`] adds to the item, in the same order.
    current_adds: Vec<Vec<String>>,
    /// Prefixes and suffixes the item may have at its rarity, as a magic and as a rare item.
    limits: [u32; 2],
    magic_limits: [u32; 2],
    rare_limits: [u32; 2],
    /// Why nothing can be done to the item at all.
    sealed: Option<&'static str>,
    /// Corrupted, which still leaves it one currency.
    corrupted: bool,
    twice_corrupted: bool,
    has_implicits: bool,
    /// Enchantments corruption can add, and modifiers the Altered Collarbone can.
    corruptions: BaseMods,
    otherworldly: BaseMods,
    /// The tag a catalyst's quality favours, and that quality.
    catalyst: Option<(&'static str, u32)>,
    fractured: bool,
    pool: String,
    coverage: Coverage,
}

fn side_index(affix: Affix) -> usize {
    match affix {
        Affix::Prefix => 0,
        Affix::Suffix => 1,
    }
}

fn side_name(affix: Affix) -> &'static str {
    match affix {
        Affix::Prefix => "prefix",
        Affix::Suffix => "suffix",
    }
}

/// `+1 Prefix Modifier allowed` and the like, summed per side.
fn allowance(item: &ParsedItem) -> [i32; 2] {
    let mut out = [0, 0];
    for line in item.modifiers.iter().flat_map(|m| m.text.lines()) {
        let mut words = line.split_whitespace();
        let (Some(n), Some(side), Some("Modifier" | "Modifiers"), Some("allowed"), None) = (words.next(), words.next(), words.next(), words.next(), words.next()) else { continue };
        let Ok(n) = n.trim_start_matches('+').parse::<i32>() else { continue };
        match side {
            "Prefix" => out[0] = n.saturating_add(out[0]),
            "Suffix" => out[1] = n.saturating_add(out[1]),
            _ => {}
        }
    }
    // The game goes as far as three either way.
    out.map(|n| n.clamp(-6, 6))
}

/// The tag of the modifiers a catalyst's quality enhances, from the type the item states.
fn catalyst_tag(quality_type: &str) -> Option<&'static str> {
    Some(match quality_type.trim_end_matches("Modifiers").trim().to_lowercase().as_str() {
        "life" => "life",
        "mana" => "mana",
        "defence" | "defences" | "armour, evasion and energy shield" => "defences",
        "physical" => "physical",
        "fire" => "fire",
        "cold" => "cold",
        "lightning" => "lightning",
        "chaos" => "chaos",
        "attack" => "attack",
        "caster" | "spell" => "caster",
        "speed" => "speed",
        "attribute" | "attributes" => "attribute",
        "minion" => "minion",
        _ => return None,
    })
}

/// How many times likelier an Omen of Catalysing Exaltation makes the catalyst's modifiers. The
/// game does not say: players measured five times at 20% and seven and a half at 40%, and the rest
/// is drawn between.
fn catalysing(quality: u32) -> f64 {
    let q = f64::from(quality);
    if q <= 20.0 { 1.0 + 0.2 * q } else { 5.0 + 0.125 * (q - 20.0) }
}

/// Which of the four resistances a modifier is about, and nothing else.
fn resistance(text: &str) -> Option<usize> {
    let template = text_template(text);
    RESISTANCES.iter().position(|r| template == format!("#% to {} resistance", r.to_lowercase()))
}

const RESISTANCES: [&str; 4] = ["Fire", "Cold", "Lightning", "Chaos"];

/// The types the game prints above a modifier, which are the ones its crafting goes by ("used in
/// crafting" in the export's list of tags). The data has many more for its own use, such as
/// `defences`, which armour, evasion and energy shield share.
const TYPES: [&str; 24] = [
    "ailment", "armour", "attack", "attribute", "aura", "caster", "chaos", "charm", "cold", "critical", "curse", "damage", "elemental", "energy_shield", "evasion", "fire",
    "gem", "life", "lightning", "mana", "minion", "physical", "resistance", "speed",
];

fn is_type(tag: &str) -> bool {
    TYPES.contains(&tag)
}

/// A modifier that the next desecration is sure to take.
fn is_mark(text: &str) -> bool {
    text.contains("Mark of the Abyssal Lord")
}

fn overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|x| b.contains(x))
}

/// A family that may be drawn, with the tiers left to it.
struct Candidate<'a> {
    family: &'a ModFamily,
    /// Index into the family's tiers, and the weight when known.
    tiers: Vec<(usize, Option<u32>)>,
}

impl Bench {
    /// Lays an item out. `mods` is what can roll on it ([`ModTable::for_base_tagged`]). `None` for
    /// what these currencies are not for: PoE1 items, uniques, relics...
    pub fn new(table: &ModTable, mut mods: BaseMods, item: &ParsedItem) -> Option<Self> {
        if item.game != Game::Poe2 || !matches!(item.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) {
            return None;
        }
        let rare_side = match mods.domain.as_str() {
            "item" => 3,
            "area" if mods.item_class == "Map" => 3,
            "misc" | "tablet" => 2,
            // Flasks and charms are never rare.
            "flask" => 0,
            _ => return None,
        };
        let mut desecrated = table.desecrated(&mods);
        let mut otherworldly = table.pool(pools::OTHERWORLDLY, &mods, mods.item_level, &["breach_desecration"]);
        let lords = table.mods().iter().filter(|m| m.domain == crate::modref::DESECRATED_DOMAIN).filter_map(|m| Some((m.id.clone(), Lord::of(m)?))).collect();
        let (current, current_adds) = current_mods(&mut mods, &mut desecrated, &mut otherworldly, item);
        let allowance = allowance(item);
        let limits = |side: u32| allowance.map(|a| if side == 0 { 0 } else { (side as i32 + a).max(0) as u32 });
        let (magic_limits, rare_limits) = (limits(1), limits(rare_side));
        let f = &item.flags;
        let sealed = if f.mirrored {
            Some("Mirrored items cannot be changed.")
        } else if f.corrupted {
            Some("Corrupted items cannot be changed.")
        } else if f.sanctified {
            Some("Sanctified items cannot be changed.")
        } else if f.unmodifiable {
            Some("This item cannot be modified.")
        } else if f.unidentified {
            Some("Identify the item first.")
        } else {
            None
        };
        let (pool, coverage) = data::pool(&mods.item_class, &mods.tags);
        let catalyst = item.quality_type.as_deref().and_then(catalyst_tag).zip(item.quality.and_then(|q| u32::try_from(q).ok()).filter(|q| *q > 0));
        Some(Self {
            corrupted: f.corrupted && !f.mirrored,
            twice_corrupted: f.twice_corrupted,
            has_implicits: item.modifiers.iter().any(|m| m.kind == ModKind::Implicit),
            corruptions: table.pool(&pools::corrupted(&mods.domain), &mods, mods.item_level, &[]),
            otherworldly,
            catalyst,
            limits: match item.rarity {
                Rarity::Normal => [0, 0],
                Rarity::Magic => magic_limits,
                _ => rare_limits,
            },
            magic_limits,
            rare_limits,
            rarity: item.rarity.clone(),
            fractured: current.iter().any(|c| c.fractured),
            current,
            current_adds,
            sealed,
            mods,
            desecrated,
            lords,
            pool,
            coverage,
        })
    }

    /// Prefixes (or suffixes) on the item and how many it may have at its rarity.
    pub fn slots(&self, affix: Affix) -> (u32, u32) {
        (self.used(None)[side_index(affix)], self.limits[side_index(affix)])
    }

    /// The modifiers per side, leaving one out.
    fn used(&self, without: Option<usize>) -> [u32; 2] {
        let mut out = [0, 0];
        for (_, c) in self.current.iter().enumerate().filter(|(i, _)| Some(*i) != without) {
            if let Some(a) = c.affix {
                out[side_index(a)] += 1;
            }
        }
        out
    }

    fn free(&self, limits: [u32; 2], without: Option<usize>) -> [u32; 2] {
        let used = self.used(without);
        // A modifier whose side is not known takes a slot all the same.
        let count = self.current.len() - usize::from(without.is_some());
        if count as u32 >= limits[0] + limits[1] {
            return [0, 0];
        }
        [limits[0].saturating_sub(used[0]), limits[1].saturating_sub(used[1])]
    }

    /// The bone that works on this item.
    fn bone(&self) -> Option<&'static str> {
        let has = |tag: &str| self.mods.tags.iter().any(|t| t == tag);
        Some(match self.mods.domain.as_str() {
            "misc" => "Cranium",
            "area" => "Vertebrae",
            "item" if has("ring") || has("amulet") || has("belt") => "Collarbone",
            "item" if has("armour") => "Rib",
            // Staves, wands and sceptres lack the `weapon` tag, and are weapons all the same.
            "item" => "Jawbone",
            _ => return None,
        })
    }

    /// Short label of a currency for this item.
    pub fn label(&self, orb: Orb) -> &'static str {
        match (orb, self.mods.domain.as_str()) {
            (Orb::Essence, "misc") => "Emotion",
            (Orb::Vaal, "tablet") => "Infuser",
            (Orb::Vaal, _) if self.corrupted => "Architect",
            _ => orb.label(),
        }
    }

    /// The omens that can matter on this item, in the order of [`Orb::omens`].
    pub fn omens(&self, orb: Orb) -> &'static [Omen] {
        let all = orb.omens();
        // Catalysts are for rings, amulets and jewels.
        let has_catalysts = matches!(self.mods.item_class.as_str(), "Ring" | "Amulet" | "Jewel");
        match all {
            [rest @ .., Omen::Catalysing] if !has_catalysts => rest,
            _ => all,
        }
    }

    /// The versions a currency comes in for this item. Essences and the like are many; their
    /// versions are the kinds that work on it.
    pub fn grades(&self, orb: Orb) -> Vec<Grade> {
        let three = |name: &str, levels: [u32; 2]| {
            [("Normal", "", 0), ("Greater", "Greater ", levels[0]), ("Perfect", "Perfect ", levels[1])]
                .into_iter()
                .map(|(label, prefix, min_level)| Grade { label, name: format!("{prefix}{name}"), min_level, max_item_level: None })
                .collect()
        };
        let one = |name: &str| vec![Grade { label: "Normal", name: name.to_owned(), min_level: 0, max_item_level: None }];
        match orb {
            Orb::Transmutation => three("Orb of Transmutation", [44, 70]),
            Orb::Augmentation => three("Orb of Augmentation", [44, 70]),
            Orb::Regal => three("Regal Orb", [35, 50]),
            Orb::Exalted => three("Exalted Orb", [35, 50]),
            Orb::Chaos => three("Chaos Orb", [35, 50]),
            Orb::Alchemy => one("Orb of Alchemy"),
            Orb::Annulment => one("Orb of Annulment"),
            Orb::Fracturing => one("Fracturing Orb"),
            Orb::Essence => {
                let kind = |label: &'static str| Grade { label, name: label.to_owned(), min_level: 0, max_item_level: None };
                match (self.mods.domain.as_str(), &self.rarity) {
                    ("misc", _) => vec![kind("Liquid Emotions")],
                    (_, Rarity::Rare) => vec![kind("Essences"), kind("Alloys")],
                    _ => vec![kind("Essences")],
                }
            }
            Orb::Flux => ["Blazing", "Chilling", "Crackling", "Void"].into_iter().map(|label| Grade { label, name: format!("{label} Flux"), min_level: 0, max_item_level: None }).collect(),
            Orb::Divine => one("Divine Orb"),
            Orb::Chance => one("Orb of Chance"),
            Orb::Vaal if self.mods.domain == "tablet" => one("Ancient Infuser"),
            Orb::Vaal if self.corrupted => one("Architect's Orb"),
            Orb::Vaal => one("Vaal Orb"),
            Orb::Bone => {
                let Some(bone) = self.bone() else { return Vec::new() };
                let grade = |label: &'static str, min_level, max_item_level| Grade { label, name: format!("{label} {bone}"), min_level, max_item_level };
                match bone {
                    "Cranium" | "Vertebrae" => vec![grade("Preserved", 0, None)],
                    "Collarbone" => vec![grade("Gnawed", 0, Some(64)), grade("Preserved", 0, None), grade("Ancient", 40, None), grade("Altered", 0, None)],
                    _ => vec![grade("Gnawed", 0, Some(64)), grade("Preserved", 0, None), grade("Ancient", 40, None)],
                }
            }
        }
    }

    /// Why a kind of currency cannot be used on the item as it is, whatever its grade and omens.
    pub fn blocked(&self, orb: Orb) -> Option<String> {
        if orb == Orb::Vaal && self.corrupted {
            return match self.mods.domain.as_str() {
                "item" | "misc" if self.twice_corrupted => Some("The item is corrupted twice already.".into()),
                "item" | "misc" => None,
                _ => Some("Only corrupted equipment and jewels can be corrupted again.".into()),
            };
        }
        if let Some(why) = self.sealed {
            return Some(why.into());
        }
        let never_rare = self.rare_limits == [0, 0];
        let needs = |what: &str| Some(format!("Needs a {what} item."));
        let full = self.free(self.limits, None) == [0, 0];
        match orb {
            Orb::Regal | Orb::Alchemy | Orb::Exalted | Orb::Chaos | Orb::Fracturing if never_rare => Some("Flasks and charms cannot be Rare.".into()),
            Orb::Essence if self.mods.domain == "misc" && self.rarity != Rarity::Rare => needs("Rare"),
            Orb::Essence if !matches!(self.mods.domain.as_str(), "item" | "misc") => Some("Essences work on equipment only.".into()),
            Orb::Flux if !self.current.iter().any(|c| !c.fractured && resistance(&c.text).is_some_and(|r| r < 3)) => Some("The item has no Fire, Cold or Lightning Resistance modifier to change.".into()),
            Orb::Divine if self.current.is_empty() && !self.has_implicits => Some("The item has no modifiers.".into()),
            Orb::Chance if self.rarity != Rarity::Normal => needs("Normal"),
            Orb::Bone if self.bone().is_none() => Some("No abyssal bone works on this item.".into()),
            Orb::Transmutation if self.rarity != Rarity::Normal => needs("Normal"),
            Orb::Augmentation | Orb::Regal if self.rarity != Rarity::Magic => needs("Magic"),
            Orb::Alchemy if self.rarity == Rarity::Rare => needs("Normal or Magic"),
            Orb::Exalted | Orb::Chaos | Orb::Fracturing | Orb::Bone if self.rarity != Rarity::Rare => needs("Rare"),
            Orb::Annulment | Orb::Essence if self.rarity == Rarity::Normal => needs("Magic or Rare"),
            Orb::Augmentation | Orb::Exalted if full => Some("Every prefix and suffix slot is taken.".into()),
            Orb::Chaos | Orb::Annulment if self.current.iter().all(|c| c.fractured) => Some("There is no modifier it could remove.".into()),
            Orb::Fracturing if self.fractured => Some("The item already has a fractured modifier.".into()),
            Orb::Fracturing if self.current.iter().filter(|c| !c.desecrated).count() < 4 => Some("Needs at least four modifiers that can be fractured; desecrated ones cannot.".into()),
            Orb::Bone if self.current.iter().any(|c| c.desecrated) => Some("The item already has a desecrated modifier.".into()),
            _ => None,
        }
    }

    /// What the chosen currency does to the item.
    pub fn outcome(&self, choice: &Choice) -> Outcome {
        let blocked = |why: String| Outcome { blocked: Some(why), ..Outcome::default() };
        if let Some(why) = self.blocked(choice.orb) {
            return blocked(why);
        }
        let grades = self.grades(choice.orb);
        let grade = grades.get(choice.grade).or(grades.last());
        let min_level = grade.map_or(0, |g| g.min_level);
        if let (Some(max), Some(level)) = (grade.and_then(|g| g.max_item_level), self.mods.item_level)
            && level > max
        {
            return blocked(format!("Works up to item level {max}; this item is level {level}."));
        }
        if let Some(level) = self.mods.item_level.filter(|l| *l < min_level) {
            return blocked(format!("Needs item level {min_level}; this item is level {level}."));
        }
        let side = choice.side();
        let only = |mut free: [u32; 2]| {
            if let Some(side) = side {
                free[1 - side_index(side)] = 0;
            }
            free
        };
        let no_room = || blocked(format!("There is no free {} slot.", side.map_or("modifier", side_name)));
        let mut out = Outcome::default();
        match choice.orb {
            Orb::Transmutation => {
                out.adds = self.draw(min_level, &[(1.0, None)], self.magic_limits, 1, false);
            }
            Orb::Augmentation => out.adds = self.draw(min_level, &[(1.0, None)], self.free(self.limits, None), 1, false),
            Orb::Regal | Orb::Exalted => {
                let free = only(self.free(self.rare_limits, None));
                if free == [0, 0] {
                    return no_room();
                }
                let homogenising = choice.has(Omen::Homogenising);
                let rolls = if choice.has(Omen::Greater) { 2.min(free[0] + free[1]) } else { 1 };
                let catalysing_on = choice.has(Omen::Catalysing) && self.omens(choice.orb).contains(&Omen::Catalysing);
                let catalyst = self.catalyst.filter(|_| catalysing_on).map(|(tag, quality)| (tag, catalysing(quality)));
                out.adds = self.draw_favouring(min_level, &[(1.0, None)], free, rolls, homogenising, catalyst);
                if homogenising && out.adds.is_empty() {
                    return blocked("Nothing that shares a type with the item's modifiers can be added.".into());
                }
                if catalysing_on {
                    out.notes.push(match (catalyst, self.catalyst) {
                        (Some((tag, times)), Some((_, quality))) => {
                            let which = if rolls == 2 { "the first of the two is" } else { "modifiers of that kind are" };
                            format!("The {quality}% quality is used up, and {which} {times:.1} times likelier to be of the “{tag}” kind. Players measured that; the game does not say.")
                        }
                        _ => "The item has no catalyst quality, so the Omen of Catalysing Exaltation would do nothing.".into(),
                    });
                }
                if rolls == 2 {
                    out.notes.push("Two modifiers are added; each percentage is the chance that the modifier is one of them.".into());
                }
            }
            Orb::Alchemy => {
                // A magic item's modifiers are not kept.
                let mut free = self.rare_limits;
                if let Some(side) = side {
                    let most = free[side_index(side)].min(4);
                    free[1 - side_index(side)] = free[1 - side_index(side)].min(4 - most);
                }
                let bare = Bench { current: Vec::new(), ..self.clone() };
                out.adds = bare.draw(min_level, &[(1.0, None)], free, 4, false);
                out.notes.push("Four modifiers are rolled; each percentage is the chance that the modifier is one of them.".into());
                if !self.current.is_empty() {
                    out.notes.push("The item's present modifiers are replaced.".into());
                }
            }
            Orb::Chaos => {
                out.targets = match self.removable(choice, &mut out.notes) {
                    Ok(t) => t,
                    Err(why) => return blocked(why),
                };
                let ways: Vec<(f64, Option<usize>)> = out.targets.iter().map(|t| (t.chance, Some(t.index))).collect();
                out.adds = self.draw(min_level, &ways, self.rare_limits, 1, false);
            }
            Orb::Annulment => {
                out.targets = match self.removable(choice, &mut out.notes) {
                    Ok(t) => t,
                    Err(why) => return blocked(why),
                };
                if choice.has(Omen::Greater) && out.targets.len() > 1 {
                    out.targets.iter_mut().for_each(|t| t.chance *= 2.0);
                    out.notes.push("Two modifiers are removed.".into());
                }
            }
            Orb::Fracturing => {
                let open: Vec<usize> = (0..self.current.len()).filter(|&i| !self.current[i].desecrated).collect();
                out.targets = open.iter().map(|&index| Target { index, chance: 1.0 / open.len() as f64 }).collect();
            }
            Orb::Essence => self.essences(choice, &mut out),
            Orb::Bone => {
                if let Some(side) = side.filter(|s| self.rare_limits[side_index(*s)] == 0) {
                    return blocked(format!("This item cannot have a {}.", side_name(side)));
                }
                self.desecrate(choice, min_level, grade.is_some_and(|g| g.label == "Altered"), &mut out);
            }
            Orb::Flux => {
                let to = choice.grade.min(RESISTANCES.len() - 1);
                let name = RESISTANCES[to];
                let kind = |c: &Current| resistance(&c.text);
                if self.current.iter().any(|c| kind(c) == Some(to)) {
                    return blocked(format!("The item already has a {name} Resistance modifier, and cannot have two."));
                }
                let open: Vec<usize> = (0..self.current.len()).filter(|&i| !self.current[i].fractured && kind(&self.current[i]).is_some_and(|r| r < 3)).collect();
                out.targets = open.iter().map(|&index| Target { index, chance: 1.0 / open.len() as f64 }).collect();
                out.notes.push(format!("The modifier becomes the {name} Resistance one of the same strength."));
            }
            Orb::Divine => self.divine(choice, &mut out),
            Orb::Chance => {
                out.notes.push(if choice.has(Omen::Ancients) {
                    "The item always becomes a unique, of any base of its item class.".into()
                } else if choice.has(Omen::Chance) {
                    "The item becomes a unique of its base or stays as it is. The omen does not make the unique likelier.".into()
                } else {
                    "The item becomes a unique of its base or is destroyed, most often the latter. The odds are not published.".into()
                });
            }
            Orb::Vaal => self.corrupt(&mut out),
        }
        let adding = matches!(choice.orb, Orb::Transmutation | Orb::Augmentation | Orb::Regal | Orb::Alchemy | Orb::Exalted | Orb::Chaos);
        if adding && out.adds.is_empty() {
            return blocked("No further modifier can roll on this item at its level.".into());
        }
        if !out.adds.is_empty() && choice.orb != Orb::Bone {
            let unmeasured = out.adds.iter().filter(|a| a.chance.is_none()).count();
            if self.coverage == Coverage::Unknown || unmeasured == out.adds.len() {
                out.notes.push("Nobody has measured how often these modifiers roll, so no chances are shown.".into());
            } else if unmeasured * MOST_UNMEASURED > out.adds.len() {
                out.notes.push(format!("Nobody has measured how often {unmeasured} of these {} modifiers roll. That is too many to tell the chances of the others.", out.adds.len()));
                for a in &mut out.adds {
                    a.chance = None;
                    a.tiers.iter_mut().for_each(|t| t.chance = None);
                }
            } else {
                if self.coverage == Coverage::Estimated {
                    out.notes.push("Nobody has measured this item type: the chances go by the same modifiers on other items.".into());
                }
                if unmeasured > 0 {
                    out.notes.push("Nobody has measured how often the modifiers marked “?” roll. The percentages leave them out, so the true ones are lower.".into());
                    out.at_most = true;
                }
            }
        }
        if min_level > 0 && !out.adds.is_empty() {
            out.notes.push(format!("Modifier level {min_level} or higher, except that a modifier's best possible tier is never ruled out."));
        }
        if self.current.iter().any(|c| c.affix.is_none()) {
            out.notes.push("Some of the item's modifiers could not be told to be a prefix or a suffix, so the free slots are approximate.".into());
        }
        out
    }

    /// The modifiers a Chaos Orb or Orb of Annulment may remove, with the chance of each.
    fn removable(&self, choice: &Choice, notes: &mut Vec<String>) -> Result<Vec<Target>, String> {
        let side = choice.side();
        let mut open: Vec<usize> = (0..self.current.len())
            .filter(|&i| {
                let c = &self.current[i];
                !c.fractured && side.is_none_or(|s| c.affix == Some(s)) && (!choice.has(Omen::Light) || c.desecrated)
            })
            .collect();
        if open.is_empty() {
            let what = if choice.has(Omen::Light) { "desecrated modifier" } else { side.map_or("modifier", side_name) };
            return Err(format!("There is no {what} it could remove."));
        }
        if choice.has(Omen::Whittling) {
            if open.iter().all(|&i| self.current[i].level.is_some()) {
                let lowest = open.iter().filter_map(|&i| self.current[i].level).min();
                open.retain(|&i| self.current[i].level == lowest);
            } else {
                notes.push("The level of one of the modifiers is not known, so the lowest one cannot be told: all are shown.".into());
            }
        }
        let chance = 1.0 / open.len() as f64;
        Ok(open.into_iter().map(|index| Target { index, chance }).collect())
    }

    fn candidates<'a>(&self, mods: &'a BaseMods, min_level: u32, keep: impl Fn(&ModFamily) -> bool) -> Vec<Candidate<'a>> {
        mods.prefixes
            .iter()
            .chain(&mods.suffixes)
            .filter(|f| keep(f))
            .filter_map(|family| {
                let allowed: Vec<usize> = (0..family.tiers.len()).filter(|&i| family.tiers[i].allowed).collect();
                let mut open: Vec<usize> = allowed.iter().copied().filter(|&i| family.tiers[i].required_level >= min_level).collect();
                if open.is_empty() {
                    open.push(*allowed.first()?);
                }
                let weight = |i: usize| if self.coverage == Coverage::Unknown { None } else { data::weight(&family.tiers[i].mod_id, &self.pool) };
                Some(Candidate { family, tiers: open.into_iter().map(|i| (i, weight(i))).collect() })
            })
            .collect()
    }

    /// Draws `rolls` modifiers. `ways` are the states to start from: their probability and the
    /// modifier removed first; `slots` is what is free, or the item's limits where one is removed.
    fn draw(&self, min_level: u32, ways: &[(f64, Option<usize>)], slots: [u32; 2], rolls: u32, same_type: bool) -> Vec<Added> {
        self.draw_favouring(min_level, ways, slots, rolls, same_type, None)
    }

    /// [`Bench::draw`] where the first modifier is so many times likelier to have a tag.
    fn draw_favouring(&self, min_level: u32, ways: &[(f64, Option<usize>)], slots: [u32; 2], rolls: u32, same_type: bool, favour: Option<(&str, f64)>) -> Vec<Added> {
        let pool = self.candidates(&self.mods, min_level, |f| !same_type || self.current.iter().any(|c| f.tags.iter().any(|t| is_type(t) && c.tags.contains(t))));
        let mut chances = vec![0.0; pool.len()];
        let mut reachable = vec![false; pool.len()];
        let mut has_known = vec![false; pool.len()];
        let mut tier_chances: Vec<Vec<f64>> = pool.iter().map(|c| vec![0.0; c.family.tiers.len()]).collect();
        let mut tier_seen: Vec<Vec<bool>> = pool.iter().map(|c| vec![false; c.family.tiers.len()]).collect();
        for &(probability, removed) in ways {
            let free = if removed.is_some() { self.free(slots, removed) } else { slots };
            let taken: Vec<(usize, &Current)> = self.current.iter().enumerate().filter(|(i, _)| Some(*i) != removed).collect();
            let added: Vec<&str> = taken.iter().flat_map(|(i, _)| self.current_adds[*i].iter().map(String::as_str)).collect();
            let mut tier_ok: Vec<Vec<bool>> = Vec::with_capacity(pool.len());
            let mut weights = vec![0.0; pool.len()];
            let mut allowed = vec![false; pool.len()];
            for (i, c) in pool.iter().enumerate() {
                let mut ok = Vec::with_capacity(c.tiers.len());
                let mut weight = 0.0;
                let mut any = false;
                for &(t, w) in &c.tiers {
                    let blocked = c.family.tiers[t].guards.iter().any(|g| added.contains(&g.as_str()));
                    ok.push(!blocked);
                    if !blocked {
                        any = true;
                        if let Some(w) = w {
                            weight += f64::from(w);
                        }
                    }
                }
                tier_ok.push(ok);
                weights[i] = weight;
                allowed[i] = any;
            }
            let first: Vec<f64> = pool
                .iter()
                .enumerate()
                .map(|(i, c)| match favour {
                    Some((tag, times)) if c.family.tags.iter().any(|t| t == tag) => weights[i] * times,
                    _ => weights[i],
                })
                .collect();
            let open: Vec<usize> = (0..pool.len())
                .filter(|&i| {
                    free[side_index(pool[i].family.affix)] > 0
                        && allowed[i]
                        && !taken.iter().any(|(_, c)| overlap(&c.groups, &pool[i].family.groups))
                })
                .collect();
            for &i in &open {
                reachable[i] = true;
                has_known[i] |= weights[i] > 0.0;
                for (k, &(t, _)) in pool[i].tiers.iter().enumerate() {
                    if tier_ok[i][k] {
                        tier_seen[i][t] = true;
                    }
                }
            }
            for (i, chance) in appearances_from(&pool, &first, &weights, &open, free, rolls) {
                chances[i] += probability * chance;
                if weights[i] > 0.0 {
                    for (k, &(t, w)) in pool[i].tiers.iter().enumerate() {
                        if let Some(w) = w.filter(|_| tier_ok[i][k]) {
                            tier_chances[i][t] += probability * chance * f64::from(w) / weights[i];
                        }
                    }
                }
            }
        }
        let mut out: Vec<Added> = pool
            .iter()
            .enumerate()
            .filter(|(i, _)| reachable[*i])
            .map(|(i, c)| {
                let known = has_known[i];
                let tiers: Vec<AddedTier> = c
                    .tiers
                    .iter()
                    .filter_map(|&(t, w)| {
                        if !tier_seen[i][t] {
                            return None;
                        }
                        let tier = &c.family.tiers[t];
                        Some(AddedTier {
                            tier: tier.tier,
                            level: tier.required_level,
                            text: tier.text.clone(),
                            chance: w.filter(|_| known).map(|_| tier_chances[i][t]),
                        })
                    })
                    .collect();
                Added {
                    affix: c.family.affix,
                    text: tiers.first().map(|t| t.text.clone()).unwrap_or_default(),
                    chance: known.then_some(chances[i]),
                    tiers,
                    desecrated: false,
                    lord: None,
                    rival: None,
                }
            })
            .collect();
        out.sort_by(|a, b| side_index(a.affix).cmp(&side_index(b.affix)).then(b.chance.unwrap_or(-1.0).total_cmp(&a.chance.unwrap_or(-1.0))));
        out
    }

    /// Drops the tiers of `candidates` that a tag added by a modifier on the item would rule out.
    fn without_blocked<'b>(&self, candidates: Vec<Candidate<'b>>, added: &[&str]) -> Vec<Candidate<'b>> {
        candidates
            .into_iter()
            .filter_map(|Candidate { family, tiers }| {
                let tiers: Vec<_> = tiers.into_iter().filter(|(i, _)| !family.tiers[*i].guards.iter().any(|g| added.contains(&g.as_str()))).collect();
                (!tiers.is_empty()).then_some(Candidate { family, tiers })
            })
            .collect()
    }

    /// What a Divine Orb rerolls, in words: the ranges stand with the modifiers already.
    fn divine(&self, choice: &Choice, out: &mut Outcome) {
        let fractured = self.current.iter().any(|c| c.fractured);
        if choice.has(Omen::Blessed) {
            if !self.has_implicits {
                out.blocked = Some("The item has no implicit modifiers.".into());
                return;
            }
            out.notes.push("Only the values of the implicit modifiers are rolled again, within their ranges.".into());
            return;
        }
        if choice.has(Omen::Sanctification) {
            if self.rarity != Rarity::Rare {
                out.blocked = Some("Needs a Rare item.".into());
                return;
            }
            out.notes.push("Each modifier's value is multiplied by a random 78% to 122%, on its own. It starts from the present value, so roll that well first.".into());
            out.notes.push("The item becomes Sanctified, which rules out nearly all further crafting.".into());
            if fractured {
                out.notes.push("What happens to a fractured modifier is not known.".into());
            }
            return;
        }
        out.notes.push("The values of all modifiers, implicit ones too, are rolled again within their ranges. They can get worse; the tiers stay.".into());
        if fractured {
            out.notes.push("The fractured modifier does not change.".into());
        }
    }

    /// Corrupts the item, or corrupts it again.
    fn corrupt(&self, out: &mut Outcome) {
        const QUARTER: Option<f64> = Some(0.25);
        let enchantments: Vec<Added> = self.candidates(&self.corruptions, 0, |_| true).iter().map(|c| added(c, None, |_| None)).collect();
        let mut what = |text: &str, chance: Option<f64>| out.results.push((text.to_owned(), chance));
        let community = "The chances are what players agree on; the game does not publish them.";
        let note: &[&str] = match self.mods.domain.as_str() {
            "item" | "misc" if self.corrupted => {
                what("A second corruption enchantment is added", Some(0.5));
                what("The item is destroyed", Some(0.5));
                &[community]
            }
            "item" | "misc" => {
                let jewel = self.mods.domain == "misc";
                // Nothing to add a socket to.
                let plain = matches!(self.mods.item_class.as_str(), "Ring" | "Amulet" | "Belt" | "Quiver");
                what("Nothing changes", if plain { Some(0.5) } else { QUARTER });
                what(if self.current.is_empty() { "Modifiers are replaced by random ones: this item has none" } else { "One to three modifiers are replaced by random ones" }, QUARTER);
                what("A corruption enchantment is added", QUARTER);
                if jewel {
                    what("A modifier is added, even beyond the usual limit, or removed", QUARTER);
                } else if !plain {
                    what("An augment socket is added, even beyond the usual limit", QUARTER);
                }
                &[community]
            }
            "area" => {
                what("Nothing changes", None);
                what("The tier goes up or down by one", None);
                what("All modifiers become prefixes, or all become suffixes", None);
                what("Random modifiers are added, up to eight in all", None);
                &["How likely each is, is not published."]
            }
            "tablet" => {
                what("A modifier is added, even beyond the usual limit", None);
                what("Up to ten uses are added", None);
                what("It becomes another kind of tablet with new modifiers", None);
                &["Vaal Orbs do not work on tablets; this does. How likely each result is, is not published."]
            }
            _ => {
                what("The quality goes up or down by as much as 10%, to 23% at most", None);
                &[]
            }
        };
        out.notes.extend(note.iter().map(|n| n.to_string()));
        if !enchantments.is_empty() {
            out.implicits.push(("Corruption enchantments".into(), enchantments));
            out.notes.push("Some enchantments are likelier than others, but by how much is not published.".into());
        }
        if !self.corrupted {
            out.notes.push("The item becomes Corrupted: hardly anything can change it afterwards.".into());
        }
    }

    fn essences(&self, choice: &Choice, out: &mut Outcome) {
        let source = match (self.mods.domain.as_str(), choice.grade) {
            ("misc", _) => Source::Emotion,
            (_, 1..) if self.rarity == Rarity::Rare => Source::Alloy,
            _ => Source::Essence,
        };
        // The omens know the essences and the alloys.
        let side = choice.side().filter(|_| source != Source::Emotion);
        let rare = self.rarity == Rarity::Rare;
        let used = self.used(None);
        // On a Rare item something has to go first, and a fractured modifier never does.
        let can_go = |s: Option<Affix>| self.current.iter().any(|c| !c.fractured && (s.is_none() || c.affix.is_none() || c.affix == s));
        if rare && !can_go(side) {
            out.blocked = Some(format!("There is no {} it could remove.", side.map_or("modifier", side_name)));
            return;
        }
        out.essences = data::ESSENCES
            .iter()
            .filter(|e| e.source == source && e.replaces == rare && e.fits(&self.mods.item_class, &self.mods.base))
            .map(|e| {
                let room = |a: Affix| {
                    let i = side_index(a);
                    // Replacing frees a slot, on the side an omen names when there is one.
                    self.rare_limits[i] > 0 && (used[i] < self.rare_limits[i] || (rare && side.is_none_or(|s| s == a) && can_go(Some(a))))
                };
                let present = self.current.iter().any(|c| c.groups.iter().any(|g| e.groups.contains(&g.as_str())) || (is_mark(&c.text) && is_mark(&e.text)));
                let blocked = if present {
                    Some("the item has one of its kind")
                } else if e.affix.is_some_and(|a| !room(a)) {
                    Some("no free slot")
                } else {
                    None
                };
                EssenceMod { name: e.name.into(), cost: Vec::new(), affix: e.affix, text: e.text.clone(), blocked: blocked.map(str::to_owned) }
            })
            .collect();
        if out.essences.is_empty() {
            let what = match source {
                Source::Alloy => "No alloy",
                Source::Emotion => "No Liquid Emotion",
                Source::Essence if rare => "No essence that works on Rare items",
                Source::Essence => "No essence",
            };
            out.blocked = Some(format!("{what} has a modifier for this item type."));
            return;
        }
        out.notes.push(match (rare, side) {
            (false, _) => "The item becomes Rare, keeps its modifiers and gains the one shown.".into(),
            (true, None) => "A random modifier is removed first, then the one shown is added.".into(),
            (true, Some(side)) => format!("A random {} is removed first, then the modifier shown is added.", side_name(side)),
        });
        if rare && side.is_none() {
            // Without a free slot on its side, the new one can only take the place of one there.
            let full: Vec<&str> = [Affix::Prefix, Affix::Suffix]
                .into_iter()
                .filter(|a| used[side_index(*a)] >= self.rare_limits[side_index(*a)] && out.essences.iter().any(|e| e.affix == Some(*a) && e.blocked.is_none()))
                .map(side_name)
                .collect();
            out.notes.extend(full.iter().map(|side| format!("Every {side} slot is taken, so what adds a {side} removes a {side}.")));
        }
        if !rare && choice.side().is_some() {
            out.notes.push("Omens of Crystallisation only act on the essences used on Rare items.".into());
        }
        if source == Source::Emotion {
            out.notes.push("The modifier is a crafted one, of which an item can have only one.".into());
            if choice.side().is_some() {
                out.notes.push("Omens of Crystallisation act on essences and alloys, not on Liquid Emotions.".into());
            }
        }
        if let Some(e) = out.essences.iter().find(|e| data::FRACTURES.contains(&e.name.as_str())) {
            let crafted = if source == Source::Emotion { "" } else { " It is also a crafted one, of which an item can have only one." };
            out.notes.push(format!("What {} adds is fractured: it can never be removed or changed.{crafted}", e.name));
        }
    }

    fn desecrate(&self, choice: &Choice, min_level: u32, altered: bool, out: &mut Outcome) {
        // The Mark of the Abyssal Lord is always the modifier that makes way.
        let mark = self.current.iter().position(|c| is_mark(&c.text) && !c.fractured);
        let free = self.free(self.rare_limits, mark);
        // Where the new modifier can go: the side an omen names, else whichever has room, else either.
        let sides: Vec<Affix> = match choice.side() {
            Some(side) => vec![side],
            None if free == [0, 0] => [Affix::Prefix, Affix::Suffix].into_iter().filter(|a| self.rare_limits[side_index(*a)] > 0).collect(),
            None => [Affix::Prefix, Affix::Suffix].into_iter().filter(|a| free[side_index(*a)] > 0).collect(),
        };
        let full = sides.iter().all(|a| free[side_index(*a)] == 0);
        // One that may have to go makes room for its own group, and what it adds rules nothing out.
        let stays = |i: usize| {
            let c = &self.current[i];
            Some(i) != mark && (!full || c.fractured || choice.side().is_some_and(|s| c.affix.is_some_and(|a| a != s)))
        };
        let staying: Vec<usize> = (0..self.current.len()).filter(|&i| stays(i)).collect();
        let fits = |f: &ModFamily| sides.contains(&f.affix) && !staying.iter().any(|&i| overlap(&self.current[i].groups, &f.groups));
        let added_tags: Vec<&str> = staying.iter().flat_map(|&i| self.current_adds[i].iter().map(String::as_str)).collect();
        // The lords' omens are for weapons and jewellery.
        let lords_work = matches!(self.bone(), Some("Jawbone" | "Collarbone"));
        let lord = choice.omens.iter().filter(|o| choice.has(**o)).find_map(|o| o.lord()).filter(|_| lords_work);
        let desecrated = self.without_blocked(self.candidates(&self.desecrated, min_level, |f| fits(f)), &added_tags);
        for c in desecrated {
            let (own, rival) = match c.family.tiers.iter().find_map(|t| self.lords.get(&t.mod_id).copied()) {
                Some((own, rival)) => (Some(own), rival),
                None => (None, None),
            };
            if lord.is_none() || own == lord || rival == lord {
                out.adds.push(Added { desecrated: true, lord: own, rival, ..added(&c, None, |_| None) });
            }
        }
        if lord.is_none() {
            let ordinary = self.without_blocked(self.candidates(&self.mods, min_level, |f| fits(f)), &added_tags);
            out.adds.extend(ordinary.iter().map(|c| added(c, None, |_| None)));
            if altered {
                for (affix, title) in [(Affix::Prefix, "Otherworldly prefixes"), (Affix::Suffix, "Otherworldly suffixes")] {
                    let list: Vec<Added> = self
                        .without_blocked(self.candidates(&self.otherworldly, min_level, |f| f.affix == affix && fits(f)), &added_tags)
                        .iter()
                        .map(|c| Added { desecrated: true, ..added(c, None, |_| None) })
                        .collect();
                    if !list.is_empty() {
                        out.implicits.push((title.into(), list));
                    }
                }
                out.notes.push("The otherworldly modifiers only come from this bone, and only with a chance that is not published.".into());
            }
        }
        // Stable: the modifiers only a bone brings stay ahead of the others on each side.
        out.adds.sort_by_key(|a| side_index(a.affix));
        out.notes.push(match lord {
            Some(lord) => format!("One of the choices at the Well of Souls is sure to be a modifier of {}: these.", lord.label()),
            None => "The Well of Souls offers a choice of these. How often each comes up is not published.".into(),
        });
        if out.adds.iter().any(|a| a.rival.is_some()) && lords_work {
            out.notes.push("A “?” after a lord's name: the game's data ties that modifier to another lord than its name does, so it is not certain which omen brings it.".into());
        }
        if choice.omens.iter().any(|o| o.lord().is_some()) && !lords_work {
            out.notes.push("The Abyssal lords' omens only act on weapons and jewellery.".into());
        }
        if mark.is_some() {
            out.notes.push("The Mark of the Abyssal Lord is the modifier that goes, whatever else the item has. What comes instead is “of a higher tier”, the game says, but not how high.".into());
        }
        if full && mark.is_none_or(|i| choice.side().is_some_and(|s| self.current[i].affix.is_some_and(|a| a != s))) {
            let what = choice.side().map_or("modifier", side_name);
            out.notes.push(format!("There is no free slot, so a random {what} is removed."));
        }
    }
}

fn added(c: &Candidate, chance: Option<f64>, tier_chance: impl Fn(Option<u32>) -> Option<f64>) -> Added {
    let tiers: Vec<AddedTier> = c
        .tiers
        .iter()
        .map(|&(i, weight)| {
            let t = &c.family.tiers[i];
            AddedTier { tier: t.tier, level: t.required_level, text: t.text.clone(), chance: tier_chance(weight) }
        })
        .collect();
    Added { affix: c.family.affix, text: tiers.first().map(|t| t.text.clone()).unwrap_or_default(), chance, tiers, desecrated: false, lord: None, rival: None }
}

/// The chance of each open candidate to be among `rolls` draws without replacement, where each
/// draw takes a slot and rules out the candidates sharing a group with it. Exact: the draws are
/// followed set by set, the order within a set not mattering. The first draw goes by weights of
/// its own.
fn appearances_from(pool: &[Candidate], first: &[f64], weights: &[f64], open: &[usize], free: [u32; 2], rolls: u32) -> Vec<(usize, f64)> {
    let open: Vec<usize> = open.iter().copied().filter(|&i| weights[i] > 0.0).collect();
    let side = |k: usize| side_index(pool[open[k]].family.affix);
    let clashes: Vec<Vec<bool>> =
        open.iter().map(|&a| open.iter().map(|&b| overlap(&pool[a].family.groups, &pool[b].family.groups)).collect()).collect();
    let mut out = vec![0.0; open.len()];
    // In a fixed order: with that of a hash map the last digits of the sums, and so the order of
    // equally likely modifiers, would change from one look to the next.
    let mut states: BTreeMap<Vec<u16>, f64> = BTreeMap::from([(Vec::new(), 1.0)]);
    for roll in 1..=rolls {
        let weights = if roll == 1 { first } else { weights };
        let mut next: BTreeMap<Vec<u16>, f64> = BTreeMap::new();
        for (drawn, probability) in &states {
            let mut left = free;
            for &d in drawn {
                left[side(d as usize)] -= 1;
            }
            let can = |k: usize| left[side(k)] > 0 && drawn.iter().all(|&d| !clashes[d as usize][k] && d as usize != k);
            let total: f64 = (0..open.len()).filter(|&k| can(k)).map(|k| weights[open[k]]).sum();
            for k in (0..open.len()).filter(|&k| can(k)) {
                let p = probability * weights[open[k]] / total;
                out[k] += p;
                if roll < rolls {
                    let mut set = drawn.clone();
                    set.insert(set.partition_point(|&d| (d as usize) < k), k as u16);
                    *next.entry(set).or_default() += p;
                }
            }
        }
        states = next;
    }
    open.into_iter().zip(out).collect()
}

/// The item's prefixes and suffixes, each with what the modifier table knows about it, and the
/// tags each of them adds to the item.
fn current_mods(mods: &mut BaseMods, desecrated: &mut BaseMods, otherworldly: &mut BaseMods, item: &ParsedItem) -> (Vec<Current>, Vec<Vec<String>>) {
    // The skill a weapon grants stands among its modifiers and takes no slot.
    let found: Vec<_> = item_mods(item).into_iter().filter(|(_, l)| !l.text.starts_with("Grants Skill:")).collect();
    let lines: Vec<_> = found.iter().map(|(_, l)| l.clone()).collect();
    let (ordinary, own, elsewhere_own) = (mods.mark_existing(&lines), desecrated.mark_existing(&lines), otherworldly.mark_existing(&lines));
    let mut out: Vec<Current> = Vec::new();
    let mut additions: Vec<Vec<String>> = Vec::new();
    let mut seen: Vec<Option<(u8, Affix, usize)>> = Vec::new();
    let mut skip_until = 0usize;
    let find_essence = |text: &str| {
        let template = text_template(text);
        data::ESSENCES.iter().find(|e| e.fits(&mods.item_class, &mods.base) && text_template(&e.text) == template)
    };
    for (i, (first, line)) in found.iter().enumerate() {
        if i < skip_until {
            continue;
        }
        let is_desecrated = first.kind == ModKind::Desecrated;
        let allowed = is_desecrated || first.info.is_none();
        let mut options: Vec<(u8, ExistingMod)> = Vec::new();
        if let Some(a) = ordinary[i] {
            options.push((0, a));
        }
        if allowed && let Some(b) = own[i] {
            options.push((1, b));
        }
        if allowed && let Some(c) = elsewhere_own[i] {
            options.push((2, c));
        }
        // A name settles it; a desecrated hybrid's joined template beats the single-line families
        // its lines look like; otherwise the ordinary table goes first.
        let line_count = |source: u8, h: ExistingMod| match source {
            0 => mods.families(h.affix)[h.family].template.lines().count(),
            1 => desecrated.families(h.affix)[h.family].template.lines().count(),
            _ => otherworldly.families(h.affix)[h.family].template.lines().count(),
        };
        let score = |(source, h): (u8, ExistingMod)| (h.by_name, source != 0 && is_desecrated, if is_desecrated { line_count(source, h) } else { 0 });
        let mut hit = options.first().copied();
        for option in options.iter().copied().skip(1) {
            if score(option) > score(hit.expect("options is not empty")) {
                hit = Some(option);
            }
        }
        let crafted = first.kind == ModKind::Crafted;
        let mut line = line.clone();
        let mut essence = None;
        if crafted || hit.is_none() {
            // Without annotations the lines of a hybrid one come apart; they are one modifier.
            if line.affix.is_none() && first.info.is_none() {
                for k in (2..=3).rev() {
                    if i + k > found.len() || !found[i..i + k].iter().all(|(m, l)| m.kind == first.kind && l.affix.is_none()) {
                        continue;
                    }
                    let both = found[i..i + k].iter().map(|(_, l)| l.text.as_str()).collect::<Vec<_>>().join("\n");
                    if let Some(e) = find_essence(&both) {
                        essence = Some(e);
                        line.text = both;
                        skip_until = i + k;
                        break;
                    }
                }
            }
            if essence.is_none() {
                essence = find_essence(&line.text);
            }
            if crafted && essence.is_some() {
                hit = None;
            }
        }
        let family = hit.map(|(source, h)| match source {
            0 => &mods.families(h.affix)[h.family],
            1 => &desecrated.families(h.affix)[h.family],
            _ => &otherworldly.families(h.affix)[h.family],
        });
        let essence = if family.is_none() { essence } else { None };
        if line.affix.is_none()
            && let Some(key) = hit.map(|(source, h)| (source, h.affix, h.family))
            && let Some(at) = seen.iter().position(|s| *s == Some(key))
        {
            out[at].text.push('\n');
            out[at].text.push_str(&line.text);
            continue;
        }
        let shown: Vec<String> = first.info.iter().flat_map(|i| &i.tags).map(|t| t.to_lowercase().replace(' ', "_")).filter(|t| is_type(t)).collect();
        seen.push(hit.map(|(source, h)| (source, h.affix, h.family)));
        additions.push(family.map(|f| f.adds.clone()).unwrap_or_default());
        out.push(Current {
            affix: line.affix.or(hit.map(|(_, h)| h.affix)).or(essence.and_then(|e| e.affix)),
            text: line.text.clone(),
            level: hit.and_then(|(_, h)| h.tier).zip(family).map(|(t, f)| f.tiers[t].required_level),
            groups: match (family, essence) {
                (Some(f), _) => f.groups.clone(),
                (None, Some(e)) => e.groups.iter().map(|g| g.to_string()).collect(),
                _ => Vec::new(),
            },
            tags: if shown.is_empty() { family.map(|f| f.tags.iter().filter(|t| is_type(t)).cloned().collect()).unwrap_or_default() } else { shown },
            fractured: first.kind == ModKind::Fractured,
            desecrated: is_desecrated || matches!(hit, Some((1 | 2, _))),
        });
    }
    (out, additions)
}

#[cfg(test)]
mod tests;
