//! "Map danger" analyser: flags map / waystone modifiers the player marked as dangerous.

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

use crate::Game;
use crate::item::ParsedItem;

/// How bad a matched modifier is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// Worth knowing about.
    Info,
    /// Annoying or risky for some builds.
    Warning,
    /// Build-breaking for many builds.
    Deadly,
}

/// A user-configurable rule. `pattern` is a case-insensitive substring, or a regular expression
/// when `regex` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DangerRule {
    pub pattern: String,
    pub regex: bool,
    pub severity: Severity,
    /// Short label shown next to the warning, e.g. `Reflect`.
    pub label: String,
    pub enabled: bool,
}

impl DangerRule {
    /// Case-insensitive substring rule.
    pub fn substring(pattern: &str, severity: Severity, label: &str) -> Self {
        DangerRule { pattern: pattern.to_string(), regex: false, severity, label: label.to_string(), enabled: true }
    }

    /// Case-insensitive regular expression rule.
    pub fn regex(pattern: &str, severity: Severity, label: &str) -> Self {
        DangerRule { pattern: pattern.to_string(), regex: true, severity, label: label.to_string(), enabled: true }
    }

    /// True when the rule matches `text`. Invalid regular expressions never match.
    pub fn matches(&self, text: &str) -> bool {
        if !self.enabled || self.pattern.is_empty() {
            return false;
        }
        if self.regex {
            RegexBuilder::new(&self.pattern).case_insensitive(true).build().map(|re| re.is_match(text)).unwrap_or(false)
        } else {
            text.to_lowercase().contains(&self.pattern.to_lowercase())
        }
    }

    /// Checks that the pattern compiles (always true for substring rules).
    pub fn is_valid(&self) -> bool {
        !self.regex || RegexBuilder::new(&self.pattern).build().is_ok()
    }
}

/// One dangerous modifier found on an item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapModWarning {
    /// Index into `ParsedItem::modifiers`.
    pub mod_index: usize,
    /// The modifier text.
    pub text: String,
    pub severity: Severity,
    /// Label of the rule that matched.
    pub label: String,
    /// Index into the rule slice.
    pub rule_index: usize,
}

/// Built-in rule list for a game's maps (PoE1) or waystones (PoE2).
pub fn default_danger_rules(game: Game) -> Vec<DangerRule> {
    use Severity::*;
    let mut rules = vec![
        DangerRule::regex(r"reflect \d+% of (physical|elemental) damage", Deadly, "Reflect"),
        DangerRule::regex(r"cannot regenerate (life|mana|life, mana)", Deadly, "No regen"),
        DangerRule::regex(r"cannot leech|cannot be leeched", Deadly, "No leech"),
        DangerRule::regex(r"less recovery rate of life and energy shield", Warning, "Less recovery"),
        DangerRule::regex(r"monsters (are immune to|cannot be affected by) curses|hexproof", Warning, "Curse immune"),
        DangerRule::regex(r"less effect of curses on monsters", Info, "Less curse effect"),
        DangerRule::regex(r"players are cursed with", Warning, "Player curse"),
        DangerRule::regex(r"to all maximum resistances|maximum player resistances", Warning, "Less max res"),
        DangerRule::regex(r"monsters (have|gain) .*(penetrat|penetrates)", Warning, "Penetration"),
        DangerRule::regex(r"avoid (elemental )?ailments|avoid poison, impale, and bleeding|cannot be stunned", Info, "Ailment avoid"),
        DangerRule::regex(r"less (armour|defences)|reduced chance to block|less block", Warning, "Less defences"),
        DangerRule::regex(r"additional projectiles|chain \d+ additional times|skills chain", Warning, "Projectiles / chain"),
        DangerRule::regex(r"critical (strike|hit) chance|critical (strike multiplier|damage bonus)", Info, "Monster crit"),
        DangerRule::regex(r"less cooldown recovery", Warning, "Less cooldown recovery"),
        DangerRule::regex(r"less area of effect", Info, "Less AoE"),
        DangerRule::regex(r"less accuracy rating|monsters are evasive|chance to (dodge|evade)", Info, "Accuracy"),
        DangerRule::regex(r"temporal chains|buffs on players expire", Warning, "Slow / buff expiry"),
        DangerRule::regex(r"drain|siphon|steal (power, frenzy and endurance )?charges|remove \d+% of (life|mana)", Warning, "Drain"),
    ];
    match game {
        Game::Poe1 => rules.extend([
            DangerRule::regex(r"suppress spell damage", Info, "Spell suppression"),
            DangerRule::regex(r"gain \d+% of maximum life as extra maximum energy shield", Info, "Extra ES"),
            DangerRule::regex(r"(meteor|awakened|sawblades|volatile|runes of|petrified|marked for|drowning orbs|exarch runes)", Warning, "Uber mod"),
            DangerRule::regex(r"auras from player skills have \d+% reduced effect|reduced aura effect", Warning, "Less aura effect"),
            DangerRule::regex(r"players have \d+% reduced effect of non-curse auras", Warning, "Less aura effect"),
        ]),
        Game::Poe2 => rules.extend([
            DangerRule::regex(r"\+?\d+% monster elemental resistances", Info, "Monster resistances"),
            DangerRule::regex(r"gain \d+% of maximum life as extra maximum energy shield", Info, "Extra ES"),
            DangerRule::regex(r"area has patches of (ignited|shocked|chilled) ground", Info, "Ground effect"),
            DangerRule::regex(r"(reduced|less) flask charges", Warning, "Flask charges"),
        ]),
    }
    rules
}

/// Checks every modifier of `item` against `rules`. Each modifier is reported at most once, with
/// the most severe matching rule (the earliest rule wins ties). Results are ordered most severe first.
pub fn analyze_map_mods(item: &ParsedItem, rules: &[DangerRule]) -> Vec<MapModWarning> {
    let mut out: Vec<MapModWarning> = Vec::new();
    for (mod_index, m) in item.modifiers.iter().enumerate() {
        let mut best: Option<(usize, &DangerRule)> = None;
        for (rule_index, rule) in rules.iter().enumerate() {
            if rule.matches(&m.text) && best.is_none_or(|(_, b)| rule.severity > b.severity) {
                best = Some((rule_index, rule));
            }
        }
        if let Some((rule_index, rule)) = best {
            out.push(MapModWarning { mod_index, text: m.text.clone(), severity: rule.severity, label: rule.label.clone(), rule_index });
        }
    }
    out.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.mod_index.cmp(&b.mod_index)));
    out
}
