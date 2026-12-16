//! Parsing of the item text the game copies to the clipboard (Ctrl+C and Ctrl+Alt+C).

use serde::{Deserialize, Serialize};

use crate::Game;
use crate::category::{is_armour_category, is_weapon_category, trade_category};
use crate::data::GameData;
use crate::pseudo::{PseudoStat, compute_item_pseudos};
use crate::stats::{MatchContext, Seg, StatMatch, match_lines, match_stat, tokenize};

/// Why a clipboard text could not be parsed as an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The text is empty.
    Empty,
    /// The text has no `Rarity:` line, so it is not an item copied from the game.
    NotAnItem,
    /// The header has no name line.
    MissingName,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ParseError::Empty => "clipboard text is empty",
            ParseError::NotAnItem => "text is not a Path of Exile item (no Rarity line)",
            ParseError::MissingName => "item header has no name",
        })
    }
}

impl std::error::Error for ParseError {}

/// Item rarity as written on the `Rarity:` line.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Rarity {
    Normal,
    Magic,
    Rare,
    Unique,
    Gem,
    Currency,
    DivinationCard,
    Quest,
    /// Any rarity this crate does not know yet.
    Other(String),
}

impl Rarity {
    fn parse(s: &str) -> Rarity {
        match s {
            "Normal" => Rarity::Normal,
            "Magic" => Rarity::Magic,
            "Rare" => Rarity::Rare,
            "Unique" => Rarity::Unique,
            "Gem" => Rarity::Gem,
            "Currency" => Rarity::Currency,
            "Divination Card" => Rarity::DivinationCard,
            "Quest" => Rarity::Quest,
            other => Rarity::Other(other.to_string()),
        }
    }

    /// True for Normal, Magic, Rare and Unique: rarities that can carry modifiers.
    pub fn is_gear(&self) -> bool {
        matches!(self, Rarity::Normal | Rarity::Magic | Rarity::Rare | Rarity::Unique)
    }
}

/// Where a modifier comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModKind {
    Implicit,
    Explicit,
    Crafted,
    Fractured,
    Enchant,
    /// PoE2 rune / soul core / augment bonus.
    Rune,
    /// PoE2 desecrated modifier.
    Desecrated,
    Scourge,
    Crucible,
    Veiled,
    /// A modifier that replaced one of a unique's own: PoE1 Foulborn, PoE2 Vaal cultivation.
    Mutated,
}

impl ModKind {
    /// Short lowercase label (`implicit`, `crafted`...).
    pub fn label(self) -> &'static str {
        match self {
            ModKind::Implicit => "implicit",
            ModKind::Explicit => "explicit",
            ModKind::Crafted => "crafted",
            ModKind::Fractured => "fractured",
            ModKind::Enchant => "enchant",
            ModKind::Rune => "rune",
            ModKind::Desecrated => "desecrated",
            ModKind::Scourge => "scourge",
            ModKind::Crucible => "crucible",
            ModKind::Veiled => "veiled",
            ModKind::Mutated => "mutated",
        }
    }

    fn from_suffix(s: &str) -> Option<ModKind> {
        Some(match s {
            "implicit" => ModKind::Implicit,
            "crafted" => ModKind::Crafted,
            "fractured" => ModKind::Fractured,
            "enchant" => ModKind::Enchant,
            "rune" | "augment" => ModKind::Rune,
            "desecrated" => ModKind::Desecrated,
            "scourge" => ModKind::Scourge,
            "crucible" => ModKind::Crucible,
            "veiled" => ModKind::Veiled,
            "mutated" => ModKind::Mutated,
            _ => return None,
        })
    }
}

/// Prefix or suffix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Affix {
    Prefix,
    Suffix,
}

/// Influence types of PoE1 items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Influence {
    Shaper,
    Elder,
    Crusader,
    Hunter,
    Redeemer,
    Warlord,
    SearingExarch,
    EaterOfWorlds,
}

impl Influence {
    /// Every influence, in display order.
    pub const ALL: [Influence; 8] = [
        Influence::Shaper,
        Influence::Elder,
        Influence::Crusader,
        Influence::Hunter,
        Influence::Redeemer,
        Influence::Warlord,
        Influence::SearingExarch,
        Influence::EaterOfWorlds,
    ];

    /// Name as written in the game (`Searing Exarch`).
    pub fn label(self) -> &'static str {
        match self {
            Influence::Shaper => "Shaper",
            Influence::Elder => "Elder",
            Influence::Crusader => "Crusader",
            Influence::Hunter => "Hunter",
            Influence::Redeemer => "Redeemer",
            Influence::Warlord => "Warlord",
            Influence::SearingExarch => "Searing Exarch",
            Influence::EaterOfWorlds => "Eater of Worlds",
        }
    }

    fn from_flag_line(line: &str) -> Option<Influence> {
        let name = line.strip_suffix(" Item")?;
        Influence::ALL.into_iter().find(|i| i.label() == name)
    }
}

/// Rolled range of one number, from the advanced copy format (`+92(85-99)`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RollRange {
    pub min: f64,
    pub max: f64,
}

/// Details from a `{ ... }` annotation line of the advanced copy format.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModInfo {
    /// Modifier name, e.g. `of the Maelstrom`.
    pub name: Option<String>,
    /// Prefix or suffix, when stated.
    pub affix: Option<Affix>,
    /// Tier (1 is best).
    pub tier: Option<u32>,
    /// Crafting bench rank.
    pub rank: Option<u32>,
    /// Tags such as `Elemental`, `Resistance`.
    pub tags: Vec<String>,
    /// `Unique Modifier` header.
    pub unique: bool,
    /// Eldritch implicit owner, when the header names one.
    pub eldritch: Option<Influence>,
    /// Eldritch implicit tier name (`Greater`, `Perfect`...).
    pub eldritch_tier: Option<String>,
    /// What else the header says after the tags.
    pub note: Option<String>,
    /// `22% Increased` at the end of the header: how much catalysts and modifiers such as
    /// "increased Explicit Resistance Modifier magnitudes" add to what was rolled. The numbers
    /// under the header come without it.
    #[serde(default)]
    pub increased: Option<f64>,
    /// The header text without braces.
    pub header: String,
}

/// One modifier (one trade stat) of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Modifier {
    /// Source of the modifier.
    pub kind: ModKind,
    /// Text as shown by the simple copy format (roll ranges removed, see [`ModInfo::increased`]);
    /// multi-line stats use `\n`.
    pub text: String,
    /// Every number in `text`, in order.
    pub values: Vec<f64>,
    /// Roll range for each entry of `values`, when the advanced format provided one.
    pub ranges: Vec<Option<RollRange>>,
    /// The text with the numbers that were rolled, where something on the item increases them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled: Option<String>,
    /// Advanced-format annotation, shared by all modifiers under the same `{ ... }` line.
    pub info: Option<ModInfo>,
    /// Index of the annotation group (or section line group) this modifier came from.
    pub group: usize,
    /// Trade stat match, `None` when the stats document has no such text.
    pub stat: Option<StatMatch>,
}

impl Modifier {
    /// True when a trade stat id was found.
    pub fn matched(&self) -> bool {
        self.stat.is_some()
    }

    /// The stat a search for this modifier asks for. None when the site does not list it, or only for
    /// other kinds of modifiers.
    pub fn searched(&self) -> Option<&StatMatch> {
        self.stat.as_ref().filter(|s| !s.foreign)
    }
}

/// Level and attribute requirements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Requirements {
    pub level: Option<u32>,
    pub strength: Option<u32>,
    pub dexterity: Option<u32>,
    pub intelligence: Option<u32>,
}

/// Sockets of an item.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Sockets {
    /// Linked groups as written, e.g. `["R-G-B", "B"]` (PoE1) or `["S", "S"]` (PoE2).
    pub groups: Vec<String>,
    /// Total number of sockets.
    pub count: u32,
    /// Size of the largest linked group (PoE1; 1 for PoE2 items).
    pub links: u32,
    /// Number of PoE2 rune sockets (`S`).
    pub rune_sockets: u32,
    /// Number of PoE2 gem support sockets (`G`), on skill gems.
    pub gem_sockets: u32,
}

/// Socket colour counts of a PoE1 item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SocketColours {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub white: u32,
    /// Abyssal sockets.
    pub abyss: u32,
}

impl Sockets {
    /// Counts sockets per colour (`R`, `G`, `B`, `W`, `A`). Meaningful for PoE1 items only: PoE2 uses
    /// `S` for rune sockets and `G` for gem support sockets.
    pub fn colours(&self) -> SocketColours {
        let mut c = SocketColours::default();
        for s in self.groups.iter().flat_map(|g| g.split('-')) {
            match s {
                "R" => c.red += 1,
                "G" => c.green += 1,
                "B" => c.blue += 1,
                "W" => c.white += 1,
                "A" => c.abyss += 1,
                _ => {}
            }
        }
        c
    }
}

/// Defensive properties.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Defences {
    pub armour: Option<f64>,
    pub evasion: Option<f64>,
    pub energy_shield: Option<f64>,
    /// PoE1 Ward / PoE2 Runic Ward.
    pub ward: Option<f64>,
    /// Chance to block, in percent.
    pub block: Option<f64>,
    /// PoE2 Spirit.
    pub spirit: Option<f64>,
}

impl Defences {
    /// True when no defensive property is present.
    pub fn is_empty(&self) -> bool {
        *self == Defences::default()
    }
}

/// A damage range of a weapon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamageRange {
    pub min: f64,
    pub max: f64,
    /// `physical`, `fire`, `cold`, `lightning`, `chaos`, or `elemental` when the game did not say.
    pub element: String,
}

impl DamageRange {
    /// Average hit.
    pub fn average(&self) -> f64 {
        (self.min + self.max) / 2.0
    }
}

/// Weapon properties.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct WeaponStats {
    pub physical: Option<DamageRange>,
    pub elemental: Vec<DamageRange>,
    pub chaos: Option<DamageRange>,
    pub attacks_per_second: Option<f64>,
    /// Critical strike / hit chance in percent.
    pub crit_chance: Option<f64>,
    /// PoE2 crossbow reload time in seconds.
    pub reload_time: Option<f64>,
}

/// Damage-per-second summary of a weapon.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct DpsSummary {
    pub physical: f64,
    pub elemental: f64,
    pub chaos: f64,
    pub total: f64,
    pub attacks_per_second: f64,
}

impl WeaponStats {
    /// Computes pDPS / eDPS / chaos DPS / total DPS. `None` without attack speed.
    pub fn dps(&self) -> Option<DpsSummary> {
        let aps = self.attacks_per_second?;
        let round = |v: f64| (v * 10.0).round() / 10.0;
        let physical = self.physical.as_ref().map_or(0.0, DamageRange::average) * aps;
        let elemental = self.elemental.iter().map(DamageRange::average).sum::<f64>() * aps;
        let chaos = self.chaos.as_ref().map_or(0.0, DamageRange::average) * aps;
        Some(DpsSummary {
            physical: round(physical),
            elemental: round(elemental),
            chaos: round(chaos),
            total: round(physical + elemental + chaos),
            attacks_per_second: aps,
        })
    }
}

/// Skill gem details.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GemInfo {
    pub level: Option<u32>,
    /// Gem tags from the first property line (`Attack, Projectile, AoE`).
    pub tags: Vec<String>,
    pub transfigured: bool,
    pub vaal: bool,
    /// Experience text as written, e.g. `127,372/554,379`.
    pub experience: Option<String>,
    /// PoE1 `Imbued`: the gem carries a support of its own (`Supported by Level 1 Knockback`).
    #[serde(default)]
    pub imbued: bool,
}

impl GemInfo {
    /// Progress to the next level in percent (the trade site's `Gem Experience %`), from `experience`.
    pub fn experience_percent(&self) -> Option<f64> {
        let (have, need) = self.experience.as_deref()?.split_once('/')?;
        let (have, need) = (num(have)?, num(need)?);
        (need > 0.0).then(|| (have / need * 1000.0).round() / 10.0)
    }
}

/// Map (PoE1) / waystone (PoE2) / logbook area properties.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MapInfo {
    pub tier: Option<u32>,
    pub quantity: Option<i32>,
    pub rarity: Option<i32>,
    pub pack_size: Option<i32>,
    pub more_maps: Option<i32>,
    pub more_scarabs: Option<i32>,
    pub more_currency: Option<i32>,
    pub more_cards: Option<i32>,
    /// PoE1 `Atlas Drops` / PoE2 `Waystone Drop Chance`.
    pub drop_chance: Option<i32>,
    /// PoE2 `Revives Available`.
    pub revives: Option<i32>,
    /// PoE2 `Monster Effectiveness` / `Magic Monsters`.
    pub magic_monsters: Option<i32>,
    /// PoE2 `Rare Monsters`.
    pub rare_monsters: Option<i32>,
    pub monster_level: Option<u32>,
    /// `Map Area: Necropolis` on blighted maps.
    pub area: Option<String>,
    /// The unique a Valdo map pays out, from `Reward: Foil The Dancing Dervish`.
    pub reward: Option<String>,
    pub blighted: bool,
    pub blight_ravaged: bool,
}

/// Stack size of a stackable item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackSize {
    pub count: u32,
    pub max: u32,
}

/// Boolean states of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ItemFlags {
    pub corrupted: bool,
    pub twice_corrupted: bool,
    pub mirrored: bool,
    pub unidentified: bool,
    pub split: bool,
    pub synthesised: bool,
    pub fractured: bool,
    pub veiled: bool,
    /// PoE2 `Sanctified`.
    pub sanctified: bool,
    /// PoE1 Foulborn unique, PoE2 cultivated Vaal unique: some of its modifiers were replaced.
    pub foulborn: bool,
    /// PoE1 `Vestigial` item: its implicit modifier was replaced.
    #[serde(default)]
    pub vestigial: bool,
    /// Name carried the `Superior` prefix.
    pub superior: bool,
    /// Relic / foil unique.
    pub relic: bool,
    pub unmodifiable: bool,
    /// Has at least one bench-crafted modifier.
    pub crafted: bool,
    /// PoE2: has at least one desecrated modifier.
    pub desecrated: bool,
    /// PoE1: has Crucible passive tree modifiers.
    pub crucible: bool,
    /// PoE1: has Scourge modifiers.
    pub scourged: bool,
}

/// Parsed `Note:` price, e.g. `~b/o 5 chaos`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceNote {
    /// `b/o` or `price`.
    pub kind: String,
    pub amount: f64,
    /// Currency tag as written (`chaos`, `divine`...).
    pub currency: String,
}

/// Which kind of flask-like item this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlaskKind {
    Flask,
    Charm,
    Tincture,
}

/// Flask / charm / tincture properties.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlaskInfo {
    pub kind: FlaskKind,
    /// Effect duration in seconds.
    pub duration: Option<f64>,
    pub charges_per_use: Option<u32>,
    pub max_charges: Option<u32>,
    pub current_charges: Option<u32>,
    /// Life / mana recovered, when stated.
    pub recovery: Option<String>,
}

/// Heist contract / blueprint details.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HeistInfo {
    pub client: Option<String>,
    pub target: Option<String>,
    /// Required job and level, e.g. `("Counter-Thaumaturgy", 5)`.
    pub jobs: Vec<(String, u32)>,
    pub wings_revealed: Option<String>,
    pub escape_routes_revealed: Option<String>,
    /// `Reward Rooms Revealed: 3/21`, as written.
    pub reward_rooms_revealed: Option<String>,
    /// Contract objective value from the target line: `Moderate Value`, `High Value`, `Precious`, `Priceless`.
    pub target_value: Option<String>,
}

/// Splits a `revealed/total` property such as `1/3`.
pub fn parse_fraction(text: &str) -> Option<(u32, u32)> {
    let (a, b) = text.split_once('/')?;
    Some((uint(a)?, uint(b)?))
}

impl HeistInfo {
    /// `(revealed, total)` wings of a blueprint.
    pub fn wings(&self) -> Option<(u32, u32)> {
        self.wings_revealed.as_deref().and_then(parse_fraction)
    }

    /// `(revealed, total)` escape routes of a blueprint.
    pub fn escape_routes(&self) -> Option<(u32, u32)> {
        self.escape_routes_revealed.as_deref().and_then(parse_fraction)
    }

    /// `(revealed, total)` reward rooms of a blueprint.
    pub fn reward_rooms(&self) -> Option<(u32, u32)> {
        self.reward_rooms_revealed.as_deref().and_then(parse_fraction)
    }
}

/// Inscribed Ultimatum details.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct UltimatumInfo {
    /// `Challenge:` text, e.g. `Stand in the Stone Circles`.
    pub challenge: Option<String>,
    /// `Reward:` text, e.g. `Doubles sacrificed Currency` or a unique's name.
    pub reward: Option<String>,
    /// Sacrificed item from `Requires Sacrifice:`, without the count.
    pub sacrifice: Option<String>,
    /// Count from `Requires Sacrifice: Chaos Orb x7`.
    pub sacrifice_count: Option<u32>,
}

/// Forbidden Sanctum run state of a Forbidden Tome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SanctumInfo {
    pub resolve: Option<u32>,
    pub max_resolve: Option<u32>,
    pub inspiration: Option<u32>,
    pub aureus: Option<u32>,
}

/// One room of a Chronicle of Atzoatl.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempleRoom {
    /// Room as written, e.g. `Locus of Corruption (Tier 3)` or `Apex of Atzoatl`.
    pub name: String,
    pub tier: Option<u32>,
    /// False for rooms under `Obstructed Rooms:`.
    pub open: bool,
}

/// One area of an expedition logbook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogbookArea {
    pub area: String,
    pub faction: Option<String>,
    /// Implicit modifier texts of this area.
    pub mods: Vec<String>,
}

/// Cluster jewel enchant summary.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClusterJewelInfo {
    /// `Adds N Passive Skills`.
    pub passives: Option<u32>,
    pub jewel_sockets: Option<u32>,
    /// What the small passives grant.
    pub small_passive_grants: Vec<String>,
    /// Added notables (`1 Added Passive Skill is X`).
    pub notables: Vec<String>,
}

/// A `Key: Value` property line kept verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Property {
    pub name: String,
    pub value: String,
    /// The value carried an `(augmented)` marker.
    pub augmented: bool,
}

/// A fully parsed item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParsedItem {
    pub game: Game,
    /// The original clipboard text.
    pub raw: String,
    /// True when the text used the advanced (Ctrl+Alt+C) format.
    pub advanced: bool,
    /// `Item Class:` value as written (plural, e.g. `Body Armours`).
    pub item_class: Option<String>,
    pub rarity: Rarity,
    /// Rare / unique name. `None` for normal, magic and unidentified items.
    pub name: Option<String>,
    /// Header line of a magic item, including its affixes.
    pub magic_name: Option<String>,
    /// Base type as the trade API knows it (the `type` search value).
    pub base_type: String,
    /// Trade discriminator of the base type or unique (`alt_x`, `map`...).
    pub discriminator: Option<String>,
    /// True when `base_type` (or the unique) was found in the items document.
    pub known: bool,
    /// Trade category option id (`armour.chest`, `weapon.bow`...), from the item class.
    pub category: Option<String>,
    pub item_level: Option<u32>,
    pub requirements: Requirements,
    pub quality: Option<i32>,
    /// Alternate quality type, e.g. `Resistance Modifiers`.
    pub quality_type: Option<String>,
    pub sockets: Option<Sockets>,
    pub defences: Defences,
    pub weapon: Option<WeaponStats>,
    pub gem: Option<GemInfo>,
    pub map: Option<MapInfo>,
    /// `Area Level:` of logbooks, contracts, blueprints, chronicles.
    pub area_level: Option<u32>,
    pub stack_size: Option<StackSize>,
    pub influences: Vec<Influence>,
    pub flags: ItemFlags,
    /// Text after `Note:`.
    pub note: Option<String>,
    pub price_note: Option<PriceNote>,
    pub flask: Option<FlaskInfo>,
    pub heist: Option<HeistInfo>,
    pub logbook: Vec<LogbookArea>,
    pub cluster_jewel: Option<ClusterJewelInfo>,
    /// Inscribed Ultimatum challenge, sacrifice and reward.
    pub ultimatum: Option<UltimatumInfo>,
    /// Forbidden Tome run state, when the text states it.
    pub sanctum: Option<SanctumInfo>,
    /// Rooms of a Chronicle of Atzoatl.
    pub temple: Vec<TempleRoom>,
    /// `Memory Strands:` of a PoE1 base item.
    pub memory_strands: Option<u32>,
    /// `Talisman Tier:` of a PoE1 talisman.
    pub talisman_tier: Option<u32>,
    /// `Monster Category:` of a PoE1 corpse (`Demon`, `Beast`...).
    pub corpse_type: Option<String>,
    /// `Stored Experience:` of a Facetor's Lens.
    pub stored_experience: Option<f64>,
    /// PoE2 `Unidentified (Tier 4)`: the tier of an unidentified item.
    pub unidentified_tier: Option<u32>,
    /// Foil colour from `Foil Unique (Celestial Aureate)`; `None` for the default rainbow foil.
    pub foil_variation: Option<String>,
    /// Every `Key: Value` line of the property sections, verbatim.
    pub properties: Vec<Property>,
    pub modifiers: Vec<Modifier>,
    /// Pseudo totals computed from `modifiers`.
    pub pseudos: Vec<PseudoStat>,
    /// Sections that were not understood (flavour text, usage hints...).
    pub other_text: Vec<String>,
    /// Bulk exchange id from the static document, when the item is listed there.
    pub exchange_id: Option<String>,
}

impl ParsedItem {
    /// True for weapons (by trade category, or by having weapon properties).
    pub fn is_weapon(&self) -> bool {
        self.category.as_deref().map(is_weapon_category).unwrap_or(self.weapon.is_some())
    }

    /// True for armour pieces whose defences are local.
    pub fn is_armour(&self) -> bool {
        self.category.as_deref().map(is_armour_category).unwrap_or(!self.defences.is_empty() && self.weapon.is_none())
    }

    /// Weapon DPS summary, when the item is a weapon.
    pub fn dps(&self) -> Option<DpsSummary> {
        self.weapon.as_ref().and_then(WeaponStats::dps)
    }

    /// What the trade site multiplies the item's armour, evasion, energy shield, ward and
    /// physical damage with before it compares them with a filter: it values items as they
    /// would be at 20% quality, so a bound taken from the item as it is would be too low and
    /// find worse items. Above 1 only for items under 20% quality.
    ///
    /// Checked against the site's own numbers (`extended` of a listing) in December 2026:
    /// Path of Exile does it to corrupted items too, Path of Exile 2 does not. Sanctified items
    /// were not checked; they cannot be changed either, and a bound too low still finds them.
    pub fn max_quality_factor(&self) -> f64 {
        const MAX: f64 = 20.0;
        let fixed = self.game == Game::Poe2 && (self.flags.corrupted || self.flags.mirrored || self.flags.sanctified);
        let unaffected = self.modifiers.iter().any(|m| m.text.starts_with("Quality does not increase"));
        let quality = f64::from(self.quality.unwrap_or(0).max(0));
        if fixed || unaffected || quality >= MAX || self.quality_type.is_some() || !(self.is_armour() || self.is_weapon()) {
            return 1.0;
        }
        (1.0 + MAX / 100.0) / (1.0 + quality / 100.0)
    }

    /// The item level a buyer asks for: above the level of the highest modifier of its class it
    /// makes no difference.
    pub fn useful_item_level(&self) -> Option<u32> {
        let cat = self.category.as_deref().unwrap_or("");
        let equipment = ["weapon", "armour", "accessory", "jewel"].iter().any(|c| cat.starts_with(c));
        let top = match self.game {
            Game::Poe1 if cat == "jewel.cluster" => 84,
            Game::Poe1 if cat == "flask" => 85,
            Game::Poe1 if equipment => 86,
            Game::Poe2 if cat.starts_with("flask") => 83,
            Game::Poe2 if matches!(cat, "weapon.wand" | "weapon.staff") => 80,
            Game::Poe2 if equipment => 82,
            _ => u32::MAX,
        };
        self.item_level.map(|l| l.min(top))
    }

    /// Name to show: unique/rare name, magic name, or the base type.
    pub fn display_name(&self) -> &str {
        self.name.as_deref().or(self.magic_name.as_deref()).unwrap_or(&self.base_type)
    }

    /// True for currency, fragments, cards and other stackables that are priced on the bulk exchange.
    pub fn is_bulk(&self) -> bool {
        if self.exchange_id.is_none() {
            return false;
        }
        match self.rarity {
            Rarity::Currency | Rarity::DivinationCard => true,
            Rarity::Normal => {
                let fragment = self.item_class.as_deref().is_some_and(|c| c == "Map Fragments" || c == "Misc Map Items");
                fragment || (self.modifiers.iter().all(|m| m.kind == ModKind::Implicit) && !self.flags.corrupted)
            }
            _ => false,
        }
    }

    /// Modifiers of one kind.
    pub fn mods_of(&self, kind: ModKind) -> impl Iterator<Item = &Modifier> {
        self.modifiers.iter().filter(move |m| m.kind == kind)
    }
}

const SEPARATOR: &str = "--------";
const UNUSABLE: &str = "You cannot use this item. Its stats will be ignored";

fn num(s: &str) -> Option<f64> {
    let s = s.trim();
    let end = s
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || c == ',' || ((c == '+' || c == '-') && i == 0)))
        .map_or(s.len(), |(i, _)| i);
    s[..end].replace(',', "").trim_start_matches('+').parse().ok()
}

fn int(s: &str) -> Option<i32> {
    num(s).map(|v| v.round() as i32)
}

fn uint(s: &str) -> Option<u32> {
    num(s).filter(|v| *v >= 0.0).map(|v| v.round() as u32)
}

/// Splits a trailing ` (kind)` marker off a modifier line.
fn split_suffix(line: &str) -> (&str, Option<ModKind>) {
    if let Some(open) = line.rfind(" (")
        && let Some(inner) = line[open + 2..].strip_suffix(')')
        && let Some(kind) = ModKind::from_suffix(inner)
    {
        return (line[..open].trim_end(), Some(kind));
    }
    (line, None)
}

fn is_dash(c: char) -> bool {
    matches!(c, '—' | '–' | '\u{FFFD}')
}

/// How the advanced format marks a line whose numbers nothing on the item increases.
const UNSCALABLE: &str = "Unscalable Value";

/// Removes the ` — Unscalable Value` marker and empty `()` pairs of the advanced format.
fn clean_mod_line(line: &str) -> String {
    let mut s = line.trim().to_string();
    if let Some(pos) = s.find(UNSCALABLE) {
        let head = s[..pos].trim_end();
        let head = head.trim_end_matches(is_dash).trim_end();
        s = head.to_string();
    }
    s.replace("()", "").trim().to_string()
}

/// Extracts roll ranges (`92(85-99)`) from an advanced-format line.
/// Returns the plain line and the ranges in order of appearance of annotated numbers.
fn strip_ranges(line: &str) -> (String, Vec<(usize, RollRange)>) {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut ranges = Vec::new();
    let mut numbers_seen = 0usize;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == ',') {
                i += 1;
            }
            // Do not swallow a sentence-ending dot.
            while i > start && (chars[i - 1] == '.' || chars[i - 1] == ',') {
                i -= 1;
            }
            out.extend(&chars[start..i]);
            let fresh = start == 0 || !chars[start - 1].is_alphanumeric();
            if fresh {
                numbers_seen += 1;
            }
            if i < chars.len()
                && chars[i] == '('
                && let Some(close) = chars[i..].iter().position(|&c| c == ')')
            {
                let inner: String = chars[i + 1..i + close].iter().collect();
                if let Some(range) = parse_range(&inner) {
                    if fresh {
                        ranges.push((numbers_seen - 1, range));
                    }
                    i += close + 1;
                }
            }
        } else if c == '(' && i > 0 && (chars[i - 1].is_alphabetic() || chars[i - 1] == '\'') {
            // `Summoned Skeletons(...)`, `Cadiro(Cadiro-Victario)`: alternatives listed by the advanced format.
            match chars[i..].iter().position(|&c| c == ')') {
                Some(close) => i += close + 1,
                None => {
                    out.push(c);
                    i += 1;
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    (out, ranges)
}

fn parse_range(inner: &str) -> Option<RollRange> {
    let valid = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '+');
    if !valid(inner) {
        return None;
    }
    // Find the separating '-' that is not a leading sign.
    let bytes: Vec<char> = inner.chars().collect();
    for i in 1..bytes.len() {
        if bytes[i] == '-' && bytes[i - 1].is_ascii_digit() {
            let a: String = bytes[..i].iter().collect();
            let b: String = bytes[i + 1..].iter().collect();
            let (a, b) = (a.parse::<f64>().ok()?, b.parse::<f64>().ok()?);
            return Some(RollRange { min: a.min(b), max: a.max(b) });
        }
    }
    let v = inner.parse::<f64>().ok()?;
    Some(RollRange { min: v, max: v })
}

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = s.find(open)? + open.len();
    let end = s[start..].find(close)? + start;
    Some(&s[start..end])
}

/// `22% Increased`, the last part of some modifier headers.
fn increase(part: &str) -> Option<f64> {
    let (number, word) = part.split_once("% ")?;
    let percent: f64 = number.trim().parse().ok().filter(|p: &f64| p.is_finite())?;
    match word.trim() {
        "Increased" => Some(percent),
        "Reduced" => Some(-percent),
        _ => None,
    }
}

/// A rolled number once `percent` is added. The game cuts off what is left over: 33 increased by
/// 22% is 40. Numbers with decimals keep two, which is as many as it shows.
fn increase_roll(value: f64, percent: f64, decimals: bool) -> f64 {
    let step = if decimals { 100.0 } else { 1.0 };
    let exact = value * (100.0 + percent) / 100.0 * step;
    (exact + 1e-6 * exact.signum()).trunc() / step
}

/// Parses a `{ ... }` annotation line. Returns the modifier kind it implies and its details.
fn parse_header(line: &str) -> (ModKind, ModInfo) {
    let inner = line.trim().trim_start_matches('{').trim_end_matches('}').trim();
    let mut parts = inner.split(is_dash).map(str::trim);
    let main = parts.next().unwrap_or("");
    let mut info = ModInfo { header: inner.to_string(), ..ModInfo::default() };
    let mut tagged = false;
    for part in parts.filter(|p| !p.is_empty()) {
        if let Some(percent) = increase(part) {
            info.increased = Some(percent);
        } else if !tagged {
            tagged = true;
            info.tags = part.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        } else if info.note.is_none() {
            info.note = Some(part.to_string());
        }
    }
    info.name = between(main, "\"", "\"").map(str::to_string);
    info.tier = between(main, "(Tier: ", ")").and_then(uint);
    info.rank = between(main, "(Rank: ", ")").and_then(uint);
    let descr = main.split('"').next().unwrap_or(main);
    if descr.contains("Prefix") {
        info.affix = Some(Affix::Prefix);
    } else if descr.contains("Suffix") {
        info.affix = Some(Affix::Suffix);
    }
    info.unique = descr.contains("Unique Modifier");
    let kind = if descr.contains("Implicit") {
        if descr.contains("Searing Exarch") {
            info.eldritch = Some(Influence::SearingExarch);
        } else if descr.contains("Eater of Worlds") {
            info.eldritch = Some(Influence::EaterOfWorlds);
        }
        if info.eldritch.is_some() {
            info.eldritch_tier = between(main, "(", ")").map(str::to_string);
        }
        ModKind::Implicit
    } else if descr.contains("Enhancement") || descr.contains("Enchant") {
        ModKind::Enchant
    } else if descr.contains("Crafted") {
        ModKind::Crafted
    } else if descr.contains("Fractured") {
        ModKind::Fractured
    } else if descr.contains("Desecrated") {
        ModKind::Desecrated
    } else if descr.contains("Veiled") {
        ModKind::Veiled
    } else if descr.contains("Scourge") {
        ModKind::Scourge
    } else if descr.contains("Crucible") {
        ModKind::Crucible
    } else if descr.contains("Foulborn") || descr.contains("Mutated") || descr.contains("Vaal Unique") {
        // What a Vaal Cultivation Orb put on a unique is headed `Vaal Unique Modifier`.
        ModKind::Mutated
    } else {
        ModKind::Explicit
    };
    (kind, info)
}

/// `Foil Unique (Verdant)` / `Relic Unique (...)`: `Some(variation)` when the line is a foil marker.
fn foil_line(line: &str) -> Option<Option<&str>> {
    let rest = line.strip_prefix("Foil Unique").or_else(|| line.strip_prefix("Relic Unique"))?;
    if rest.is_empty() {
        return Some(None);
    }
    let inner = rest.strip_prefix(" (")?.strip_suffix(')')?;
    Some(Some(inner))
}

/// PoE2 `Unidentified (Tier 4)`.
fn unidentified_tier(line: &str) -> Option<u32> {
    line.strip_prefix("Unidentified (Tier ")?.strip_suffix(')')?.parse().ok()
}

fn is_reminder(line: &str) -> bool {
    line.starts_with('(') && line.ends_with(')')
}

fn parse_damage(value: &str, default_element: &str) -> Vec<DamageRange> {
    let mut out = Vec::new();
    for part in value.split(", ") {
        let part = part.trim();
        let (range, rest) = part.split_once(' ').unwrap_or((part, ""));
        let Some((a, b)) = range.split_once('-') else { continue };
        let (Some(min), Some(max)) = (num(a), num(b)) else { continue };
        let tag = rest.trim().trim_start_matches('(').trim_end_matches(')');
        let element = match tag {
            "fire" | "cold" | "lightning" | "chaos" | "physical" => tag,
            _ => default_element,
        };
        out.push(DamageRange { min, max, element: element.to_string() });
    }
    out
}

fn parse_sockets(value: &str) -> Sockets {
    let groups: Vec<String> = value.split_whitespace().map(str::to_string).collect();
    let mut s = Sockets::default();
    for g in &groups {
        let n = g.split('-').filter(|x| !x.is_empty()).count() as u32;
        s.count += n;
        s.links = s.links.max(n);
        s.rune_sockets += g.split('-').filter(|x| *x == "S").count() as u32;
        s.gem_sockets += g.split('-').filter(|x| *x == "G").count() as u32;
    }
    s.groups = groups;
    s
}

fn parse_price_note(note: &str) -> Option<PriceNote> {
    let rest = note.strip_prefix('~')?;
    let mut it = rest.split_whitespace();
    let kind = it.next()?;
    if kind != "b/o" && kind != "price" {
        return None;
    }
    let amount_raw = it.next()?;
    let amount = match amount_raw.split_once('/') {
        Some((a, b)) => a.parse::<f64>().ok()? / b.parse::<f64>().ok().filter(|v| *v != 0.0)?,
        None => amount_raw.parse::<f64>().ok()?,
    };
    let currency = it.next()?.to_string();
    Some(PriceNote { kind: kind.to_string(), amount, currency })
}

fn strip_tier(name: &str) -> (String, Option<u32>) {
    if let Some(open) = name.rfind(" (Tier ")
        && let Some(tier) = name[open + 7..].strip_suffix(')').and_then(uint)
    {
        return (name[..open].to_string(), Some(tier));
    }
    (name.to_string(), None)
}

/// Consecutive modifier lines sharing a kind and annotation.
struct Run {
    kind: ModKind,
    info: Option<ModInfo>,
    lines: Vec<RunLine>,
}

struct RunLine {
    /// The line without roll ranges and markers.
    text: String,
    /// The range of some of its numbers, counted from 0.
    ranges: Vec<(usize, RollRange)>,
    /// Marked `Unscalable Value`: nothing increases it.
    fixed: bool,
}

struct Builder<'a> {
    data: &'a GameData,
    item: ParsedItem,
}

/// Parses clipboard item text into a [`ParsedItem`], matching its modifiers against `data`.
///
/// Both the simple (Ctrl+C) and advanced (Ctrl+Alt+C) formats are accepted. Unknown sections are
/// kept in [`ParsedItem::other_text`] and never fail the parse.
pub fn parse_item(text: &str, game: Game, data: &GameData) -> Result<ParsedItem, ParseError> {
    // The game hides a zero-width space in some names (`Supported by Level 1 \u{200b}Bloodlust`).
    let text = text.replace('\u{200b}', "");
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r').trim()).collect();
    if lines.iter().all(|l| l.is_empty()) {
        return Err(ParseError::Empty);
    }
    let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
    for line in lines {
        if line == SEPARATOR {
            sections.push(Vec::new());
        } else if !line.is_empty() {
            sections.last_mut().expect("at least one section").push(line);
        }
    }
    sections.retain(|s| !s.is_empty());
    // "You cannot use this item" splits the header in two sections; glue them back.
    if let Some(first) = sections.first_mut()
        && first.contains(&UNUSABLE)
    {
        first.retain(|l| *l != UNUSABLE);
        let only_meta = first.iter().all(|l| l.starts_with("Item Class:") || l.starts_with("Rarity:"));
        if only_meta && sections.len() > 1 {
            let next = sections.remove(1);
            sections[0].extend(next);
        }
    }

    let header = sections.first().ok_or(ParseError::Empty)?;
    let mut item_class = None;
    let mut rarity = None;
    let mut names: Vec<&str> = Vec::new();
    for line in header {
        if let Some(v) = line.strip_prefix("Item Class: ") {
            item_class = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Rarity: ") {
            rarity = Some(Rarity::parse(v.trim()));
        } else {
            names.push(line);
        }
    }
    let rarity = rarity.ok_or(ParseError::NotAnItem)?;
    if names.is_empty() {
        return Err(ParseError::MissingName);
    }

    let item = ParsedItem {
        game,
        raw: text.to_string(),
        advanced: sections.iter().skip(1).any(|s| s.iter().any(|l| l.starts_with("{ "))),
        item_class,
        rarity,
        name: None,
        magic_name: None,
        base_type: String::new(),
        discriminator: None,
        known: false,
        category: None,
        item_level: None,
        requirements: Requirements::default(),
        quality: None,
        quality_type: None,
        sockets: None,
        defences: Defences::default(),
        weapon: None,
        gem: None,
        map: None,
        area_level: None,
        stack_size: None,
        influences: Vec::new(),
        flags: ItemFlags::default(),
        note: None,
        price_note: None,
        flask: None,
        heist: None,
        logbook: Vec::new(),
        cluster_jewel: None,
        ultimatum: None,
        sanctum: None,
        temple: Vec::new(),
        memory_strands: None,
        talisman_tier: None,
        corpse_type: None,
        stored_experience: None,
        unidentified_tier: None,
        foil_variation: None,
        properties: Vec::new(),
        modifiers: Vec::new(),
        pseudos: Vec::new(),
        other_text: Vec::new(),
        exchange_id: None,
    };
    let mut b = Builder { data, item };

    // Flags first: the name handling needs to know about `Unidentified`. What a divination card
    // says about corruption or influence is about its reward.
    let card = b.item.rarity == Rarity::DivinationCard;
    for line in sections[1..].iter().flatten().filter(|l| !card || l.starts_with("Note: ")) {
        b.flag_line(line);
    }
    b.names(&names);
    let zone_end = b.structure(&sections);
    b.finish_names(&sections);
    b.item.category = b.item.item_class.as_deref().and_then(|c| trade_category(game, c, &b.item.base_type)).map(str::to_string);
    if b.item.category.is_none() {
        // No (or unknown) item class: fall back to the coarse group of the items document.
        let entry = data.base_type(&b.item.base_type);
        let coarse = entry.map(|e| e.category.as_str()).filter(|c| matches!(*c, "weapon" | "armour" | "accessory" | "gem" | "jewel" | "flask" | "card"));
        b.item.category = coarse.map(str::to_string);
    }
    b.modifiers(&sections, zone_end);
    b.derive();
    let special_map = b.item.map.as_ref().is_some_and(|m| m.blighted || m.blight_ravaged);
    if !special_map {
        let header_line = names[names.len() - 1].trim_start_matches("Superior ");
        b.item.exchange_id = data
            .static_by_name(header_line)
            .or_else(|| data.static_by_name(&b.item.base_type))
            .map(|s| s.id.clone());
    }
    Ok(b.item)
}

impl Builder<'_> {
    fn flag_line(&mut self, line: &str) -> bool {
        let f = &mut self.item.flags;
        match line {
            "Corrupted" => f.corrupted = true,
            "Twice Corrupted" => {
                f.corrupted = true;
                f.twice_corrupted = true;
            }
            "Mirrored" => f.mirrored = true,
            "Unidentified" => f.unidentified = true,
            _ if unidentified_tier(line).is_some() => {
                f.unidentified = true;
                self.item.unidentified_tier = unidentified_tier(line);
            }
            "Split" => f.split = true,
            "Synthesised Item" => f.synthesised = true,
            "Fractured Item" => f.fractured = true,
            "Veiled" => f.veiled = true,
            "Sanctified" => f.sanctified = true,
            "Unmodifiable" => f.unmodifiable = true,
            "Scourged" => f.scourged = true,
            "Relic Unique" | "Foil Unique" => f.relic = true,
            _ if foil_line(line).is_some() => {
                f.relic = true;
                self.item.foil_variation = foil_line(line).flatten().map(str::to_string);
            }
            "Foulborn Item" => f.foulborn = true,
            "Transfigured" => self.item.gem.get_or_insert_with(GemInfo::default).transfigured = true,
            "Imbued" => self.item.gem.get_or_insert_with(GemInfo::default).imbued = true,
            _ => {
                if let Some(inf) = Influence::from_flag_line(line) {
                    if !self.item.influences.contains(&inf) {
                        self.item.influences.push(inf);
                    }
                } else if let Some(note) = line.strip_prefix("Note: ") {
                    self.item.price_note = parse_price_note(note.trim());
                    self.item.note = Some(note.trim().to_string());
                } else {
                    return false;
                }
            }
        }
        true
    }

    /// Resolves name and base type from the header lines.
    fn names(&mut self, names: &[&str]) {
        let item = &mut self.item;
        let first = names[0];
        let (name, base_line) = if names.len() >= 2 { (Some(first), names[names.len() - 1]) } else { (None, first) };

        let mut base = base_line.to_string();
        for (prefix, flag) in [("Superior ", 0), ("Synthesised ", 1), ("Vestigial ", 2)] {
            // Only strip when the full line is not itself a known base type.
            if let Some(rest) = base.strip_prefix(prefix).map(str::to_string)
                && self.data.base_type(&base).is_none()
            {
                base = rest;
                match flag {
                    0 => item.flags.superior = true,
                    1 => item.flags.synthesised = true,
                    _ => item.flags.vestigial = true,
                }
            }
        }

        // Maps: `Map (Tier 16)`, `Blighted Map (Tier 13)`, `Blight-ravaged Map (Tier 16)`.
        let (stripped, tier) = strip_tier(&base);
        let is_poe1_map = item.game == Game::Poe1 && tier.is_some();
        if is_poe1_map {
            let map = item.map.get_or_insert_with(MapInfo::default);
            map.tier = tier;
            let mut b = stripped.as_str();
            if let Some(rest) = b.strip_prefix("Blight-ravaged ") {
                map.blight_ravaged = true;
                b = rest;
            } else if let Some(rest) = b.strip_prefix("Blighted ") {
                map.blighted = true;
                b = rest;
            }
            base = b.to_string();
        } else if let Some(t) = tier {
            item.map.get_or_insert_with(MapInfo::default).tier = Some(t);
        }

        if let Some(name) = name {
            let mut name = name.to_string();
            if item.rarity == Rarity::Unique {
                if self.data.unique(&name, None).is_none()
                    && let Some(rest) = name.strip_prefix("Foulborn ")
                {
                    item.flags.foulborn = true;
                    name = rest.to_string();
                }
                if let Some(entry) = self.data.unique(&name, Some(&base)) {
                    item.known = true;
                    item.discriminator = entry.disc.clone();
                    if !entry.base_type.eq_ignore_ascii_case(&base) && self.data.base_type(&base).is_none() {
                        base = entry.base_type.clone();
                    }
                }
            }
            item.name = Some(name);
        }

        let lookup = |b: &str| self.data.base_type(b).or_else(|| self.data.item_by_text(b));
        if let Some(entry) = lookup(&base) {
            item.known = true;
            if item.rarity != Rarity::Unique || item.discriminator.is_none() {
                item.discriminator = entry.disc.clone().or(item.discriminator.take());
            }
            if entry.text.as_deref().is_some_and(|t| t.eq_ignore_ascii_case(&base)) {
                // Transfigured gems and similar: the header shows the display text.
                item.magic_name = Some(base.clone());
            }
            base = entry.base_type.clone();
        } else if item.name.is_none() {
            // Magic items (and anything else with affixes in the name line).
            if let Some(entry) = self.data.base_type_in_name(&base) {
                item.known = true;
                item.discriminator = entry.disc.clone();
                if item.rarity == Rarity::Magic || base != entry.base_type {
                    item.magic_name = Some(base_line.to_string());
                }
                base = entry.base_type.clone();
            }
        }
        if item.rarity == Rarity::Magic && item.magic_name.is_none() {
            item.magic_name = Some(base_line.to_string());
        }
        item.base_type = base;
    }

    /// Vaal gems are listed under their Vaal name, which only appears in a later section.
    fn finish_names(&mut self, sections: &[Vec<&str>]) {
        if self.item.rarity != Rarity::Gem {
            return;
        }
        let vaal_name = format!("Vaal {}", self.item.base_type);
        let has_vaal = sections.iter().skip(1).any(|s| s.len() == 1 && s[0] == vaal_name);
        if has_vaal {
            let gem = self.item.gem.get_or_insert_with(GemInfo::default);
            gem.vaal = true;
            if let Some(entry) = self.data.base_type(&vaal_name) {
                self.item.base_type = entry.base_type.clone();
                self.item.known = true;
            }
        }
    }

    /// Parses property / requirement / socket sections. Returns the index of the last such section.
    fn structure(&mut self, sections: &[Vec<&str>]) -> usize {
        let mut zone_end = 0;
        // Sections up to the one holding `Item Level:` are structural.
        let ilvl_idx = sections.iter().position(|s| s.iter().any(|l| l.starts_with("Item Level: ")));
        let anchors = ["Item Level: ", "Requirements:", "Requires", "Sockets: ", "Monster Level: ", "Stack Size: ", "Area Level: ", "Experience: "];
        for (idx, section) in sections.iter().enumerate().skip(1) {
            // An anchor marked as a modifier (`Monster Level: 85 (implicit)` on blight-ravaged
            // maps), or in a `{ … }` modifier block, is a modifier, not a property.
            let anchored = !section.first().is_some_and(|l| l.starts_with("{ "))
                && section.iter().any(|l| anchors.iter().any(|a| l.starts_with(a)) && split_suffix(l).1.is_none());
            let before_ilvl = ilvl_idx.is_some_and(|i| idx <= i);
            let first_props = idx == 1 && section.iter().any(|l| l.contains(": ") && !l.starts_with("{ ")) && !section.iter().any(|l| split_suffix(l).1.is_some());
            if !(anchored || before_ilvl || first_props) {
                continue;
            }
            // A section with modifier markers is never structural (e.g. enchants before Item Level).
            if section.iter().any(|l| l.starts_with("{ ") || split_suffix(l).1.is_some()) && !anchored {
                continue;
            }
            zone_end = idx;
            self.property_section(section, idx == 1);
        }
        zone_end
    }

    fn property_section(&mut self, section: &[&str], first: bool) {
        let mut in_requirements = false;
        for (line_idx, line) in section.iter().enumerate() {
            if *line == "Requirements:" {
                in_requirements = true;
                continue;
            }
            if let Some(rest) = line.strip_prefix("Requires Sacrifice: ") {
                let u = self.item.ultimatum.get_or_insert_with(UltimatumInfo::default);
                let rest = rest.trim();
                match rest.rsplit_once(" x").and_then(|(name, n)| Some((name, n.parse::<u32>().ok()?))) {
                    Some((name, n)) => {
                        u.sacrifice = Some(name.trim().to_string());
                        u.sacrifice_count = Some(n);
                    }
                    None => u.sacrifice = Some(rest.to_string()),
                }
                self.item.properties.push(Property { name: "Requires Sacrifice".into(), value: rest.to_string(), augmented: false });
                continue;
            }
            if let Some(rest) = line.strip_prefix("Requires: ").or_else(|| line.strip_prefix("Requires ")) {
                self.requires_line(rest);
                continue;
            }
            let Some((key, value)) = line.split_once(": ") else {
                self.bare_property(line, first && line_idx == 0);
                continue;
            };
            let augmented = value.contains("(augmented)");
            let value_clean = value.replace(" (augmented)", "").replace(" (unmet)", "");
            let value_clean = value_clean.trim();
            if in_requirements {
                let v = uint(value_clean);
                let r = &mut self.item.requirements;
                match key {
                    "Level" => r.level = v,
                    "Str" | "Strength" => r.strength = v,
                    "Dex" | "Dexterity" => r.dexterity = v,
                    "Int" | "Intelligence" => r.intelligence = v,
                    _ => {}
                }
                continue;
            }
            self.item.properties.push(Property { name: key.to_string(), value: value_clean.to_string(), augmented });
            self.property(key, value_clean);
        }
    }

    fn requires_line(&mut self, rest: &str) {
        // PoE2: `Level 59, 44 Str, 44 (augmented) Dex`; PoE1 heist: `Counter-Thaumaturgy (Level 5 (unmet))`.
        if let Some(job_end) = rest.find(" (Level ") {
            let level = uint(&rest[job_end + 8..]).unwrap_or(0);
            self.item.heist.get_or_insert_with(HeistInfo::default).jobs.push((rest[..job_end].to_string(), level));
            return;
        }
        let cleaned = rest.replace(" (augmented)", "").replace(" (unmet)", "");
        for part in cleaned.split(", ") {
            let part = part.trim();
            let r = &mut self.item.requirements;
            if let Some(v) = part.strip_prefix("Level ") {
                r.level = uint(v);
            } else if let Some(v) = part.strip_suffix(" Str") {
                r.strength = uint(v);
            } else if let Some(v) = part.strip_suffix(" Dex") {
                r.dexterity = uint(v);
            } else if let Some(v) = part.strip_suffix(" Int") {
                r.intelligence = uint(v);
            }
        }
    }

    /// Property lines without `Key: Value` shape (flask lines, gem tags, weapon type).
    fn bare_property(&mut self, line: &str, first_line: bool) {
        let class = self.item.item_class.clone().unwrap_or_default();
        let flask_kind = if class.contains("Flask") {
            Some(FlaskKind::Flask)
        } else if class.contains("Charm") {
            Some(FlaskKind::Charm)
        } else if class.contains("Tincture") {
            Some(FlaskKind::Tincture)
        } else {
            None
        };
        if let Some(kind) = flask_kind {
            let flask = self.item.flask.get_or_insert(FlaskInfo { kind, duration: None, charges_per_use: None, max_charges: None, current_charges: None, recovery: None });
            let plain = line.replace(" (augmented)", "");
            if let Some(rest) = plain.strip_prefix("Lasts ") {
                flask.duration = num(rest);
            } else if let Some(rest) = plain.strip_prefix("Consumes ") {
                flask.charges_per_use = uint(rest);
                flask.max_charges = rest.split(" of ").nth(1).and_then(uint);
            } else if let Some(rest) = plain.strip_prefix("Currently has ") {
                flask.current_charges = uint(rest);
            } else if plain.starts_with("Recovers ") {
                flask.recovery = Some(plain);
            }
            return;
        }
        if self.item.rarity == Rarity::Gem && first_line {
            self.item.gem.get_or_insert_with(GemInfo::default).tags = line.split(", ").map(str::to_string).collect();
        }
    }

    fn property(&mut self, key: &str, value: &str) {
        let item = &mut self.item;
        let is_gem = item.rarity == Rarity::Gem;
        if let Some(kind) = key.strip_prefix("Quality (").and_then(|k| k.strip_suffix(')')) {
            item.quality = int(value);
            item.quality_type = Some(kind.to_string());
            return;
        }
        match key {
            "Item Level" => item.item_level = uint(value),
            "Quality" => item.quality = int(value),
            "Sockets" => item.sockets = Some(parse_sockets(value)),
            "Level" if is_gem => item.gem.get_or_insert_with(GemInfo::default).level = uint(value),
            "Experience" if is_gem => item.gem.get_or_insert_with(GemInfo::default).experience = Some(value.to_string()),
            "Armour" => item.defences.armour = num(value),
            "Evasion Rating" => item.defences.evasion = num(value),
            "Energy Shield" => item.defences.energy_shield = num(value),
            "Ward" | "Runic Ward" => item.defences.ward = num(value),
            "Spirit" => item.defences.spirit = num(value),
            "Chance to Block" | "Block chance" | "Block Chance" => item.defences.block = num(value),
            "Physical Damage" => {
                item.weapon.get_or_insert_with(WeaponStats::default).physical = parse_damage(value, "physical").into_iter().next();
            }
            "Elemental Damage" => {
                item.weapon.get_or_insert_with(WeaponStats::default).elemental.extend(parse_damage(value, "elemental"));
            }
            "Fire Damage" | "Cold Damage" | "Lightning Damage" => {
                let element = key.split(' ').next().unwrap_or("").to_lowercase();
                item.weapon.get_or_insert_with(WeaponStats::default).elemental.extend(parse_damage(value, &element));
            }
            "Chaos Damage" => {
                item.weapon.get_or_insert_with(WeaponStats::default).chaos = parse_damage(value, "chaos").into_iter().next();
            }
            "Critical Strike Chance" | "Critical Hit Chance" if !is_gem => {
                item.weapon.get_or_insert_with(WeaponStats::default).crit_chance = num(value);
            }
            "Attacks per Second" => item.weapon.get_or_insert_with(WeaponStats::default).attacks_per_second = num(value),
            "Reload Time" => item.weapon.get_or_insert_with(WeaponStats::default).reload_time = num(value),
            "Stack Size" => {
                if let Some((a, b)) = value.split_once('/')
                    && let (Some(count), Some(max)) = (uint(a), uint(b))
                {
                    item.stack_size = Some(StackSize { count, max });
                } else if let Some(count) = uint(value) {
                    item.stack_size = Some(StackSize { count, max: count });
                }
            }
            "Area Level" => item.area_level = uint(value),
            "Map Tier" | "Waystone Tier" => item.map.get_or_insert_with(MapInfo::default).tier = uint(value),
            "Item Quantity" => item.map.get_or_insert_with(MapInfo::default).quantity = int(value),
            "Item Rarity" => item.map.get_or_insert_with(MapInfo::default).rarity = int(value),
            "Monster Pack Size" | "Pack Size" => item.map.get_or_insert_with(MapInfo::default).pack_size = int(value),
            "More Maps" => item.map.get_or_insert_with(MapInfo::default).more_maps = int(value),
            "More Scarabs" | "More Threads" => item.map.get_or_insert_with(MapInfo::default).more_scarabs = int(value),
            "More Currency" => item.map.get_or_insert_with(MapInfo::default).more_currency = int(value),
            "More Divination Cards" => item.map.get_or_insert_with(MapInfo::default).more_cards = int(value),
            "Atlas Drops" | "Waystone Drop Chance" => item.map.get_or_insert_with(MapInfo::default).drop_chance = int(value),
            "Revives Available" => item.map.get_or_insert_with(MapInfo::default).revives = int(value),
            "Monster Effectiveness" | "Magic Monsters" => item.map.get_or_insert_with(MapInfo::default).magic_monsters = int(value),
            "Rare Monsters" | "Monster Rarity" => item.map.get_or_insert_with(MapInfo::default).rare_monsters = int(value),
            "Monster Level" => item.map.get_or_insert_with(MapInfo::default).monster_level = uint(value),
            "Map Area" => item.map.get_or_insert_with(MapInfo::default).area = Some(value.to_string()),
            "Client" => item.heist.get_or_insert_with(HeistInfo::default).client = Some(value.to_string()),
            "Heist Target" => {
                let heist = item.heist.get_or_insert_with(HeistInfo::default);
                heist.target = Some(value.to_string());
                heist.target_value = between(value, "(", ")").map(str::to_string);
            }
            "Reward Rooms Revealed" => item.heist.get_or_insert_with(HeistInfo::default).reward_rooms_revealed = Some(value.to_string()),
            "Memory Strands" => item.memory_strands = uint(value),
            "Talisman Tier" => item.talisman_tier = uint(value),
            "Monster Category" => item.corpse_type = Some(value.to_string()),
            "Stored Experience" => item.stored_experience = num(value),
            "Challenge" => item.ultimatum.get_or_insert_with(UltimatumInfo::default).challenge = Some(value.to_string()),
            "Reward" if item.ultimatum.is_some() || item.item_class.as_deref().is_some_and(|c| c.contains("Ultimatum")) => {
                item.ultimatum.get_or_insert_with(UltimatumInfo::default).reward = Some(value.to_string());
            }
            // `Mercenary Warrant` with `Build: Warpriest`: the site lists every build as a type.
            "Build" if item.base_type == "Mercenary Warrant" => {
                if let Some(entry) = self.data.item_by_text(&format!("Mercenary Warrant ({value})")) {
                    item.magic_name = entry.text.clone();
                    item.base_type = entry.base_type.clone();
                    item.discriminator = entry.disc.clone();
                }
            }
            "Reward" if value.starts_with("Foil ") => item.map.get_or_insert_with(MapInfo::default).reward = value.strip_prefix("Foil ").map(str::to_string),
            "Resolve" => {
                let s = item.sanctum.get_or_insert_with(SanctumInfo::default);
                match parse_fraction(value) {
                    Some((now, max)) => {
                        s.resolve = Some(now);
                        s.max_resolve = Some(max);
                    }
                    None => s.resolve = uint(value),
                }
            }
            "Maximum Resolve" => item.sanctum.get_or_insert_with(SanctumInfo::default).max_resolve = uint(value),
            "Inspiration" => item.sanctum.get_or_insert_with(SanctumInfo::default).inspiration = uint(value),
            "Aureus" => item.sanctum.get_or_insert_with(SanctumInfo::default).aureus = uint(value),
            "Wings Revealed" => item.heist.get_or_insert_with(HeistInfo::default).wings_revealed = Some(value.to_string()),
            "Escape Routes Revealed" => item.heist.get_or_insert_with(HeistInfo::default).escape_routes_revealed = Some(value.to_string()),
            _ => {}
        }
    }

    fn context(&self, kind: ModKind) -> MatchContext<'_> {
        let class = self.item.item_class.as_deref().unwrap_or("");
        MatchContext {
            kind,
            weapon: self.item.is_weapon(),
            armour: self.item.is_armour(),
            group_hint: if class.contains("Relic") {
                Some("sanctum")
            } else if class.contains("Ultimatum") {
                Some("ultimatum")
            } else if self.item.discriminator.as_deref() == Some("mercenary_warrant") {
                Some("mercenary")
            } else {
                None
            },
            item_class: self.item.item_class.as_deref().unwrap_or(""),
        }
    }

    fn modifiers(&mut self, sections: &[Vec<&str>], zone_end: usize) {
        let gear = self.item.rarity.is_gear();
        let is_ultimatum = self.item.item_class.as_deref().is_some_and(|c| c.contains("Ultimatum"));
        let is_logbook = self.item.item_class.as_deref().is_some_and(|c| c.contains("Logbook"));
        let mut group = 0usize;
        let mut any_explicit = false;
        for section in sections.iter().skip(zone_end + 1) {
            if section.iter().all(|l| self.is_flag(l)) {
                continue;
            }
            if self.special_section(section) {
                continue;
            }
            let marked = section.iter().any(|l| l.starts_with("{ ") || split_suffix(l).1.is_some());
            let explicit_ctx = self.context(ModKind::Explicit);
            // Some modifiers are only known as the several lines they take.
            let matches_data = || {
                let lines: Vec<String> = section.iter().filter(|l| !is_reminder(l)).map(|l| clean_mod_line(&strip_ranges(l).0)).collect();
                match_lines(self.data, &lines, &explicit_ctx).iter().any(|(_, found)| found.is_some())
            };
            // Identified magic / rare equipment always has an explicit section right after the
            // structural zone, even when none of its lines is in the stats document.
            let must_be_mods = !any_explicit
                && matches!(self.item.rarity, Rarity::Magic | Rarity::Rare)
                && !self.item.flags.unidentified
                && !self.item.category.as_deref().unwrap_or("").starts_with("currency");
            let accepted = if gear {
                marked || (!self.item.flags.unidentified && (matches_data() || must_be_mods))
            } else {
                // Currency-rarity items (corpses, Inscribed Ultimatums...) only carry modifiers in sections
                // the game marks as such; description text of gems and currency must not be matched.
                marked || (is_ultimatum && matches_data())
            };
            if accepted && !section.iter().all(|l| split_suffix(l).1.is_some_and(|k| k != ModKind::Fractured && k != ModKind::Crafted && k != ModKind::Desecrated)) {
                any_explicit = true;
            }
            if !accepted {
                self.item.other_text.push(section.join("\n"));
                continue;
            }

            let mut lines: &[&str] = section;
            if is_logbook && marked {
                let lead = lines.iter().take_while(|l| split_suffix(l).1.is_none() && !l.starts_with("{ ")).count();
                if (1..=2).contains(&lead) {
                    self.item.logbook.push(LogbookArea {
                        area: lines[0].to_string(),
                        faction: lines.get(1).filter(|_| lead == 2).map(|s| s.to_string()),
                        mods: lines[lead..].iter().map(|l| split_suffix(l).0.to_string()).collect(),
                    });
                    lines = &lines[lead..];
                }
            }

            // Collect runs of lines sharing a header (advanced) or a kind (simple).
            let mut runs: Vec<Run> = Vec::new();
            let mut header: Option<(ModKind, ModInfo)> = None;
            let mut fresh_header = false;
            for line in lines {
                if line.starts_with("{ ") && line.ends_with('}') {
                    header = Some(parse_header(line));
                    fresh_header = true;
                    continue;
                }
                let (body, suffix) = split_suffix(line);
                if is_reminder(body) || self.is_flag(body) {
                    continue;
                }
                let (plain, ranges) = strip_ranges(&clean_mod_line(body));
                if plain.is_empty() {
                    continue;
                }
                let line = RunLine { text: plain, ranges, fixed: body.contains(UNSCALABLE) };
                let kind = suffix.or(header.as_ref().map(|h| h.0)).unwrap_or(ModKind::Explicit);
                let info = header.as_ref().map(|h| h.1.clone());
                match runs.last_mut() {
                    Some(run) if !fresh_header && run.kind == kind && run.info == info => run.lines.push(line),
                    _ => runs.push(Run { kind, info, lines: vec![line] }),
                }
                fresh_header = false;
            }

            for run in runs {
                self.run_modifiers(run, group);
                group += 1;
            }
        }
    }

    /// The modifiers of one run, one for each trade stat its lines make up.
    fn run_modifiers(&mut self, run: Run, group: usize) {
        let Run { kind, info, lines } = run;
        let mut ctx = self.context(kind);
        // `10% increased Armour` from the Eater of Worlds is for the character, not for the
        // armour piece it is on.
        let eldritch = |i: &Influence| matches!(i, Influence::SearingExarch | Influence::EaterOfWorlds);
        if kind == ModKind::Implicit && self.item.influences.iter().any(eldritch) {
            (ctx.weapon, ctx.armour) = (false, false);
        }
        let texts: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
        let percent = info.as_ref().and_then(|i| i.increased).filter(|p| *p != 0.0);
        let mut out = Vec::new();
        for (span, found) in match_lines(self.data, &texts, &ctx) {
            let rolled = texts[span.clone()].join("\n");
            let (mut text, mut values, mut ranges) = (String::with_capacity(rolled.len()), Vec::new(), Vec::new());
            for i in span.clone() {
                if i > span.start {
                    text.push('\n');
                }
                let mut n = 0;
                for seg in tokenize(&texts[i]) {
                    let (raw, mut value) = match seg {
                        Seg::Text(literal) => {
                            text.push_str(&literal);
                            continue;
                        }
                        Seg::Num { raw, value } => (raw, value),
                    };
                    let mut range = lines[i].ranges.iter().find(|(at, _)| *at == n).map(|(_, r)| *r);
                    // Of a known stat the numbers that were rolled grow, not those of its wording
                    // ("for 4 seconds"); of any other, those that have a range.
                    let grows = found.as_ref().map_or(range.is_some(), |f| f.holds_place(values.len()));
                    match percent.filter(|_| grows && !lines[i].fixed) {
                        Some(p) => {
                            let decimals = raw.contains('.') || range.is_some_and(|r| r.min.fract() != 0.0 || r.max.fract() != 0.0);
                            value = increase_roll(value, p, decimals);
                            range = range.map(|r| RollRange { min: increase_roll(r.min, p, decimals), max: increase_roll(r.max, p, decimals) });
                            let plus = if raw.starts_with('+') && value >= 0.0 { "+" } else { "" };
                            text.push_str(&format!("{plus}{value}"));
                        }
                        None => text.push_str(&raw),
                    }
                    values.push(value);
                    ranges.push(range);
                    n += 1;
                }
            }
            let changed = text != rolled;
            let stat = if changed { match_stat(self.data, &text, &ctx) } else { found.map(|f| f.stat) };
            out.push(Modifier { kind, text, values, ranges, rolled: changed.then_some(rolled), info: info.clone(), group, stat });
        }
        self.item.modifiers.extend(out);
    }

    /// Sections with a fixed shape that are neither properties nor modifiers. Returns true when consumed.
    fn special_section(&mut self, section: &[&str]) -> bool {
        if section[0] == "Open Rooms:" || section[0] == "Obstructed Rooms:" {
            let mut open = true;
            for line in section {
                match *line {
                    "Open Rooms:" => open = true,
                    "Obstructed Rooms:" => open = false,
                    room => {
                        let tier = strip_tier(room).1;
                        self.item.temple.push(TempleRoom { name: room.to_string(), tier, open });
                    }
                }
            }
            return true;
        }
        if section.len() == 1
            && let Some((key @ ("Talisman Tier" | "Memory Strands" | "Stored Experience"), value)) = section[0].split_once(": ")
        {
            self.item.properties.push(Property { name: key.to_string(), value: value.to_string(), augmented: false });
            self.property(key, value);
            return true;
        }
        false
    }

    fn is_flag(&self, line: &str) -> bool {
        matches!(
            line,
            "Corrupted" | "Twice Corrupted" | "Mirrored" | "Unidentified" | "Split" | "Synthesised Item" | "Fractured Item" | "Veiled" | "Sanctified"
                | "Unmodifiable" | "Scourged" | "Relic Unique" | "Foil Unique" | "Foulborn Item" | "Transfigured" | "Imbued"
        ) || foil_line(line).is_some()
            || unidentified_tier(line).is_some()
            || Influence::from_flag_line(line).is_some()
            || line.starts_with("Note: ")
    }

    /// Everything that depends on the parsed modifiers.
    fn derive(&mut self) {
        let item = &mut self.item;
        if item.modifiers.iter().any(|m| m.kind == ModKind::Fractured) {
            item.flags.fractured = true;
        }
        if item.modifiers.iter().any(|m| m.kind == ModKind::Mutated) {
            item.flags.foulborn = true;
        }
        item.flags.vestigial |= item.modifiers.iter().filter_map(|m| m.info.as_ref()).any(|i| i.header.starts_with("Vestigial "));
        item.flags.crafted = item.modifiers.iter().any(|m| m.kind == ModKind::Crafted);
        item.flags.desecrated = item.modifiers.iter().any(|m| m.kind == ModKind::Desecrated);
        item.flags.crucible = item.modifiers.iter().any(|m| m.kind == ModKind::Crucible);
        item.flags.scourged |= item.modifiers.iter().any(|m| m.kind == ModKind::Scourge);
        if item.modifiers.iter().any(|m| m.kind == ModKind::Veiled || m.text.starts_with("Veiled ")) {
            item.flags.veiled = true;
        }
        for m in &item.modifiers {
            if let Some(inf) = m.info.as_ref().and_then(|i| i.eldritch)
                && !item.influences.contains(&inf)
            {
                item.influences.push(inf);
            }
        }
        if item.base_type.contains("Cluster Jewel") {
            let mut c = ClusterJewelInfo::default();
            for t in item.modifiers.iter().flat_map(|m| m.text.split('\n')) {
                if let Some(rest) = t.strip_prefix("Adds ").filter(|r| r.ends_with("Passive Skills")) {
                    c.passives = uint(rest);
                } else if t.contains("Added Passive Skill") && t.contains("Jewel Socket") {
                    c.jewel_sockets = uint(t);
                } else if let Some(rest) = t.strip_prefix("Added Small Passive Skills grant: ") {
                    c.small_passive_grants.push(rest.to_string());
                } else if let Some(rest) = t.split_once("Added Passive Skill is ").map(|x| x.1) {
                    c.notables.push(rest.trim_start_matches("a ").to_string());
                }
            }
            item.cluster_jewel = Some(c);
        }
        if item.rarity == Rarity::Gem {
            let gem = item.gem.get_or_insert_with(GemInfo::default);
            if item.discriminator.as_deref().is_some_and(|d| d.starts_with("alt_")) {
                gem.transfigured = true;
            }
            if gem.tags.iter().any(|t| t == "Vaal") {
                gem.vaal = true;
            }
        }
        item.pseudos = compute_item_pseudos(self.data, item);
    }
}
