//! Map (PoE1) and waystone (PoE2) modifier check.
//!
//! Three layers:
//!
//! * A built-in **catalogue** per game ([`map_mod_rules`]), read from `map_danger/poe1.json`
//!   and `map_danger/poe2.json`. Every modifier line a map, waystone, heist contract or
//!   logbook can show is meant to be owned by exactly one catalogue rule, including the
//!   harmless ones (rewards, inhabitants, fixed item lines); the tests run it over the whole
//!   RePoE area modifier pool, every map and waystone item fixture and Exile UI's own
//!   modifier list, and fail on any line no rule owns.
//! * **Rules** ([`DangerRule`]) with a [`Severity`], which is what the check reports. The
//!   catalogue rules that have a severity are the defaults ([`default_danger_rules`]); the
//!   player adds own rules, as case-insensitive substrings or regular expressions, of any
//!   severity including [`Severity::Good`] for wanted modifiers. Broken rules are reported
//!   ([`RuleSet::new`], [`validate_rules`]), not ignored.
//! * **Profiles** ([`MapProfile`]): what one build cannot run, does not care about, or
//!   wants. [`suggest_profile`] proposes one from a [`Build`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::sync::{Mutex, OnceLock};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::Game;
use crate::build::Build;
use crate::item::ParsedItem;

const POE1_RULES: &str = include_str!("map_danger/poe1.json");
const POE2_RULES: &str = include_str!("map_danger/poe2.json");

/// Compiled size limit for one pattern; keeps a pathological user pattern from eating memory.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// How a matched modifier is rated. Ordered: `Good < Info < Warning < Deadly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// A modifier the player wants (more monsters, more loot, a mechanic they farm).
    #[serde(alias = "good", alias = "wanted")]
    Good,
    /// Worth knowing about.
    #[serde(alias = "info")]
    Info,
    /// Annoying or risky for some builds.
    #[serde(alias = "warning", alias = "warn")]
    Warning,
    /// Build-breaking for many builds.
    #[serde(alias = "deadly", alias = "danger")]
    Deadly,
}

impl Severity {
    /// Lower-case name, the form used in configuration files: `good`, `info`, `warning`, `deadly`.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Good => "good",
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Deadly => "deadly",
        }
    }

    /// True for everything except [`Severity::Good`].
    pub fn is_danger(self) -> bool {
        self != Severity::Good
    }

    /// Every severity, least severe first.
    pub const ALL: [Severity; 4] = [Severity::Good, Severity::Info, Severity::Warning, Severity::Deadly];
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Severity {
    type Err = RuleError;

    /// Accepts `good`/`wanted`, `info`, `warning`/`warn`, `deadly`/`danger`, in any case.
    fn from_str(s: &str) -> Result<Self, RuleError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "good" | "wanted" | "want" => Ok(Severity::Good),
            "info" => Ok(Severity::Info),
            "warning" | "warn" => Ok(Severity::Warning),
            "deadly" | "danger" => Ok(Severity::Deadly),
            _ => Err(RuleError::UnknownSeverity { value: s.to_string() }),
        }
    }
}

/// What is wrong with a rule or a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleError {
    /// The rule at index `rule` has an empty pattern.
    EmptyPattern { rule: usize },
    /// The regular expression of the rule at index `rule` does not compile.
    InvalidRegex { rule: usize, pattern: String, message: String },
    /// A severity name that is none of `good`, `info`, `warning`, `deadly`.
    UnknownSeverity { value: String },
    /// A rule kind that is neither `substring` nor `regex`.
    UnknownKind { value: String },
    /// A profile names a built-in rule the game's catalogue does not have.
    UnknownRule { id: String },
}

impl RuleError {
    /// The problem without the rule's number, for a caller that names the rule itself (a
    /// single rule checked on its own is always "rule 1").
    pub fn problem(&self) -> String {
        match self {
            RuleError::EmptyPattern { .. } => "the pattern is empty".to_owned(),
            RuleError::InvalidRegex { pattern, message, .. } => format!("`{pattern}` is not a valid regular expression: {message}"),
            RuleError::UnknownSeverity { value } => format!("unknown severity `{value}` (use good, info, warning or deadly)"),
            RuleError::UnknownKind { value } => format!("unknown rule kind `{value}` (use substring or regex)"),
            RuleError::UnknownRule { id } => format!("no built-in rule is called `{id}`"),
        }
    }
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuleError::EmptyPattern { rule } | RuleError::InvalidRegex { rule, .. } => write!(f, "rule {}: {}", rule + 1, self.problem()),
            _ => f.write_str(&self.problem()),
        }
    }
}

impl std::error::Error for RuleError {}

/// A rule of the check. `pattern` is a case-insensitive substring, or a case-insensitive
/// regular expression when `regex` is set. It is tried on each line of a modifier and on
/// the lines joined with spaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DangerRule {
    pub pattern: String,
    pub regex: bool,
    pub severity: Severity,
    /// Short label shown next to the warning, e.g. `Reflect`.
    pub label: String,
    pub enabled: bool,
    /// Id of the catalogue rule this is ([`MapModRule::id`]); empty for the player's own rules.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Longer explanation, when there is one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl DangerRule {
    /// Case-insensitive substring rule.
    pub fn substring(pattern: &str, severity: Severity, label: &str) -> Self {
        DangerRule { pattern: pattern.to_string(), regex: false, severity, label: label.to_string(), enabled: true, id: String::new(), note: String::new() }
    }

    /// Case-insensitive regular expression rule.
    pub fn regex(pattern: &str, severity: Severity, label: &str) -> Self {
        DangerRule { pattern: pattern.to_string(), regex: true, severity, label: label.to_string(), enabled: true, id: String::new(), note: String::new() }
    }

    /// A rule as written in a configuration file. `kind` is `regex` (also `regexp`, `re`)
    /// or `substring` (also `text`, `contains`); `severity` is parsed by
    /// [`Severity::from_str`]. The pattern is checked; nothing is guessed.
    pub fn from_config(pattern: &str, kind: &str, severity: &str, label: &str) -> Result<Self, RuleError> {
        let regex = match kind.trim().to_ascii_lowercase().as_str() {
            "regex" | "regexp" | "re" => true,
            "substring" | "text" | "contains" => false,
            _ => return Err(RuleError::UnknownKind { value: kind.to_string() }),
        };
        let severity: Severity = severity.parse()?;
        let rule = DangerRule { pattern: pattern.to_string(), regex, severity, label: label.to_string(), enabled: true, id: String::new(), note: String::new() };
        rule.validate()?;
        Ok(rule)
    }

    /// True when the rule matches `text`. Disabled, empty and invalid rules never match;
    /// use [`DangerRule::validate`] to find out why. Compiles the pattern on every call:
    /// build a [`RuleSet`] to check many lines.
    pub fn matches(&self, text: &str) -> bool {
        self.enabled && Matcher::compile(self).is_ok_and(|m| m.matches(text))
    }

    /// Checks that the pattern is not empty and, for a regular expression, compiles.
    /// Errors carry rule index 0; [`validate_rules`] numbers them.
    pub fn validate(&self) -> Result<(), RuleError> {
        Matcher::compile(self).map(|_| ()).map_err(|e| e.at(0))
    }

    /// True when [`DangerRule::validate`] passes.
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }
}

enum Matcher {
    Substring(String),
    Pattern(Regex),
}

/// A compile failure before the rule's index is known.
enum CompileError {
    Empty,
    Regex(String, String),
}

impl CompileError {
    fn at(self, rule: usize) -> RuleError {
        match self {
            CompileError::Empty => RuleError::EmptyPattern { rule },
            CompileError::Regex(pattern, message) => RuleError::InvalidRegex { rule, pattern, message },
        }
    }
}

/// Compiles a rule's pattern, or takes it from those compiled before. Rule lists are compiled
/// again whenever a map is checked or the map regex is drawn, and compiling every pattern of
/// the catalogue takes tens of milliseconds; a pattern compiled once is kept (a compiled
/// pattern is shared, not copied, when it is cloned).
fn compiled(pattern: &str) -> Result<Regex, String> {
    /// Patterns typed one character at a time each pass through here; the cache is emptied
    /// rather than allowed to grow without end.
    const MAX_KEPT: usize = 4096;
    static KEPT: OnceLock<Mutex<HashMap<String, Result<Regex, String>>>> = OnceLock::new();
    let kept = KEPT.get_or_init(Default::default);
    if let Some(found) = kept.lock().ok().and_then(|k| k.get(pattern).cloned()) {
        return found;
    }
    let made = RegexBuilder::new(pattern).case_insensitive(true).size_limit(REGEX_SIZE_LIMIT).build().map_err(|e| e.to_string());
    if let Ok(mut k) = kept.lock() {
        if k.len() >= MAX_KEPT {
            k.clear();
        }
        k.insert(pattern.to_owned(), made.clone());
    }
    made
}

impl Matcher {
    fn compile(rule: &DangerRule) -> Result<Matcher, CompileError> {
        if rule.pattern.trim().is_empty() {
            return Err(CompileError::Empty);
        }
        if rule.regex {
            compiled(&rule.pattern).map(Matcher::Pattern).map_err(|e| CompileError::Regex(rule.pattern.clone(), e))
        } else {
            Ok(Matcher::Substring(rule.pattern.to_lowercase()))
        }
    }

    /// `lower` is `line` in lower case: made once for every rule, not once per rule.
    fn matches_line(&self, line: &str, lower: &str) -> bool {
        match self {
            Matcher::Substring(needle) => lower.contains(needle),
            Matcher::Pattern(re) => re.is_match(line),
        }
    }

    /// Any line, or (for modifiers of several lines) the lines joined with spaces.
    fn matches(&self, text: &str) -> bool {
        self.matches_lowered(text, &text.to_lowercase())
    }

    /// [`Matcher::matches`] with the text's lower case at hand.
    fn matches_lowered(&self, text: &str, lower: &str) -> bool {
        if !text.contains('\n') {
            return self.matches_line(text.trim(), lower.trim());
        }
        let joined = |t: &str| t.lines().map(str::trim).collect::<Vec<_>>().join(" ");
        text.lines().zip(lower.lines()).any(|(l, low)| self.matches_line(l.trim(), low.trim())) || self.matches_line(&joined(text), &joined(lower))
    }
}

/// Every problem in a rule list, with the index of the rule it is about. Disabled rules are
/// checked too, so that a rule cannot silently break while it is switched off.
pub fn validate_rules(rules: &[DangerRule]) -> Vec<RuleError> {
    rules.iter().enumerate().filter_map(|(i, r)| Matcher::compile(r).err().map(|e| e.at(i))).collect()
}

/// One reported modifier of an item.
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
    /// [`DangerRule::id`] of the rule that matched; empty for the player's own rules.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule_id: String,
    /// [`DangerRule::note`] of the rule that matched.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// A rule list with its patterns compiled once.
///
/// Which rule a modifier gets: the player's own rules (those without an id) come first,
/// the most severe matching one winning and the earliest among equals. Only when none of
/// them matches does the catalogue decide, and there the *first* rule in catalogue order
/// that matches owns the line, switched on or not. So switching a built-in rule off hides
/// its lines instead of handing them to a broader rule further down, and a profile's
/// severity for `curse-enfeeble` is not overruled by the general `curse-other`. A modifier
/// of several lines gets the rating of its worst line.
pub struct RuleSet {
    rules: Vec<DangerRule>,
    matchers: Vec<Option<Matcher>>,
}

impl fmt::Debug for RuleSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleSet").field("rules", &self.rules).finish()
    }
}

impl RuleSet {
    /// Compiles `rules`; fails with every problem found when any rule is broken.
    pub fn new(rules: Vec<DangerRule>) -> Result<RuleSet, Vec<RuleError>> {
        let (set, errors) = RuleSet::lenient(rules);
        if errors.is_empty() { Ok(set) } else { Err(errors) }
    }

    /// Compiles `rules`, leaving broken ones out of the matching, and returns what was
    /// wrong with them so that the caller can tell the player.
    pub fn lenient(rules: Vec<DangerRule>) -> (RuleSet, Vec<RuleError>) {
        let mut errors = Vec::new();
        let matchers = rules
            .iter()
            .enumerate()
            .map(|(i, r)| match Matcher::compile(r) {
                Ok(m) => Some(m),
                Err(e) => {
                    errors.push(e.at(i));
                    None
                }
            })
            .collect();
        (RuleSet { rules, matchers }, errors)
    }

    /// The built-in rules of a game.
    pub fn defaults(game: Game) -> RuleSet {
        RuleSet::lenient(default_danger_rules(game)).0
    }

    /// The rules, in the order given.
    pub fn rules(&self) -> &[DangerRule] {
        &self.rules
    }

    fn hit(&self, i: usize, text: &str, lower: &str) -> bool {
        self.matchers[i].as_ref().is_some_and(|m| m.matches_lowered(text, lower))
    }

    /// The rule that rates `text` (one modifier, possibly of several lines), with its
    /// index. See the type's description for the precedence.
    pub fn classify(&self, text: &str) -> Option<(usize, &DangerRule)> {
        let lower = text.to_lowercase();
        let mut best: Option<usize> = None;
        for (i, rule) in self.rules.iter().enumerate() {
            if rule.id.is_empty() && rule.enabled && best.is_none_or(|b| rule.severity > self.rules[b].severity) && self.hit(i, text, &lower) {
                best = Some(i);
            }
        }
        if best.is_none() {
            // Each line has one owner; a modifier of several lines gets its worst line.
            for (line, low) in text.lines().zip(lower.lines()) {
                let owner = (0..self.rules.len()).find(|&i| !self.rules[i].id.is_empty() && self.hit(i, line, low)).filter(|&i| self.rules[i].enabled);
                if let Some(i) = owner
                    && best.is_none_or(|b| self.rules[i].severity > self.rules[b].severity)
                {
                    best = Some(i);
                }
            }
        }
        best.map(|i| (i, &self.rules[i]))
    }

    /// Rates every modifier of `item`. Each modifier is reported at most once. Ordered
    /// most severe first ([`Severity::Good`] last), then by position on the item.
    pub fn analyze(&self, item: &ParsedItem) -> Vec<MapModWarning> {
        let mut out: Vec<MapModWarning> = item
            .modifiers
            .iter()
            .enumerate()
            .filter_map(|(mod_index, m)| {
                self.classify(&m.text).map(|(rule_index, rule)| MapModWarning {
                    mod_index,
                    text: m.text.clone(),
                    severity: rule.severity,
                    label: rule.label.clone(),
                    rule_index,
                    rule_id: rule.id.clone(),
                    note: rule.note.clone(),
                })
            })
            .collect();
        out.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.mod_index.cmp(&b.mod_index)));
        out
    }

    /// The whole check of one item: see [`MapCheck`].
    pub fn check(&self, item: &ParsedItem) -> MapCheck {
        let (good, dangers): (Vec<MapModWarning>, Vec<MapModWarning>) = self.analyze(item).into_iter().partition(|w| w.severity == Severity::Good);
        let reported: BTreeSet<usize> = good.iter().chain(&dangers).map(|w| w.mod_index).collect();
        let (mut recognised, mut unknown) = (Vec::new(), Vec::new());
        for (i, m) in item.modifiers.iter().enumerate() {
            if reported.contains(&i) {
                continue;
            }
            if m.text.lines().all(|l| classify_map_line(item.game, l).is_some()) { recognised.push(i) } else { unknown.push(i) }
        }
        MapCheck { worst: dangers.first().map(|w| w.severity), dangers, good, recognised, unknown }
    }
}

/// Result of [`RuleSet::check`] / [`check_map`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapCheck {
    /// Modifiers rated info, warning or deadly, most severe first.
    pub dangers: Vec<MapModWarning>,
    /// Modifiers rated good.
    pub good: Vec<MapModWarning>,
    /// Indices of modifiers no rule reports but the built-in catalogue knows (harmless
    /// lines, or lines of a rule that was switched off).
    pub recognised: Vec<usize>,
    /// Indices of modifiers nothing knows: neither a rule nor the catalogue. Show these as
    /// "not checked" rather than as safe.
    pub unknown: Vec<usize>,
    /// Severity of the worst danger, if any.
    pub worst: Option<Severity>,
}

/// Checks every modifier of `item` against `rules` and returns the reported ones; see
/// [`RuleSet`] for which rule wins and [`RuleSet::analyze`] for the order. Broken rules
/// never match here: validate the list with [`validate_rules`] or build a [`RuleSet`] to
/// learn about them.
pub fn analyze_map_mods(item: &ParsedItem, rules: &[DangerRule]) -> Vec<MapModWarning> {
    RuleSet::lenient(rules.to_vec()).0.analyze(item)
}

/// [`RuleSet::check`] for a plain rule list. Broken rules never match (see [`analyze_map_mods`]).
pub fn check_map(item: &ParsedItem, rules: &[DangerRule]) -> MapCheck {
    RuleSet::lenient(rules.to_vec()).0.check(item)
}

/// What a catalogue rule is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModGroup {
    /// Changes what players can do or how much they take.
    Player,
    /// Changes the monsters.
    Monsters,
    /// Changes the map boss.
    Boss,
    /// Ground effects and other things in the area.
    Area,
    /// More monsters, more loot, extra content.
    Reward,
    /// Fixed lines of the item itself (influence, blight notes).
    Item,
    /// Heist contract and blueprint modifiers.
    Heist,
    /// Expedition logbook lines.
    Expedition,
}

/// One rule of the built-in catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapModRule {
    /// Stable id, unique within a game: `no-regen`, `reflect-physical`. Profiles refer to it.
    pub id: String,
    /// Short label, e.g. `No regen`.
    pub label: String,
    pub group: ModGroup,
    /// Default rating; `None` for lines that are recognised but not reported.
    #[serde(default)]
    pub severity: Option<Severity>,
    /// Case-insensitive regular expression for one modifier line, `#` standing for a number.
    pub pattern: String,
    /// Why it matters, when that is not obvious from the label.
    #[serde(default)]
    pub note: String,
    /// Lines in the game's wording that this rule owns.
    #[serde(default)]
    pub examples: Vec<String>,
}

impl MapModRule {
    /// The pattern as an ordinary regular expression (`#` replaced by a number pattern).
    pub fn regex_pattern(&self) -> String {
        self.pattern.replace('#', r"[+-]?\d+(?:\.\d+)?")
    }

    /// This rule as a [`DangerRule`] of the given severity.
    pub fn to_rule(&self, severity: Severity) -> DangerRule {
        DangerRule { pattern: self.regex_pattern(), regex: true, severity, label: self.label.clone(), enabled: true, id: self.id.clone(), note: self.note.clone() }
    }
}

struct Catalogue {
    rules: Vec<MapModRule>,
    compiled: Vec<Option<Regex>>,
}

fn catalogue(game: Game) -> &'static Catalogue {
    static CATALOGUES: OnceLock<[Catalogue; 2]> = OnceLock::new();
    let all = CATALOGUES.get_or_init(|| {
        let load = |json: &str| {
            #[derive(Deserialize)]
            struct File {
                rules: Vec<MapModRule>,
            }
            // The embedded files are checked by the tests; a broken one yields no rules.
            let rules = serde_json::from_str::<File>(json).map(|f| f.rules).unwrap_or_default();
            let compiled = rules.iter().map(|r| RegexBuilder::new(&r.regex_pattern()).case_insensitive(true).build().ok()).collect();
            Catalogue { rules, compiled }
        };
        [load(POE1_RULES), load(POE2_RULES)]
    });
    match game {
        Game::Poe1 => &all[0],
        Game::Poe2 => &all[1],
    }
}

/// The built-in catalogue of a game, in matching order.
pub fn map_mod_rules(game: Game) -> &'static [MapModRule] {
    &catalogue(game).rules
}

/// The catalogue rule with the given id.
pub fn map_mod_rule(game: Game, id: &str) -> Option<&'static MapModRule> {
    map_mod_rules(game).iter().find(|r| r.id == id)
}

/// The catalogue rule that owns one modifier line: the first one, in catalogue order,
/// whose pattern matches. `None` means the catalogue does not know the line.
pub fn classify_map_line(game: Game, line: &str) -> Option<&'static MapModRule> {
    let c = catalogue(game);
    let line = line.trim();
    c.compiled.iter().position(|re| re.as_ref().is_some_and(|re| re.is_match(line))).map(|i| &c.rules[i])
}

/// Built-in rule list for a game's maps (PoE1) or waystones (PoE2): every catalogue rule
/// that has a severity, in catalogue order, with [`DangerRule::id`] set.
pub fn default_danger_rules(game: Game) -> Vec<DangerRule> {
    map_mod_rules(game).iter().filter_map(|r| r.severity.map(|s| r.to_rule(s))).collect()
}

/// What one build makes of map modifiers. All sets hold catalogue rule ids
/// ([`MapModRule::id`], listed by [`map_mod_rules`]): `reflect-physical`, `no-regen`,
/// `no-leech`, ...
///
/// When an id is in several places the order is: `cannot_run`, `wanted`, `ignore`,
/// `severities`, then the catalogue's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MapProfile {
    /// Name to show, e.g. the build's name.
    pub name: String,
    /// Modifiers the build cannot run at all: rated [`Severity::Deadly`].
    pub cannot_run: BTreeSet<String>,
    /// Modifiers that do not affect the build: not reported.
    pub ignore: BTreeSet<String>,
    /// Modifiers the player wants: rated [`Severity::Good`].
    pub wanted: BTreeSet<String>,
    /// Any other rating, by rule id.
    pub severities: BTreeMap<String, Severity>,
    /// The player's own rules; they take precedence over the catalogue (see [`RuleSet`]).
    pub rules: Vec<DangerRule>,
}

impl MapProfile {
    /// Everything wrong with the profile for `game`: ids the catalogue does not have and
    /// broken own rules. Empty when the profile is fine.
    pub fn validate(&self, game: Game) -> Vec<RuleError> {
        let known: BTreeSet<&str> = map_mod_rules(game).iter().map(|r| r.id.as_str()).collect();
        let ids: BTreeSet<&String> = self.cannot_run.iter().chain(&self.ignore).chain(&self.wanted).chain(self.severities.keys()).collect();
        let mut errors: Vec<RuleError> = ids.into_iter().filter(|id| !known.contains(id.as_str())).map(|id| RuleError::UnknownRule { id: id.clone() }).collect();
        errors.extend(validate_rules(&self.rules));
        errors
    }

    /// The rating this profile gives a catalogue rule: `None` when it is not reported.
    pub fn severity_of(&self, rule: &MapModRule) -> Option<Severity> {
        if self.cannot_run.contains(&rule.id) {
            Some(Severity::Deadly)
        } else if self.wanted.contains(&rule.id) {
            Some(Severity::Good)
        } else if self.ignore.contains(&rule.id) {
            None
        } else {
            self.severities.get(&rule.id).copied().or(rule.severity)
        }
    }

    /// The rule list of this profile for `game`: the own rules, then every catalogue rule
    /// with the profile's rating. Rules the profile ignores, and catalogue rules that are
    /// not reported by default, are included switched off so that they keep owning their
    /// lines and a settings page can list them.
    pub fn danger_rules(&self, game: Game) -> Vec<DangerRule> {
        let mut rules = self.rules.clone();
        for rule in &mut rules {
            rule.id.clear();
        }
        rules.extend(map_mod_rules(game).iter().map(|r| match self.severity_of(r) {
            Some(severity) => r.to_rule(severity),
            None => DangerRule { enabled: false, ..r.to_rule(r.severity.unwrap_or(Severity::Info)) },
        }));
        rules
    }

    /// [`MapProfile::danger_rules`] compiled; fails with [`MapProfile::validate`]'s findings.
    pub fn rule_set(&self, game: Game) -> Result<RuleSet, Vec<RuleError>> {
        let errors = self.validate(game);
        if !errors.is_empty() {
            return Err(errors);
        }
        RuleSet::new(self.danger_rules(game))
    }
}

/// Why [`suggest_profile`] put a rule where it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileReason {
    /// Catalogue rule id.
    pub rule_id: String,
    /// The suggested rating; `None` when the suggestion is to ignore the modifier.
    pub severity: Option<Severity>,
    /// What in the build led to it, for display.
    pub reason: String,
}

/// Result of [`suggest_profile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSuggestion {
    pub profile: MapProfile,
    /// One entry per rule the suggestion touches, in catalogue order.
    pub reasons: Vec<ProfileReason>,
}

fn number(build: &Build, label: &str) -> Option<f64> {
    let stated = build.extras.stats.iter().find(|(l, _)| l == label).and_then(|(_, v)| v.replace([',', '%'], "").trim().parse().ok());
    stated.or_else(|| build.extras.zero_stats.iter().any(|l| l == label).then_some(0.0))
}

/// Skills that place totems without saying so in their name.
const TOTEM_SKILLS: [&str; 4] = ["Ancestral Protector", "Ancestral Warchief", "Earthbreaker", "Searing Bond"];

/// Curses that are hexes, of both games.
const HEXES: [&str; 11] = [
    "Bane", "Conductivity", "Despair", "Elemental Weakness", "Enfeeble", "Flammability", "Frostbite", "Hypothermia", "Punishment", "Temporal Chains", "Vulnerability",
];

/// Whether a gem is one of these skills, its Vaal version, its support or a transfigured one
/// (`Searing Bond of Detonation`).
fn is_skill(gem: &str, names: &[&str]) -> bool {
    let gem = gem.to_ascii_lowercase();
    let gem = gem.strip_prefix("vaal ").unwrap_or(&gem);
    names.iter().any(|n| gem.strip_prefix(n.to_ascii_lowercase().as_str()).is_some_and(|rest| rest.is_empty() || rest == " support" || rest.starts_with(" of ")))
}

/// Suggests a [`MapProfile`] from what a build says about itself.
///
/// `keystones` are the names of the keystones the build allocates. A [`Build`] stores
/// passive nodes by id only, so the caller resolves them (the app's tree view has them);
/// pass an empty slice when they are unknown. Keystones granted by items are read from
/// the build's item modifiers.
///
/// Only conclusions that follow from the data are drawn, each with its reason:
///
/// * skills that deal their damage through totems, traps, mines or minions make reflect
///   irrelevant to the character, and decide whether the totem, trap, mine and minion
///   modifiers of tier 17 maps matter;
/// * Ancestral Bond, Avatar of Fire, Chaos Inoculation, Blood Magic, Point Blank,
///   Elemental Equilibrium, Elemental Overload, Resolute Technique and Mind Over Matter
///   each switch specific modifiers off or raise them;
/// * a Righteous Fire build needs its regeneration;
/// * Path of Building's saved numbers, when present, tell whether the build leeches,
///   blocks or crits at all, and whether it leans on block or spell suppression;
/// * curses among the gems and items decide whether less curse effect matters, and whether
///   any of them is a hex decides about immunity to hexes.
///
/// What is **not** inferred, because the build data does not say it reliably: whether the
/// main skill's hit damage is physical or elemental (so reflect is left at the default
/// for ordinary hit builds), flask dependence, and anything for PoE2 beyond the rules
/// both catalogues share. Treat the result as a starting point for the player to edit.
pub fn suggest_profile(build: &Build, keystones: &[String]) -> ProfileSuggestion {
    let game = build.game;
    let mut profile = MapProfile { name: build.name.clone(), ..MapProfile::default() };
    let mut found: Vec<ProfileReason> = Vec::new();
    let mut set = |profile: &mut MapProfile, id: &str, severity: Option<Severity>, reason: String| {
        if map_mod_rule(game, id).is_none() || found.iter().any(|r| r.rule_id == id) {
            return;
        }
        match severity {
            Some(Severity::Deadly) => {
                profile.cannot_run.insert(id.to_string());
            }
            Some(s) => {
                profile.severities.insert(id.to_string(), s);
            }
            None => {
                profile.ignore.insert(id.to_string());
            }
        }
        found.push(ProfileReason { rule_id: id.to_string(), severity, reason });
    };

    let groups: Vec<_> = build.skill_groups.iter().filter(|g| g.enabled).collect();
    let main_groups: Vec<_> = if groups.iter().any(|g| g.main) { groups.iter().copied().filter(|g| g.main).collect() } else { Vec::new() };
    let gems = |main_only: bool| {
        let source = if main_only { &main_groups } else { &groups };
        source.iter().flat_map(|g| g.gems.iter().filter(|gem| gem.enabled)).collect::<Vec<_>>()
    };
    let lower = |s: &str| s.to_ascii_lowercase();
    let word = |name: &str, w: &str| lower(name).split(|c: char| !c.is_ascii_alphabetic()).any(|part| part == w);
    let active_set = build.item_sets.iter().find(|s| s.active).or(build.item_sets.first());
    let item_mods: Vec<String> = active_set.iter().flat_map(|s| s.slots.iter()).flat_map(|(_, item)| item.mods.iter()).map(|m| m.trim().to_string()).collect();
    let keystone = |name: &str| keystones.iter().any(|k| k.eq_ignore_ascii_case(name)) || item_mods.iter().any(|m| m.eq_ignore_ascii_case(name));
    let is_totem = |name: &str| word(name, "totem") || word(name, "ballista") || is_skill(name, &TOTEM_SKILLS);

    // Who deals the main skill's damage.
    let main = gems(true);
    let proxy = if keystone("Ancestral Bond") {
        Some("Ancestral Bond means only your totems deal damage".to_string())
    } else if let Some(g) = main.iter().find(|g| is_totem(&g.name)) {
        Some(format!("the main skill is used by totems ({})", g.name))
    } else if let Some(g) = main.iter().find(|g| word(&g.name, "trap")) {
        Some(format!("the main skill is a trap ({})", g.name))
    } else if let Some(g) = main.iter().find(|g| word(&g.name, "mine")) {
        Some(format!("the main skill is a mine ({})", g.name))
    } else {
        main.iter().find(|g| !g.support && g.minion.is_some()).map(|g| format!("the main skill's damage is dealt by minions ({})", g.name))
    };
    if let Some(why) = &proxy {
        for id in ["reflect-physical", "reflect-elemental"] {
            set(&mut profile, id, None, format!("Reflected damage does not reach the character: {why}."));
        }
    } else if keystone("Avatar of Fire") {
        set(&mut profile, "reflect-physical", None, "Avatar of Fire: the build deals no physical damage.".to_string());
    }

    // Modifiers that only matter to a kind of skill the build uses.
    let all = gems(false);
    let uses = |w: &str| all.iter().find(|g| word(&g.name, w)).map(|g| g.name.clone());
    let totem = all.iter().find(|g| is_totem(&g.name)).map(|g| g.name.clone());
    let minion = all.iter().find(|g| !g.support && g.minion.is_some()).map(|g| g.name.clone());
    for (ids, user, kind) in [
        (&["fewer-totems", "totem-damage-to-summoner"][..], totem, "totems"),
        (&["fewer-traps"][..], uses("trap"), "traps"),
        (&["fewer-mines"][..], uses("mine"), "mines"),
        (&["minion-speed"][..], minion.clone(), "minions"),
    ] {
        for id in ids {
            match &user {
                Some(gem) => set(&mut profile, id, Some(Severity::Warning), format!("The build uses {kind} ({gem}).")),
                None if !all.is_empty() => set(&mut profile, id, None, format!("The build has no {kind}.")),
                None => {}
            }
        }
    }
    if let Some(gem) = &minion {
        set(&mut profile, "damage-per-ally", Some(Severity::Warning), format!("Minions count as allies ({gem})."));
    }

    // Keystones.
    if keystone("Chaos Inoculation") {
        for id in ["poison", "extra-chaos", "wither", "desecrated-ground"] {
            set(&mut profile, id, None, "Chaos Inoculation: immune to chaos damage.".to_string());
        }
        if game == Game::Poe2 {
            set(&mut profile, "bleed", None, "Chaos Inoculation: immune to bleeding.".to_string());
        }
    }
    if keystone("Blood Magic") {
        set(&mut profile, "blood-magic", None, "The build already has Blood Magic.".to_string());
    }
    if keystone("Point Blank") {
        set(&mut profile, "point-blank", None, "The build already has Point Blank.".to_string());
    }
    if keystone("Elemental Equilibrium") {
        set(&mut profile, "elemental-equilibrium", None, "The build already has Elemental Equilibrium.".to_string());
        set(&mut profile, "no-exposure", Some(Severity::Warning), "Elemental Equilibrium works by inflicting Exposure.".to_string());
    }
    for name in ["Elemental Overload", "Resolute Technique"] {
        if keystone(name) {
            set(&mut profile, "crit-resist", None, format!("{name}: the build does not rely on critical strike damage."));
        }
    }
    if keystone("Mind Over Matter") {
        set(&mut profile, "no-regen", Some(Severity::Deadly), "Mind Over Matter: mana is part of the life pool and needs regeneration.".to_string());
    }
    if all.iter().any(|g| g.name.eq_ignore_ascii_case("Righteous Fire") || g.name.eq_ignore_ascii_case("Vaal Righteous Fire")) {
        set(&mut profile, "no-regen", Some(Severity::Deadly), "Righteous Fire burns the character; without regeneration it kills.".to_string());
        set(&mut profile, "less-recovery", Some(Severity::Deadly), "Righteous Fire is sustained by life recovery.".to_string());
    }

    // Path of Building's numbers, when the build carries them.
    let life = number(build, "Life").filter(|l| *l > 0.0);
    // Only what it says is zero: a missing stat may be one this version saves under another name,
    // as newer ones do with the chance to block ("effective").
    let first = |labels: &[&str]| labels.iter().find_map(|l| number(build, l));
    let zero = |labels: &[&str]| first(labels) == Some(0.0);
    let block = first(&["Block chance % (effective)", "Block chance %"]);
    let spell_block = first(&["Spell block chance % (effective)", "Spell block chance %"]);
    if let (Some(life), Some(life_leech)) = (life, number(build, "Life leech / s"))
        && life_leech >= life * 0.1
    {
        let reason = format!("Path of Building counts {life_leech:.0} life leeched per second, {:.0}% of the life pool.", life_leech / life * 100.0);
        set(&mut profile, "no-leech", Some(Severity::Deadly), reason.clone());
        set(&mut profile, "less-leech", Some(Severity::Warning), reason);
    }
    if zero(&["Life leech / s"]) && zero(&["Energy shield leech / s"]) && zero(&["Mana leech / s"]) {
        for id in ["no-leech", "less-leech"] {
            set(&mut profile, id, None, "Path of Building counts no life, mana or energy shield leech.".to_string());
        }
    }
    if block == Some(0.0) && spell_block == Some(0.0) {
        for id in ["less-block", "no-block"] {
            set(&mut profile, id, None, "The build has no chance to block.".to_string());
        }
    } else if let Some((much, what)) = [(block, "block"), (spell_block, "spell block")].into_iter().find_map(|(b, what)| Some((b.filter(|b| *b >= 50.0)?, what))) {
        for id in ["less-block", "no-block"] {
            set(&mut profile, id, Some(Severity::Deadly), format!("The build relies on {much:.0}% {what} chance."));
        }
    }
    if let Some(s) = first(&["Spell suppression chance % (effective)", "Spell suppression chance %"]).filter(|s| *s >= 75.0) {
        set(&mut profile, "no-suppression", Some(Severity::Deadly), format!("The build relies on {s:.0}% spell suppression."));
    }
    // The chance after accuracy and luck can be far below or above the skill's own; a build that
    // scales critical strikes is high on one of the two.
    let crits = ["Critical hit chance %", "Critical hit chance % (before accuracy and luck)", "Critical hit chance % (before luck)"];
    if let Some(crit) = crits.iter().filter_map(|l| number(build, l)).reduce(f64::max) {
        if crit < 10.0 {
            set(&mut profile, "crit-resist", None, format!("The main skill's critical strike chance is {crit:.1}%."));
        } else if crit >= 40.0 {
            set(&mut profile, "crit-resist", Some(Severity::Warning), format!("The main skill's critical strike chance is {crit:.0}%."));
        }
    }

    // Curses. Marks are curses in the first game, and only hexes are stopped by immunity to hexes.
    // In the second game curse effect has nothing to do with marks.
    let curses = |line: &str| {
        let line = lower(line);
        line.contains("curse") && !line.starts_with("you are") && HEXES.iter().any(|h| line.contains(&h.to_ascii_lowercase()))
    };
    let hex_gem = all.iter().find(|g| !g.support && is_skill(&g.name, &HEXES));
    let mark_gem = all.iter().find(|g| !g.support && word(&g.name, "mark"));
    let hex_item = item_mods.iter().find(|m| curses(m));
    match (hex_gem, hex_item, mark_gem) {
        (Some(gem), ..) => set(&mut profile, "less-curse-effect", Some(Severity::Warning), format!("The build curses with {}.", gem.name)),
        (None, Some(line), _) => set(&mut profile, "less-curse-effect", Some(Severity::Warning), format!("An item curses ({line}).")),
        (None, None, Some(gem)) if game == Game::Poe1 => {
            set(&mut profile, "less-curse-effect", Some(Severity::Warning), format!("The build curses with {}.", gem.name));
            set(&mut profile, "hexproof", None, format!("{} is a mark, not a hex.", gem.name));
        }
        (None, None, None) if !all.is_empty() && !item_mods.is_empty() => {
            for id in ["hexproof", "less-curse-effect"] {
                set(&mut profile, id, None, "The build applies no curses.".to_string());
            }
        }
        _ => {}
    }

    let order: BTreeMap<&str, usize> = map_mod_rules(game).iter().enumerate().map(|(i, r)| (r.id.as_str(), i)).collect();
    found.sort_by_key(|r| order.get(r.rule_id.as_str()).copied().unwrap_or(usize::MAX));
    ProfileSuggestion { profile, reasons: found }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(name: &str) -> String {
        let path = format!("{}/../../testdata/reference/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    #[test]
    fn catalogues_load_and_own_their_examples() {
        for game in [Game::Poe1, Game::Poe2] {
            let c = catalogue(game);
            assert!(c.rules.len() > 50, "{game:?}: {}", c.rules.len());
            assert!(c.compiled.iter().all(Option::is_some), "{game:?}: a pattern does not compile");
            let mut ids = BTreeSet::new();
            for rule in &c.rules {
                assert!(ids.insert(rule.id.as_str()), "{game:?}: duplicate id {}", rule.id);
                assert!(!rule.label.is_empty() && !rule.examples.is_empty(), "{game:?}: {} needs a label and an example", rule.id);
                for example in &rule.examples {
                    let owner = classify_map_line(game, example).map(|r| r.id.as_str());
                    assert_eq!(owner, Some(rule.id.as_str()), "{game:?}: {example:?}");
                }
            }
            // The default rules are the rated part of the catalogue, ids kept.
            let defaults = default_danger_rules(game);
            assert_eq!(defaults.len(), c.rules.iter().filter(|r| r.severity.is_some()).count());
            assert!(validate_rules(&defaults).is_empty());
            assert!(defaults.iter().all(|r| r.regex && r.enabled && !r.id.is_empty()));
            assert!(defaults.iter().any(|r| r.severity == Severity::Good) && defaults.iter().any(|r| r.severity == Severity::Deadly));
        }
    }

    /// Every text line of every area modifier RePoE knows must be owned by a catalogue rule.
    #[test]
    fn whole_repoe_modifier_pool_is_classified() {
        for game in [Game::Poe1, Game::Poe2] {
            let g = game.short();
            let table = crate::ModTable::from_repoe(game, &reference(&format!("{g}_base_items.json")), &reference(&format!("{g}_mods.json")), &[]).unwrap();
            let mut lines = 0;
            let mut unmatched = BTreeSet::new();
            let mut used = BTreeSet::new();
            for m in table.mods().iter().filter(|m| m.domain == "area") {
                // Roll ranges resolved the way an item shows them.
                let sample = crate::mapregex::resolve_ranges(&m.text);
                for line in sample.lines().filter(|l| !l.trim().is_empty()) {
                    lines += 1;
                    match classify_map_line(game, line) {
                        Some(rule) => {
                            used.insert(rule.id.as_str());
                        }
                        None => {
                            unmatched.insert(line.to_string());
                        }
                    }
                }
            }
            assert!(lines > 100, "{game:?}: only {lines} lines");
            assert!(unmatched.is_empty(), "{game:?}: unclassified modifier lines: {unmatched:#?}");
            assert!(used.len() > 40, "{game:?}: {}", used.len());
        }
    }

    /// Exile UI's map-info files list the modifier lines its own map check knows, `|`
    /// separating the lines of one entry and `#` standing for a number (without `%`).
    #[test]
    fn exile_ui_modifier_list_is_classified() {
        for (game, file) in [(Game::Poe1, "exile_ui_map_info_poe1.txt"), (Game::Poe2, "exile_ui_map_info_poe2.txt")] {
            let text = reference(file);
            let mut checked = 0;
            let mut unmatched = Vec::new();
            let mut in_mods = false;
            for raw in text.lines() {
                let line = raw.split(";##").next().unwrap_or("").trim();
                let Some(section) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else { continue };
                if section == "unknown mod" {
                    in_mods = true;
                    continue;
                }
                if !in_mods {
                    continue;
                }
                for part in section.split('|') {
                    // The list drops the percent sign and the sign of numbers; put a plain number back.
                    let candidates = [part.replace('#', "10%"), part.replace('#', "10"), format!("10% {part}")];
                    checked += 1;
                    if !candidates.iter().any(|c| classify_map_line(game, c).is_some()) {
                        unmatched.push(part.to_string());
                    }
                }
            }
            assert!(checked > 60, "{game:?}: {checked}");
            assert!(unmatched.is_empty(), "{game:?}: lines of Exile UI's list nothing owns: {unmatched:#?}");
        }
    }

    #[test]
    fn audit_misses_are_covered() {
        let rated = |game, line: &str| RuleSet::defaults(game).classify(line).map(|(_, r)| (r.id.clone(), r.severity));
        assert_eq!(rated(Game::Poe2, "Monster Damage Penetrates 14% Elemental Resistances"), Some(("penetration".into(), Severity::Warning)));
        assert_eq!(rated(Game::Poe1, "Area contains Petrification Statues"), Some(("petrification-statues".into(), Severity::Warning)));
        assert_eq!(rated(Game::Poe2, "Players are periodically Cursed with Temporal Chains"), Some(("curse-temporal-chains".into(), Severity::Warning)));
        assert_eq!(rated(Game::Poe1, "Monsters reflect 18% of Physical Damage"), Some(("reflect-physical".into(), Severity::Deadly)));
        for line in [
            "Monsters deal 102% extra Physical Damage as Fire",
            "Monsters' Action Speed cannot be modified to below Base Value\nMonsters' Movement Speed cannot be modified to below Base Value",
            "Monsters cannot be Taunted",
            "The Maven interferes with Players",
            "Monsters Maim on Hit with Attacks",
            "Monsters Hinder on Hit with Spells",
            "Monsters Blind on Hit",
            "Monsters' Attacks have 60% chance to Impale on Hit",
            "Debuffs on Monsters expire 100% faster",
            "Rare monsters in area Temporarily Revive on death",
            "Area has patches of Chilled Ground",
            "Unique Boss deals 20% increased Damage",
            "Monsters gain a Power Charge on Hit",
        ] {
            assert!(rated(Game::Poe1, line).is_some(), "{line}");
        }
        for line in ["Monsters deal 16% of Damage as Extra Fire", "Monsters Break Armour equal to 26% of Physical Damage dealt", "Monsters have 20% chance to inflict Bleeding on Hit"] {
            assert!(rated(Game::Poe2, line).is_some(), "{line}");
        }
    }

    #[test]
    fn user_rules_substring_regex_and_good() {
        let sub = DangerRule::from_config("Temporal Chains", "substring", "deadly", "TC").unwrap();
        assert!(!sub.regex && sub.severity == Severity::Deadly);
        assert!(sub.matches("Players are Cursed with temporal chains"));
        // A substring is literal text, not a pattern.
        let literal = DangerRule::from_config("reflect \\d+%", "substring", "warning", "x").unwrap();
        assert!(!literal.matches("Monsters reflect 18% of Physical Damage"));
        let re = DangerRule::from_config(r"reflect \d+% of (physical|elemental)", "regex", "good", "I am immune").unwrap();
        assert!(re.regex && re.severity == Severity::Good);
        assert!(re.matches("Monsters REFLECT 18% of Elemental Damage"));

        // The player's own rule overrules the catalogue, even downwards.
        let mut rules = vec![re];
        rules.extend(default_danger_rules(Game::Poe1));
        let set = RuleSet::new(rules).unwrap();
        let (index, rule) = set.classify("Monsters reflect 18% of Physical Damage").unwrap();
        assert_eq!((index, rule.severity, rule.label.as_str()), (0, Severity::Good, "I am immune"));
        // Lines the own rule does not match keep their catalogue rating.
        assert_eq!(set.classify("Players cannot Regenerate Life, Mana or Energy Shield").unwrap().1.id, "no-regen");

        // A modifier of several lines can be matched across its lines.
        let across = DangerRule::regex("action speed .* movement speed", Severity::Warning, "both");
        assert!(across.matches("Monsters' Action Speed cannot be modified to below Base Value\nMonsters' Movement Speed cannot be modified to below Base Value"));
    }

    #[test]
    fn severities_parse_and_order() {
        for (text, severity) in [("good", Severity::Good), ("Wanted", Severity::Good), ("info", Severity::Info), ("warn", Severity::Warning), ("WARNING", Severity::Warning), ("deadly", Severity::Deadly), ("danger", Severity::Deadly)] {
            assert_eq!(text.parse::<Severity>(), Ok(severity));
        }
        assert_eq!("bad".parse::<Severity>(), Err(RuleError::UnknownSeverity { value: "bad".into() }));
        assert!(Severity::Good < Severity::Info && Severity::Info < Severity::Warning && Severity::Warning < Severity::Deadly);
        for s in Severity::ALL {
            assert_eq!(s.as_str().parse::<Severity>(), Ok(s));
            // Both the variant name and the lower-case name deserialise.
            assert_eq!(serde_json::from_str::<Severity>(&format!("\"{}\"", s.as_str())).unwrap(), s);
            assert_eq!(serde_json::from_str::<Severity>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        }
        assert!(!Severity::Good.is_danger() && Severity::Info.is_danger());
    }

    #[test]
    fn broken_rules_are_reported() {
        assert_eq!(DangerRule::from_config("(", "regex", "info", ""), Err(DangerRule::regex("(", Severity::Info, "").validate().unwrap_err()));
        assert!(matches!(DangerRule::regex("(", Severity::Info, "").validate(), Err(RuleError::InvalidRegex { rule: 0, .. })));
        assert_eq!(DangerRule::from_config("x", "glob", "info", ""), Err(RuleError::UnknownKind { value: "glob".into() }));
        assert_eq!(DangerRule::from_config("x", "regex", "fatal", ""), Err(RuleError::UnknownSeverity { value: "fatal".into() }));
        assert_eq!(DangerRule::from_config("  ", "substring", "info", ""), Err(RuleError::EmptyPattern { rule: 0 }));
        // An unbalanced bracket is fine as a substring.
        assert!(DangerRule::substring("(", Severity::Info, "").is_valid());

        let mut off = DangerRule::regex("[", Severity::Info, "off");
        off.enabled = false;
        let rules = vec![DangerRule::substring("ok", Severity::Info, "ok"), DangerRule::regex("a(", Severity::Deadly, "bad"), DangerRule::substring("", Severity::Info, "empty"), off];
        let errors = validate_rules(&rules);
        assert_eq!(errors.len(), 3);
        assert!(matches!(&errors[0], RuleError::InvalidRegex { rule: 1, pattern, .. } if pattern == "a("));
        assert_eq!(errors[1], RuleError::EmptyPattern { rule: 2 });
        assert!(matches!(&errors[2], RuleError::InvalidRegex { rule: 3, .. }));
        assert!(errors[0].to_string().starts_with("rule 2: `a(` is not a valid regular expression"));
        assert_eq!(RuleSet::new(rules.clone()).unwrap_err(), errors);
        // The lenient set still works with the good rule and hands the errors back.
        let (set, lenient_errors) = RuleSet::lenient(rules);
        assert_eq!(lenient_errors, errors);
        assert_eq!(set.classify("this is ok").map(|(i, _)| i), Some(0));
        assert!(set.classify("a(").is_none());
    }

    #[test]
    fn disabled_builtin_keeps_its_lines() {
        // Switching `curse-enfeeble` off must not hand Enfeeble to the general curse rule.
        let mut rules = default_danger_rules(Game::Poe1);
        let enfeeble = rules.iter().position(|r| r.id == "curse-enfeeble").unwrap();
        assert!(rules.iter().position(|r| r.id == "curse-other").unwrap() > enfeeble);
        let set = RuleSet::new(rules.clone()).unwrap();
        assert_eq!(set.classify("Players are Cursed with Enfeeble").unwrap().1.id, "curse-enfeeble");
        rules[enfeeble].enabled = false;
        let set = RuleSet::new(rules).unwrap();
        assert!(set.classify("Players are Cursed with Enfeeble").is_none());
        assert_eq!(set.classify("Players are Cursed with Silence").unwrap().1.id, "curse-other");
    }

    #[test]
    fn profiles_rerate_the_catalogue() {
        let mut profile = MapProfile { name: "RF Jugg".into(), ..MapProfile::default() };
        profile.cannot_run.insert("less-recovery".into());
        profile.ignore.insert("reflect-physical".into());
        profile.wanted.insert("twinned".into());
        profile.severities.insert("monster-life".into(), Severity::Info);
        profile.rules.push(DangerRule::substring("Drowning Orbs", Severity::Deadly, "nope"));
        assert!(profile.validate(Game::Poe1).is_empty());
        let set = profile.rule_set(Game::Poe1).unwrap();
        let rate = |line: &str| set.classify(line).map(|(_, r)| (r.label.clone(), r.severity));
        assert_eq!(rate("Players have 60% less Recovery Rate of Life and Energy Shield"), Some(("Less recovery".into(), Severity::Deadly)));
        assert_eq!(rate("Monsters reflect 18% of Physical Damage"), None);
        assert_eq!(rate("Monsters reflect 18% of Elemental Damage"), Some(("Elemental reflect".into(), Severity::Deadly)));
        assert_eq!(rate("Area contains two Unique Bosses"), Some(("Twinned boss".into(), Severity::Good)));
        assert_eq!(rate("93% more Monster Life"), Some(("Monster life".into(), Severity::Info)));
        assert_eq!(rate("Area contains Drowning Orbs"), Some(("nope".into(), Severity::Deadly)));
        // Unrated catalogue lines stay unreported.
        assert_eq!(rate("Area is inhabited by Skeletons"), None);
        // One rule per catalogue entry plus the own rule, so a settings page can list all.
        assert_eq!(set.rules().len(), map_mod_rules(Game::Poe1).len() + 1);

        // Serialisable, and tolerant of missing fields.
        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<MapProfile>(&json).unwrap(), profile);
        let sparse: MapProfile = serde_json::from_str(r#"{"name":"x","cannot_run":["no-regen"],"severities":{"hexproof":"good"}}"#).unwrap();
        assert!(sparse.cannot_run.contains("no-regen") && sparse.severities["hexproof"] == Severity::Good);

        // Mistakes are returned.
        profile.cannot_run.insert("no-such-rule".into());
        profile.rules.push(DangerRule::regex("(", Severity::Info, ""));
        let errors = profile.validate(Game::Poe1);
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[0], RuleError::UnknownRule { id: "no-such-rule".into() });
        assert!(matches!(errors[1], RuleError::InvalidRegex { rule: 1, .. }));
        assert_eq!(profile.rule_set(Game::Poe1).unwrap_err(), errors);
        // `reflect-physical` is not a waystone rule.
        assert!(MapProfile { ignore: ["reflect-physical".to_string()].into(), ..MapProfile::default() }.validate(Game::Poe2).len() == 1);
    }

    fn build_from(file: &str) -> Build {
        let path = format!("{}/../../testdata/builds/{file}", env!("CARGO_MANIFEST_DIR"));
        crate::parse_pob_xml(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
    }

    #[test]
    fn suggests_profiles_from_real_builds() {
        for file in ["pob_real_occultist_vortex_3_13.xml", "pob_real_dual_saviour_3_13.xml", "pob_poe1.xml", "pob_poe2.xml"] {
            let build = build_from(file);
            let s = suggest_profile(&build, &[]);
            assert_eq!(s.profile.name, build.name);
            assert!(s.profile.validate(build.game).is_empty(), "{file}: {:?}", s.profile.validate(build.game));
            // Every change has a reason and every reason a change.
            let touched: BTreeSet<&String> = s.profile.cannot_run.iter().chain(&s.profile.ignore).chain(s.profile.severities.keys()).collect();
            assert_eq!(touched.len(), s.reasons.len(), "{file}");
            assert!(s.reasons.iter().all(|r| touched.contains(&r.rule_id) && !r.reason.is_empty()), "{file}");
            assert!(s.profile.rule_set(build.game).is_ok(), "{file}");
        }
        // The Vortex Occultist: Path of Building saved zero leech of every kind.
        let vortex = suggest_profile(&build_from("pob_real_occultist_vortex_3_13.xml"), &[]);
        assert!(vortex.profile.ignore.contains("no-leech"), "{:#?}", vortex.reasons);
        assert!(vortex.reasons.iter().any(|r| r.rule_id == "no-leech" && r.severity.is_none() && r.reason.contains("no life, mana or energy shield leech")));
        // It has no totems, traps, mines or minions as its main skill: reflect stays as it is.
        assert!(!vortex.profile.ignore.contains("reflect-elemental"));
    }

    /// Path of Building saves the chance to block under another name than it used to. What it does
    /// not save is not taken for zero.
    #[test]
    fn block_and_crit_are_read_from_either_name() {
        let with = |stats: &str| {
            let xml = format!(r#"<PathOfBuilding><Build level="95" targetVersion="3_0" className="Duelist" ascendClassName="Gladiator"><PlayerStat stat="Life" value="5000"/>{stats}</Build><Skills/><Tree activeSpec="1"><Spec treeVersion="3_28" classId="4" ascendClassId="2" nodes="1,2"/></Tree><Items/><Config/></PathOfBuilding>"#);
            suggest_profile(&crate::parse_pob_xml(&xml).unwrap(), &[])
        };
        let stat = |name: &str, value: &str| format!(r#"<PlayerStat stat="{name}" value="{value}"/>"#);
        let reason = |s: &ProfileSuggestion, id: &str| s.reasons.iter().find(|r| r.rule_id == id).map(|r| (r.severity, r.reason.clone()));
        for (block, spell, suppress) in [("EffectiveBlockChance", "EffectiveSpellBlockChance", "EffectiveSpellSuppressionChance"), ("BlockChance", "SpellBlockChance", "SpellSuppressionChance")] {
            let blocks = with(&[stat(block, "68"), stat(spell, "30"), stat(suppress, "100")].concat());
            for id in ["less-block", "no-block"] {
                assert_eq!(reason(&blocks, id), Some((Some(Severity::Deadly), "The build relies on 68% block chance.".into())), "{block}");
            }
            assert_eq!(reason(&blocks, "no-suppression").unwrap().0, Some(Severity::Deadly));
            let spells = with(&[stat(block, "20"), stat(spell, "70")].concat());
            assert_eq!(reason(&spells, "no-block").unwrap().1, "The build relies on 70% spell block chance.");
            let some = with(&[stat(block, "9"), stat(spell, "0")].concat());
            assert_eq!((reason(&some, "no-block"), reason(&some, "less-block")), (None, None), "{block}");
            let none = with(&[stat(block, "0"), stat(spell, "0"), stat(suppress, "0")].concat());
            assert_eq!(reason(&none, "no-block"), Some((None, "The build has no chance to block.".into())), "{block}");
            assert_eq!(reason(&none, "no-suppression"), None);
        }
        assert!(with("").reasons.is_empty(), "{:?}", with("").reasons);
        // Bad accuracy makes the effective chance small; the skill still crits.
        let crits = |stats: &[(&str, &str)]| reason(&with(&stats.iter().map(|(n, v)| stat(n, v)).collect::<String>()), "crit-resist").map(|r| r.0);
        assert_eq!(crits(&[("PreEffectiveCritChance", "22"), ("CritChance", "1.32")]), None);
        assert_eq!(crits(&[("PreEffectiveCritChance", "5"), ("CritChance", "4.5")]), Some(None));
        assert_eq!(crits(&[("PreEffectiveCritChance", "30"), ("CritChance", "51")]), Some(Some(Severity::Warning)));
        assert_eq!(crits(&[("CritChance", "0")]), Some(None));
    }

    #[test]
    fn suggestion_follows_keystones_and_skills() {
        use crate::build::{Gem, SkillGroup};
        let gem = |name: &str, support: bool| Gem { name: name.to_string(), level: Some(20), support, enabled: true, ..Gem::default() };
        // A parsed build stripped down to the given gems, so that new `Build` fields need no change here.
        let build = |gems: Vec<Gem>| {
            let mut b = build_from("pob_poe1.xml");
            b.game = Game::Poe1;
            b.name = "test".into();
            b.skill_groups = vec![SkillGroup { enabled: true, main: true, active: true, gems, ..SkillGroup::default() }];
            b.item_sets = Vec::new();
            b.extras = Default::default();
            b
        };
        // A totem skill that does not say so in its name.
        let warchief = suggest_profile(&build(vec![gem("Ancestral Warchief", false), gem("Melee Physical Damage Support", true)]), &[]);
        assert_eq!(warchief.profile.severities.get("fewer-totems"), Some(&Severity::Warning));
        assert!(warchief.profile.ignore.contains("reflect-physical"), "{:?}", warchief.reasons);
        let poacher = suggest_profile(&build(vec![gem("Lightning Arrow", false), gem("Poacher's Mark", false)]), &[]);
        assert_eq!(poacher.profile.severities.get("less-curse-effect"), Some(&Severity::Warning), "{:?}", poacher.reasons);
        let totems = suggest_profile(&build(vec![gem("Freezing Pulse", false), gem("Spell Totem Support", true)]), &[]);
        assert!(totems.profile.ignore.contains("reflect-physical") && totems.profile.ignore.contains("reflect-elemental"));
        assert_eq!(totems.profile.severities.get("fewer-totems"), Some(&Severity::Warning));
        assert!(totems.profile.ignore.contains("fewer-traps") && totems.profile.ignore.contains("minion-speed"));

        let rf = suggest_profile(&build(vec![gem("Righteous Fire", false)]), &["Chaos Inoculation".to_string(), "elemental overload".to_string()]);
        assert!(rf.profile.cannot_run.contains("no-regen") && rf.profile.cannot_run.contains("less-recovery"));
        assert!(rf.profile.ignore.contains("poison") && rf.profile.ignore.contains("crit-resist"));
        assert!(!rf.profile.ignore.contains("reflect-elemental"));
        // Reasons come in catalogue order.
        let order: Vec<usize> = rf.reasons.iter().map(|r| map_mod_rules(Game::Poe1).iter().position(|m| m.id == r.rule_id).unwrap()).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]));

        let mut minions = build(vec![gem("Raise Spectre", false)]);
        minions.skill_groups[0].gems[0].minion = Some("Spectre".into());
        let s = suggest_profile(&minions, &["Avatar of Fire".to_string()]);
        assert!(s.profile.ignore.contains("reflect-elemental"));
        assert_eq!(s.profile.severities.get("minion-speed"), Some(&Severity::Warning));
        assert_eq!(s.profile.severities.get("damage-per-ally"), Some(&Severity::Warning));

        // Transfigured gems and supports that summon totems; a mark is no hex.
        for (gems, totem) in [(vec![gem("Searing Bond of Detonation", false)], true), (vec![gem("Ground Slam", false), gem("Earthbreaker Support", true)], true), (vec![gem("Ground Slam", false)], false)] {
            let s = suggest_profile(&build(gems), &[]);
            assert_eq!(s.profile.severities.contains_key("fewer-totems"), totem, "{:?}", s.reasons);
            assert_eq!(s.profile.ignore.contains("reflect-physical"), totem);
        }
        assert!(poacher.profile.ignore.contains("hexproof"));
        let hexes = suggest_profile(&build(vec![gem("Bane of Condemnation", false), gem("Alchemist's Mark", false)]), &[]);
        assert!(hexes.profile.severities.contains_key("less-curse-effect") && !hexes.profile.ignore.contains("hexproof"), "{:?}", hexes.reasons);
        let mut geared = build(vec![gem("Lightning Arrow", false)]);
        let wears = |line: &str| crate::build::ItemSet { active: true, slots: vec![("Gloves".into(), crate::build::BuildItem { mods: vec![line.into()], ..Default::default() })], ..Default::default() };
        for (line, curses) in [("Curse Enemies with Despair on Hit", true), ("Curse non-Cursed Enemies with Enfeeble on Block", true), ("You are Cursed with Vulnerability", false), ("+40 to maximum Life", false)] {
            geared.item_sets = vec![wears(line)];
            let s = suggest_profile(&geared, &[]);
            assert_eq!((s.profile.severities.contains_key("less-curse-effect"), s.profile.ignore.contains("hexproof")), (curses, !curses), "{line}");
        }
        // Elemental Equilibrium inflicts Exposure.
        let ee = suggest_profile(&build(vec![gem("Fireball", false)]), &["Elemental Equilibrium".to_string()]);
        assert_eq!(ee.profile.severities.get("no-exposure"), Some(&Severity::Warning));
        // In the second game Chaos Inoculation also stops bleeding.
        let mut ci = build(vec![gem("Fireball", false)]);
        ci.game = Game::Poe2;
        assert!(suggest_profile(&ci, &["Chaos Inoculation".to_string()]).profile.ignore.contains("bleed"));

        // Nothing known about the build: nothing suggested.
        let empty = suggest_profile(&build(Vec::new()), &[]);
        assert!(empty.reasons.is_empty() && empty.profile == MapProfile { name: "test".into(), ..MapProfile::default() });
    }
}
