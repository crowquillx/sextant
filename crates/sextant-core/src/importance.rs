//! How much each line of a price check is likely to matter to the price.
//!
//! This is a rule of thumb, not a measurement: what buyers look for on an item of this kind,
//! scaled by how good this item's roll of it is. It needs no network, so every row of a search
//! can carry it from the start; the overlay replaces it with what the market says where it has
//! asked.

use crate::Game;
use crate::item::{ModKind, ParsedItem, Rarity};
use crate::pseudo::PseudoKind;
use crate::query::{PriceQuery, RangeFilter, StatFilter, StatSource, is_local_defence_mod, is_weapon_damage_mod};
use crate::versions::{self, Says};

/// The weight of one row of a search.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Importance {
    /// 0 (does not matter) to 1 (the reason to buy the item).
    pub score: f64,
    /// Why, in a few words. Empty when there is nothing to say.
    pub why: String,
}

impl Importance {
    fn new(score: f64, why: impl Into<String>) -> Self {
        Importance { score: score.clamp(0.0, 1.0), why: why.into() }
    }

    /// 3: sets the price, 2: adds to it, 1: minor, 0: does not matter.
    pub fn level(&self) -> u8 {
        match self.score {
            s if s >= 0.6 => 3,
            s if s >= 0.35 => 2,
            s if s >= 0.12 => 1,
            _ => 0,
        }
    }
}

/// How sought-after a stat is on an item of trade category `cat`, at its best roll, and what to
/// call it. The first rule that fits decides, so narrow ones come first.
fn demand(text: &str, cat: &str) -> (f64, &'static str) {
    let t = text.to_lowercase();
    let has = |s: &str| t.contains(s);
    let any = |list: &[&str]| list.iter().any(|s| t.contains(s));
    let attacker = cat.starts_with("weapon") || matches!(cat, "armour.gloves" | "armour.quiver" | "accessory.ring" | "accessory.amulet");

    // Known by a name of its own, whose words ("Antifreeze", "Powerful Ward") say nothing.
    if has("added passive skill is") {
        return (0.8, "Notables decide what a cluster jewel is worth");
    }
    if has("gems are supported by") {
        return (0.5, "Works like a support gem without a socket");
    }
    // What nobody searches for. Ahead of everything, since "thorns damage" is not "damage".
    if any(&["light radius", "thorns", "reflects", "attribute requirements", "stun ", "enemy killed", "enemies killed", "item found", "knockback"]) && !has("rarity") {
        return (0.1, "Few buyers look for this");
    }
    if any(&["against you", "from hits taken", "reflected", "cannot be penetrated"]) {
        return (0.35, "Defence");
    }
    if any(&["flask", "charm"]) && !cat.starts_with("flask") {
        return (0.25, "A small bonus");
    }
    if has("to level of") {
        return (1.0, "Skill levels are among the best-paid modifiers");
    }
    if any(&["additional arrow", "additional projectile"]) {
        return (0.95, "Extra projectiles are highly paid");
    }
    // Ahead of life, resistance and speed, which here are somebody else's.
    if any(&["minions ", "offerings ", "totems ", "allies in your presence", "companions "]) && !has("you and your minions") {
        return (0.5, "For builds with minions, totems or allies");
    }
    if has("to explode") {
        return (0.95, "Exploding enemies are highly paid");
    }
    if has("movement speed") && !has("monster") {
        return if cat == "armour.boots" && !has("cannot") { (1.0, "Movement speed is what boots are bought for") } else { (0.55, "Movement speed") };
    }
    // Path of Exile writes "+#% to Item Rarity" since 3.30.
    if has("rarity of items") || has("item rarity") {
        return (0.85, "Item rarity is wanted on every slot that has it");
    }
    if t.ends_with("to spirit") || has("increased spirit") {
        return (0.85, "Spirit is scarce");
    }
    if has("damage as extra") || has("damage gained as") {
        return (0.9, "Extra damage");
    }
    if any(&["to maximum", "to all maximum"]) && has("resistance") {
        return (0.85, "Maximum resistance is scarce");
    }
    if any(&["critical damage bonus", "critical strike multiplier"]) {
        return (0.8, "Critical damage");
    }
    if any(&["critical hit chance", "critical strike chance", "to critical"]) {
        return (0.65, "Critical chance");
    }
    if has("attack speed") {
        return (if attacker { 0.8 } else { 0.6 }, "Attack speed");
    }
    if has("cast speed") {
        return (0.75, "Cast speed");
    }
    if has("suppress") {
        return (0.65, "Spell suppression");
    }
    if any(&["cooldown recovery", "penetrate", "area of effect"]) {
        return (0.6, "A build-defining bonus");
    }
    if has("resistance") && has("enemies") {
        return (0.85, "Lowers the enemies' resistances");
    }
    if has("resistance") {
        return if any(&["all elemental", "total elemental", "to all resistances"]) {
            (0.75, "Elemental resistance is needed on every character")
        } else if has("chaos") {
            (0.65, "Chaos resistance is hard to find")
        } else if has("total") || has("resistances") {
            (0.6, "Resistances")
        } else {
            (0.5, "A single resistance")
        };
    }
    if has("to block") {
        return (0.35, "Defence");
    }
    if has("ailment threshold") {
        return (0.3, "Ailments");
    }
    if has("recover ") {
        return (if has("mana") { 0.35 } else { 0.25 }, "Recovery");
    }
    // "Spell Damage per 100 maximum Mana" and "per 10 Strength" are damage.
    let per = has("damage") && t.split(" per ").nth(1).is_some_and(|n| n.starts_with(|c: char| c == '#' || c.is_ascii_digit()));
    if has("maximum life") && !per {
        return (0.8, "Life is wanted on every character");
    }
    if has("maximum energy shield") && !per {
        return (0.7, "Energy shield");
    }
    if any(&["recharge rate", "start of energy shield"]) {
        return (0.45, "Energy shield recovery");
    }
    if any(&["regenerat", "per second", "leech", "recouped"]) && !has("while leeching") {
        return (if has("mana") { 0.35 } else { 0.25 }, "Recovery");
    }
    if has("accuracy") && !per {
        return (0.25, "Accuracy");
    }
    if any(&["ignite", "shock", "freeze", "chill", "poison", "bleed", "ailment"]) && !has("with hits and ailments") {
        return (0.3, "Ailments");
    }
    if has("maximum mana") && !per {
        return (0.35, "Mana");
    }
    if any(&["strength", "dexterity", "intelligence", "attributes"]) && !per {
        return (if has("all attributes") { 0.45 } else { 0.25 }, "Attributes");
    }
    if has("adds # to #") {
        return (if attacker { 0.65 } else { 0.4 }, "Added damage");
    }
    if has("damage") && !any(&["taken", "enemies deal"]) {
        return (0.55, "Damage");
    }
    if any(&["armour", "evasion", "block", "ward"]) {
        return (0.35, "Defence");
    }
    (0.4, "")
}

/// The value of a pseudo total that counts as a top roll.
fn top_total(text: &str, cat: &str) -> f64 {
    let t = text.to_lowercase();
    let body = cat == "armour.chest";
    // `+#% to maximum Fire Resistance` rolls a few percent, not like a resistance.
    if t.contains("maximum") && t.contains("resistance") {
        3.0
    } else if t.contains("movement speed") || t.contains("chaos resistance") {
        35.0
    } else if t.contains("total elemental resistance") {
        110.0
    } else if t.contains("total resistance") {
        130.0
    } else if t.contains("all elemental resistances") {
        // One modifier of 16 to 18%, at most two of them.
        18.0
    } else if t.contains("resistance") {
        45.0
    } else if t.contains("maximum life") {
        if body { 130.0 } else { 95.0 }
    } else if t.contains("energy shield") {
        if body { 350.0 } else { 100.0 }
    } else if t.contains("mana") {
        120.0
    } else if t.contains("all attributes") {
        35.0
    } else if t.contains("with attack skills") {
        // Damage with attack skills, a percentage like any other damage.
        45.0
    } else if t.contains("gem") || t.contains("skill") {
        2.0
    } else {
        60.0
    }
}

fn join(parts: &[&str]) -> String {
    let out = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("; ");
    let mut chars = out.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => out,
    }
}

/// How good this item's roll of the stat is (0 to 1), and how to say so.
fn quality(item: &ParsedItem, s: &StatFilter, cat: &str) -> (f64, String) {
    if let Some(t) = s.tier {
        let q = match t {
            0 | 1 => 1.0,
            2 => 0.85,
            3 => 0.65,
            4 => 0.45,
            _ => 0.3,
        };
        return (q, if t <= 1 { "this is the best tier".into() } else { format!("this is tier {t}") });
    }
    if let (StatSource::Pseudo(_), Some(v)) = (s.source, s.value) {
        let q = (v.abs() / top_total(&s.text, cat)).clamp(0.0, 1.0);
        let word = if q >= 0.85 { "a high total" } else if q >= 0.5 { "a fair total" } else { "a low total" };
        return (q, word.into());
    }
    if let (Some(r), Some(v)) = (s.roll, s.value)
        && r.max > r.min
    {
        let at = ((v - r.min) / (r.max - r.min)).clamp(0.0, 1.0);
        return (0.5 + 0.4 * at, format!("rolled at {:.0}%", at * 100.0));
    }
    // The plain copy says neither tier nor range, but some stats have well-known ceilings.
    let t = s.text.to_lowercase();
    if let Some(v) = s.value
        && ((t.contains("movement speed") && cat == "armour.boots") || t.ends_with(" resistance") || t == "+# to maximum life")
    {
        return ((v.abs() / top_total(&t, cat)).clamp(0.0, 1.0), format!("{:.0}% of the best roll", (v.abs() / top_total(&t, cat)).clamp(0.0, 1.0) * 100.0));
    }
    (if item.advanced { 0.7 } else { 0.6 }, String::new())
}

/// How much stat row `i` of `q` is likely to matter to the price of `item`.
pub fn stat_importance(item: &ParsedItem, q: &PriceQuery, i: usize) -> Importance {
    let Some(s) = q.stats.get(i).filter(|s| s.searchable) else { return Importance::default() };
    let cat = item.category.as_deref().unwrap_or("");
    let modifier = match s.source {
        StatSource::Modifier(m) => item.modifiers.get(m),
        _ => None,
    };

    // Facts that say what the item is: a temple room, a logbook faction, an influence.
    if let StatSource::Pseudo(p) = s.source
        && let Some(p) = item.pseudos.get(p)
        && p.kind != PseudoKind::Total
    {
        return if s.enabled { Importance::new(0.7, "Part of what this item is") } else { Importance::default() };
    }
    // Maps, logbooks and the like are run, not worn: what they roll is the map check's business.
    if !["accessory", "armour", "weapon", "jewel", "flask", "tincture"].iter().any(|c| cat.starts_with(c)) {
        return Importance::default();
    }
    if matches!(s.source, StatSource::Influence(_)) {
        return Importance::new(0.5, "Opens modifiers other bases cannot have");
    }
    if item.rarity == Rarity::Unique {
        if let Some(m) = modifier
            && let Some(stat) = &m.stat
        {
            match versions::says(item, m, stat) {
                Says::Version | Says::Number => return Importance::new(0.9, "Not every copy of this unique has it"),
                Says::Seed => return Importance::new(0.9, "The number decides what this jewel does"),
                Says::Nothing => {}
            }
        }
        let Some(r) = s.roll.filter(|r| r.max > r.min) else {
            return Importance::new(0.05, "Every copy of this unique has it");
        };
        let at = s.value.map_or(0.0, |v| ((v - r.min) / (r.max - r.min)).clamp(0.0, 1.0));
        return if at >= 0.9 { Importance::new(0.22 + 0.3 * demand(&s.text, cat).0, "Every copy has it, but this one rolled near the top") } else { Importance::new(0.1, "Every copy of this unique has it") };
    }

    let (want, what) = demand(&s.text, cat);
    let (good, how) = quality(item, s, cat);
    let mut score = want * good;
    let mut why = join(&[what, &how]);

    // What another row already searches for does not count twice.
    let counted_by = q.stats.iter().enumerate().find_map(|(j, other)| {
        let StatSource::Pseudo(p) = other.source else { return None };
        let total = item.pseudos.get(p).filter(|t| other.enabled && j != i && t.kind == PseudoKind::Total)?;
        let inside = match s.source {
            StatSource::Modifier(m) => total.sources.contains(&m),
            // Another total over the same modifiers (fire resistance within all resistances).
            StatSource::Pseudo(x) => item.pseudos.get(x).is_some_and(|x| !x.sources.is_empty() && x.sources.iter().all(|m| total.sources.contains(m))),
            _ => false,
        };
        inside.then_some(other.text.as_str())
    });
    if let Some(total) = counted_by.filter(|_| !s.enabled) {
        return Importance::new(score * 0.2, format!("Already counted in “{total}”"));
    }
    // A total made of one modifier, and of nothing else, says the same thing as the
    // modifier's own row (strength adding to total life is something else).
    if let StatSource::Pseudo(p) = s.source
        && !s.enabled
        && let Some(pseudo) = item.pseudos.get(p)
        && let [m] = pseudo.sources.as_slice()
        && pseudo.contributors.iter().all(|c| c == m)
        && q.stats.iter().any(|x| x.searchable && x.source == StatSource::Modifier(*m))
    {
        return Importance::new(score * 0.2, "The same as the modifier's own row below");
    }
    if let Some(m) = modifier {
        let local = m.stat.as_ref().is_some_and(|x| x.local);
        if item.is_weapon() && is_weapon_damage_mod(&s.text) {
            return Importance::new(score * 0.4, "Already counted in the weapon's damage per second");
        }
        if item.is_armour() && (local || is_local_defence_mod(&s.text)) {
            return Importance::new(score * 0.4, "Already counted in the item's defences");
        }
        match m.kind {
            ModKind::Rune => {
                score *= 0.2;
                why = "Comes from a socketed rune, which anyone can add".into();
            }
            ModKind::Crafted if item.game == Game::Poe1 => {
                score *= 0.4;
                why = "A bench craft, which anyone can add".into();
            }
            ModKind::Implicit if !item.flags.corrupted && !item.flags.synthesised && m.info.as_ref().is_none_or(|x| x.eldritch.is_none()) => {
                score *= 0.5;
                why = "Every copy of this base has it".into();
            }
            ModKind::Fractured => {
                score += 0.2;
                why = join(&[&why, "fractured, so it can never be lost"]);
            }
            _ => {}
        }
    }
    Importance::new(score, why)
}

/// How much one of the number filters (DPS, armour, links, gem level…; ids as in the overlay's
/// filter list) is likely to matter to the price of `item`.
pub fn range_importance(item: &ParsedItem, id: &str, r: &RangeFilter) -> Importance {
    let value = r.min.or(r.max).unwrap_or(0.0);
    let top = |a: f64, b: f64| a > 0.0 && a >= b;
    match id {
        "dps" | "pdps" | "edps" => {
            let Some(d) = item.dps() else { return Importance::default() };
            let main = match id {
                "pdps" => top(d.physical, d.elemental),
                "edps" => top(d.elemental, d.physical),
                _ => false,
            };
            if main { Importance::new(0.95, "Damage per second is what weapons are bought for") } else { Importance::new(0.4, "Part of the weapon's damage") }
        }
        "aps" | "crit" => Importance::new(0.2, "Base property of the weapon"),
        "armour" | "evasion" | "es" | "ward" => {
            let d = &item.defences;
            let own = |x: &str| match x {
                "armour" => d.armour,
                "evasion" => d.evasion,
                "es" => d.energy_shield,
                _ => d.ward,
            }
            .unwrap_or(0.0);
            // Energy shield numbers run lower than armour and evasion for the same worth.
            let weigh = |x: &str| own(x) * if x == "es" { 2.5 } else { 1.0 };
            let main = ["armour", "evasion", "es", "ward"].iter().all(|x| weigh(id) >= weigh(x));
            if main { Importance::new(0.5, "The item's main defence") } else { Importance::new(0.2, "A smaller share of its defence") }
        }
        "links" => {
            if value >= 6.0 {
                Importance::new(0.9, "Six links are worth a lot on their own")
            } else if value >= 5.0 {
                Importance::new(0.3, "Five links add a little")
            } else {
                Importance::new(0.05, "Fewer than five links add nothing to the price")
            }
        }
        "gem_level" => Importance::new(0.8, "The level sets a gem's price"),
        "gem_sockets" | "map_tier" => Importance::new(0.7, "Sets what this item is worth"),
        "spirit" | "rune_sockets" | "area_level" => Importance::new(0.4, "Adds to the price"),
        "quality" if item.gem.is_some() => Importance::new(0.4, "Quality adds to a gem's price"),
        "ilvl" if item.rarity == Rarity::Normal || (item.rarity == Rarity::Magic && value >= 82.0) => Importance::new(0.6, "Item level decides what can be crafted on it"),
        "ilvl" | "quality" | "sockets" | "block" => Importance::new(0.12, "Rarely matters"),
        _ => Importance::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::{demand, top_total};

    /// The reason given belongs to what the line does, not to a word that happens to be in it.
    #[test]
    fn a_line_is_judged_by_what_it_does() {
        let why = |text: &str| demand(text, "armour.helmet").1;
        for (text, says) in [
            ("+#% to Item Rarity", "Item rarity"),
            ("#% increased Rarity of Items found", "Item rarity"),
            ("Enemies within 6 metres have +#% to Cold Resistance", "Lowers the enemies'"),
            ("Enemies you Kill have a #% chance to Explode, dealing a tenth of their maximum Life as Physical Damage", "Exploding"),
            ("1 Added Passive Skill is Antifreeze", "Notables"),
            ("Socketed Gems are Supported by Level # Hypothermia", "Works like a support gem"),
            ("Minions have #% increased maximum Life", "For builds with minions"),
            ("Allies in your Presence have #% to all Elemental Resistances", "For builds with minions"),
            ("+#% Chance to Block Spell Damage", "Defence"),
            ("Cold Resistance cannot be Penetrated", "Defence"),
            ("Recover #% of maximum Life on Kill", "Recovery"),
            ("#% increased Spell Damage per 100 maximum Mana", "Damage"),
            ("#% increased Damage per 15 Strength", "Damage"),
            ("Attacks with this Weapon Penetrate #% Fire Resistance", "A build-defining"),
            ("+#% to all maximum Elemental Resistances", "Maximum resistance"),
            ("+#% to Fire and Cold Resistances", "Resistances"),
            ("+#% to Cold Resistance", "A single resistance"),
            ("# to maximum Life", "Life"),
            ("#% increased maximum Life", "Life"),
            ("# to Strength", "Attributes"),
            ("#% chance to Freeze", "Ailments"),
        ] {
            assert!(why(text).starts_with(says), "{text}: {}", why(text));
        }
    }

    /// Each total is measured against a top roll of its own kind.
    #[test]
    fn totals_have_top_rolls_of_their_kind() {
        assert_eq!(top_total("+#% total to all Elemental Resistances", "ring"), 18.0);
        assert_eq!(top_total("+#% total to Fire Resistance", "ring"), 45.0);
        assert_eq!(top_total("#% total increased Elemental Damage with Attack Skills", "ring"), 45.0);
        assert_eq!(top_total("+# total to Level of Socketed Gems", "helmet"), 2.0);
        assert_eq!(top_total("+# total maximum Life", "armour.chest"), 130.0);
    }
}
