//! The Tools tab (map regex, search strings, sheets, the build's map profile), the map check's
//! rules, and the stopwatch.
//!
//! The map check rates a map's modifiers with three layers of rules, the first match winning:
//! the player's own rules from the settings, the own rules of the active build's map profile,
//! then the built-in catalogue as the profile rates it. Built-in rules switched off in the
//! settings stay off whatever the profile says.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sextant_core::{
    DangerRule, Game, MapCheck, MapProfile, ParsedItem, RuleSet, Severity, SheetTone, classify_map_line, map_mod_rule, map_mod_rules, search_all_sheets, suggest_profile,
};
use sextant_platform::Modifiers;

use super::Engine;
use crate::config::{self, Config};
use crate::ui::model::*;

/// Hits listed for a search across the sheets.
const SHEET_HITS: usize = 40;

/// The rules a map is checked with, and what was wrong with the ones left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuiltRules {
    pub rules: Vec<DangerRule>,
    /// One line per broken rule of the settings, naming it.
    pub errors: Vec<String>,
}

/// A settings pattern as the rule engine wants it: `/…/` is a regular expression, anything
/// else text to find anywhere in a modifier line.
pub fn pattern_kind(pattern: &str) -> (&str, &'static str) {
    let p = pattern.trim();
    match p.strip_prefix('/').and_then(|rest| rest.strip_suffix('/')) {
        Some(inner) if !inner.is_empty() => (inner, "regex"),
        _ => (p, "substring"),
    }
}

/// A pattern as the player typed it, from a rule.
fn pattern_text(rule: &DangerRule) -> String {
    if rule.regex { format!("/{}/", rule.pattern) } else { rule.pattern.clone() }
}

/// One rule from text the player typed. `danger` is what older settings called `deadly`.
pub fn typed_rule(pattern: &str, severity: &str, label: &str) -> Result<DangerRule, String> {
    let (text, kind) = pattern_kind(pattern);
    let severity = match severity.trim().to_ascii_lowercase().as_str() {
        "" => "warning".to_owned(),
        "danger" => "deadly".to_owned(),
        other => other.to_owned(),
    };
    let label = if label.trim().is_empty() { text } else { label.trim() };
    DangerRule::from_config(text, kind, &severity, label).map_err(|e| e.problem())
}

/// The rule list for `game`: the settings' own rules, then the profile's, then the catalogue.
pub fn build_rules(mc: &config::MapCheck, profile: Option<&MapProfile>, game: Game) -> BuiltRules {
    let mut out = BuiltRules::default();
    for (n, r) in mc.rules.iter().enumerate() {
        match typed_rule(&r.pattern, &r.severity, &r.note) {
            Ok(rule) => out.rules.push(rule),
            Err(e) => out.errors.push(format!("Rule {} ({}): {e}", n + 1, if r.pattern.trim().is_empty() { "no text" } else { r.pattern.trim() })),
        }
    }
    let default = MapProfile::default();
    let mut rated = profile.unwrap_or(&default).danger_rules(game);
    for rule in rated.iter_mut().filter(|r| !r.id.is_empty()) {
        if mc.ignore.iter().any(|i| i.trim().eq_ignore_ascii_case(&rule.id)) {
            rule.enabled = false;
        }
    }
    out.rules.extend(rated);
    out
}

/// Rewrites the settings' list of hidden built-in warnings to rule ids. Older files named
/// rules by label or pattern, or simply quoted a modifier line. Returns the new list and the
/// entries that match no rule of either game (they are kept, so nothing typed is lost).
pub fn migrate_ignore(ignore: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut ids, mut unmatched): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let add = |ids: &mut Vec<String>, id: &str| {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_owned());
        }
    };
    let squash = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    for entry in ignore.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
        // An id of either game is an id, whatever else it may look like in the other game.
        if let Some(r) = Game::ALL.iter().find_map(|g| map_mod_rules(*g).iter().find(|r| r.id.eq_ignore_ascii_case(entry))) {
            add(&mut ids, &r.id);
            continue;
        }
        let mut matched = false;
        for game in Game::ALL {
            let rules = map_mod_rules(game);
            let by_name: Vec<&str> = rules.iter().filter(|r| squash(&r.label) == squash(entry) || r.pattern.eq_ignore_ascii_case(entry) || r.regex_pattern().eq_ignore_ascii_case(entry)).map(|r| r.id.as_str()).collect();
            if !by_name.is_empty() {
                by_name.iter().for_each(|id| add(&mut ids, id));
                matched = true;
            } else if let Some(r) = classify_map_line(game, entry) {
                add(&mut ids, &r.id);
                matched = true;
            }
        }
        if !matched {
            add(&mut ids, entry);
            unmatched.push(entry.to_owned());
        }
    }
    (ids, unmatched)
}

fn tone_of(severity: Severity) -> Tone {
    match severity {
        Severity::Deadly => Tone::Bad,
        Severity::Warning => Tone::Warn,
        Severity::Info => Tone::Info,
        Severity::Good => Tone::Good,
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Whether the map check has anything to say about this item: maps, waystones, tablets,
/// contracts and logbooks. Fragments and scarabs ("Map Fragments") only when they show
/// modifiers: their fixed text is not a map's roll.
pub fn is_checked(item: &ParsedItem) -> bool {
    item.map.is_some()
        || item.item_class.as_deref().is_some_and(|c| ["Map", "Waystone", "Tablet", "Contract", "Blueprint", "Logbook"].iter().any(|k| c.contains(k)))
            && (!item.modifiers.is_empty() || item.flags.unidentified)
}

/// The whole check of one item, for the Inspect tab: every modifier ends up in exactly one of
/// the four lists.
pub fn map_check_view(item: &ParsedItem, check: &MapCheck) -> MapCheckView {
    let line = |w: &sextant_core::MapModWarning| MapLineView { text: w.text.replace('\n', " · "), label: w.label.clone(), note: w.note.clone(), tone: tone_of(w.severity), rule: w.rule_id.clone() };
    let texts = |at: &[usize]| at.iter().filter_map(|i| item.modifiers.get(*i)).map(|m| m.text.replace('\n', " · ")).collect::<Vec<_>>();
    let deadly = check.dangers.iter().filter(|w| w.severity == Severity::Deadly).count();
    let warnings = check.dangers.iter().filter(|w| w.severity == Severity::Warning).count();
    let (mut headline, tone) = match check.worst {
        Some(Severity::Deadly) => (count(deadly, "deadly modifier", "deadly modifiers"), Tone::Bad),
        Some(Severity::Warning) => (count(warnings, "modifier to watch out for", "modifiers to watch out for"), Tone::Warn),
        Some(_) => (count(check.dangers.len(), "modifier worth knowing about", "modifiers worth knowing about"), Tone::Info),
        None if !check.unknown.is_empty() => ("No known danger".to_owned(), Tone::Neutral),
        None if item.modifiers.is_empty() && item.flags.unidentified => ("Unidentified: its modifiers show once it is identified".to_owned(), Tone::Neutral),
        None if item.modifiers.is_empty() => ("No modifiers".to_owned(), Tone::Neutral),
        None => ("Nothing dangerous".to_owned(), Tone::Good),
    };
    if deadly > 0 && warnings > 0 {
        headline.push_str(&format!(", and {}", count(warnings, "warning", "warnings")));
    }
    if !check.good.is_empty() {
        headline.push_str(&format!(" · {} you want", check.good.len()));
    }
    if !check.unknown.is_empty() {
        headline.push_str(&format!(" · {} not checked", check.unknown.len()));
    }
    MapCheckView {
        headline,
        tone,
        dangers: check.dangers.iter().map(line).collect(),
        good: check.good.iter().map(line).collect(),
        recognised: texts(&check.recognised),
        unknown: texts(&check.unknown),
        profile: String::new(),
        broken_rules: Vec::new(),
    }
}

/// [`map_check_view`] for a rule list; `None` for items the check does not apply to, and when
/// the check is switched off (no rules).
pub fn check_item(item: &ParsedItem, rules: &[DangerRule]) -> Option<MapCheckView> {
    (is_checked(item) && !rules.is_empty()).then(|| map_check_view(item, &RuleSet::lenient(rules.to_vec()).0.check(item)))
}

fn profiles_path() -> PathBuf {
    Config::state_dir().join("map-profiles.json")
}

/// What the Tools tab keeps between visits.
#[derive(Default)]
pub struct ToolsState {
    /// Map profiles by the id of the build they belong to.
    profiles: BTreeMap<u64, MapProfile>,
    sheet_query: String,
    /// A sheet reached through search: game, sheet id, row.
    focus: Option<(Game, String, Option<usize>)>,
    /// Entries of the settings' ignore list that name no rule.
    unmatched_ignores: Vec<String>,
    /// The active build (id and name) the Inspect tab's map check was last rated for.
    rated_for: Option<(Option<u64>, String)>,
}

impl ToolsState {
    pub fn load() -> ToolsState {
        let path = profiles_path();
        ToolsState { profiles: if path.exists() { crate::store::load(&path, "Map profiles") } else { BTreeMap::new() }, ..ToolsState::default() }
    }

    /// The map profile of the build with this id, if it has one.
    pub(super) fn profile(&self, build: u64) -> Option<&MapProfile> {
        self.profiles.get(&build)
    }
}

/// Where a catalogue rule stands in a profile: 0 built-in rating, 1 ignore, 2 wanted, 3 info,
/// 4 warning, 5 cannot run.
pub fn rule_state(profile: &MapProfile, id: &str) -> u8 {
    if profile.cannot_run.contains(id) {
        5
    } else if profile.wanted.contains(id) {
        2
    } else if profile.ignore.contains(id) {
        1
    } else {
        match profile.severities.get(id) {
            Some(Severity::Deadly) => 5,
            Some(Severity::Warning) => 4,
            Some(Severity::Info) => 3,
            Some(Severity::Good) => 2,
            None => 0,
        }
    }
}

pub fn set_rule_state(profile: &mut MapProfile, id: &str, state: u8) {
    profile.cannot_run.remove(id);
    profile.wanted.remove(id);
    profile.ignore.remove(id);
    profile.severities.remove(id);
    match state {
        1 => drop(profile.ignore.insert(id.to_owned())),
        2 => drop(profile.wanted.insert(id.to_owned())),
        3 => drop(profile.severities.insert(id.to_owned(), Severity::Info)),
        4 => drop(profile.severities.insert(id.to_owned(), Severity::Warning)),
        5 => drop(profile.cannot_run.insert(id.to_owned())),
        _ => {}
    }
}

fn state_of(severity: Option<Severity>) -> u8 {
    match severity {
        None => 1,
        Some(Severity::Good) => 2,
        Some(Severity::Info) => 3,
        Some(Severity::Warning) => 4,
        Some(Severity::Deadly) => 5,
    }
}

fn state_word(state: u8) -> &'static str {
    match state {
        1 => "ignore",
        2 => "wanted",
        3 => "info",
        4 => "warning",
        5 => "cannot run",
        _ => "built-in rating",
    }
}

/// The Tools tab's picture of a build's map profile.
/// `hidden` is the settings' list of built-in warnings not to show, which wins over any profile.
pub fn profile_view(game: Game, build: &str, profile: Option<&MapProfile>, suggestion: Option<&sextant_core::ProfileSuggestion>, hidden: &[String]) -> MapProfileView {
    let default = MapProfile::default();
    let p = profile.unwrap_or(&default);
    let rules: Vec<ProfileRuleView> = map_mod_rules(game)
        .iter()
        .map(|r| ProfileRuleView {
            id: r.id.clone(),
            label: r.label.clone(),
            group: format!("{:?}", r.group),
            default: r.severity.map(|s| s.as_str().to_owned()).unwrap_or_else(|| "not reported".to_owned()),
            state: rule_state(p, &r.id),
            note: r.note.clone(),
            example: r.examples.first().cloned().unwrap_or_default(),
            hidden: hidden.iter().any(|h| h.trim().eq_ignore_ascii_case(&r.id)),
        })
        .collect();
    let own = p.rules.iter().map(|r| (pattern_text(r), r.severity.as_str().to_owned(), r.label.clone(), r.validate().err().map(|e| e.problem()).unwrap_or_default())).collect();
    let tally = |state: u8| rules.iter().filter(|r| r.state == state && !r.hidden).count();
    let mut summary: Vec<String> = [(5, "cannot run", "cannot run"), (4, "warning", "warnings"), (3, "info", "info"), (2, "wanted", "wanted"), (1, "ignored", "ignored")].iter().filter(|(s, _, _)| tally(*s) > 0).map(|(s, one, many)| count(tally(*s), one, many)).collect();
    let overruled = rules.iter().filter(|r| r.hidden && r.state != 0).count();
    if overruled > 0 {
        summary.push(format!("{overruled} hidden in Settings"));
    }
    if !p.rules.is_empty() {
        summary.push(count(p.rules.len(), "own rule", "own rules"));
    }
    // Only what the build suggests and the profile does not already say.
    let pending: Vec<(String, String, String)> = suggestion
        .map(|s| {
            s.reasons
                .iter()
                .filter(|r| rule_state(p, &r.rule_id) != state_of(r.severity))
                .map(|r| (map_mod_rule(game, &r.rule_id).map(|m| m.label.clone()).unwrap_or_else(|| r.rule_id.clone()), state_word(state_of(r.severity)).to_owned(), r.reason.clone()))
                .collect()
        })
        .unwrap_or_default();
    MapProfileView {
        build: build.to_owned(),
        exists: profile.is_some(),
        rules,
        own,
        errors: p.validate(game).iter().map(|e| e.to_string()).collect(),
        suggestion_note: match suggestion {
            Some(s) if s.reasons.is_empty() => "Nothing in this build calls for a change to the built-in ratings.".to_owned(),
            Some(_) if pending.is_empty() => "The profile already follows everything the build suggests.".to_owned(),
            _ => String::new(),
        },
        suggestion: pending,
        settings_errors: Vec::new(),
        summary: summary.join(" · "),
    }
}

/// One reference sheet as the tab draws it.
pub fn sheet_view(s: &sextant_core::Sheet, highlight: Option<usize>, other_game: bool) -> SheetView {
    let mut source = s.attribution();
    if !s.version_note.is_empty() {
        source.push_str(&format!(" · {}", s.version_note));
    }
    SheetView {
        title: s.title.clone(),
        source,
        // The first column heads the labels, which the table draws itself.
        columns: s.columns.iter().skip(1).cloned().collect(),
        rows: s.rows.iter().map(|r| (r.label.clone(), r.cells.clone())).collect(),
        notes: s.notes.clone(),
        category: s.category.clone(),
        attribution: s.attribution(),
        source_url: s.source_url.clone(),
        marks: if s.has_emphasis() {
            s.rows
                .iter()
                .map(|r| {
                    let tone = match r.tone {
                        None => 0,
                        Some(SheetTone::Good) => 1,
                        Some(SheetTone::Caution) => 2,
                        Some(SheetTone::Neutral) => 3,
                    };
                    (tone, r.tag.clone().unwrap_or_default())
                })
                .collect()
        } else {
            Vec::new()
        },
        highlight: highlight.filter(|r| *r < s.rows.len()),
        other_game,
    }
}

/// Sheets grouped by category, in the order the categories first appear.
pub fn sheet_groups(all: &[sextant_core::Sheet]) -> Vec<(String, Vec<(usize, String)>)> {
    let mut groups: Vec<(String, Vec<(usize, String)>)> = Vec::new();
    for (i, s) in all.iter().enumerate() {
        let category = if s.category.is_empty() { "Other".to_owned() } else { s.category.clone() };
        match groups.iter_mut().find(|g| g.0 == category) {
            Some(g) => g.1.push((i, s.title.clone())),
            None => groups.push((category, vec![(i, s.title.clone())])),
        }
    }
    groups
}

/// What a search across the sheets of the games that are `shown` found, the active game's
/// sheets first: the ones to list, and how many there are in all.
pub fn sheet_hits(active: Game, query: &str, shown: impl Fn(Game) -> bool) -> (Vec<SheetHitView>, usize) {
    if query.trim().is_empty() {
        return (Vec::new(), 0);
    }
    let mut hits = search_all_sheets(active, query, usize::MAX);
    hits.retain(|h| shown(h.game));
    let found = hits.len();
    let listed = hits
        .into_iter()
        .take(SHEET_HITS)
        .map(|h| {
            let column = sextant_core::sheet(h.game, &h.sheet_id).and_then(|s| s.columns.get(h.column)).cloned().unwrap_or_default();
            SheetHitView { sheet_id: h.sheet_id, sheet: h.sheet_title, poe2: h.game == Game::Poe2, other_game: h.game != active, row: h.row, label: h.label, column, snippet: h.snippet }
        })
        .collect();
    (listed, found)
}

/// A stopwatch that keeps its time while stopped.
#[derive(Default)]
pub struct Stopwatch {
    banked: Duration,
    since: Option<Instant>,
    /// It has been started at least once since the last reset.
    used: bool,
}

impl Stopwatch {
    pub fn toggle(&mut self) {
        match self.since.take() {
            Some(t) => self.banked += t.elapsed(),
            None => self.since = Some(Instant::now()),
        }
        self.used = true;
    }

    pub fn reset(&mut self) {
        *self = Stopwatch::default();
    }

    /// A stopwatch from an earlier run: paused at `elapsed`.
    pub fn restore(&mut self, elapsed: Duration) {
        *self = Stopwatch { banked: elapsed, since: None, used: true };
    }

    pub fn running(&self) -> bool {
        self.since.is_some()
    }

    pub fn elapsed(&self) -> Duration {
        self.banked + self.since.map(|t| t.elapsed()).unwrap_or_default()
    }

    /// The widget's text, once the stopwatch has been used.
    pub fn view(&self) -> Option<(String, bool)> {
        self.used.then(|| (super::listing::fmt_clock(self.elapsed().as_secs() as i64), self.running()))
    }

    /// What a toast says right after the stopwatch was started or stopped.
    pub fn toggled_note(&self) -> String {
        let at = super::listing::fmt_clock(self.elapsed().as_secs() as i64);
        match (self.running(), self.banked.is_zero()) {
            (true, true) => format!("Timer started ({at})"),
            (true, false) => format!("Timer resumed at {at}"),
            (false, _) => format!("Timer stopped at {at}"),
        }
    }
}

impl Engine {
    pub(super) fn timer_toggle(&mut self) {
        self.stopwatch.toggle();
        self.show_session_widget();
        self.refresh_hud();
        // The stopwatch is shown in the HUD; while that is hidden (the game is not focused, or
        // the HUD is switched off) the hotkey must still be seen to have done something.
        if !self.ui.hud_shown() {
            let note = self.stopwatch.toggled_note();
            self.toast(note, Tone::Neutral, 3);
        }
    }

    pub(super) fn timer_reset(&mut self) {
        self.stopwatch.reset();
        self.refresh_hud();
        if !self.ui.hud_shown() {
            self.toast("Timer reset", Tone::Neutral, 3);
        }
    }

    /// The stopwatch lives in the session widget; using it brings the widget up.
    fn show_session_widget(&mut self) {
        if !self.cfg.hud.session {
            self.cfg.hud.session = true;
            self.save_config();
        }
    }

    /// Types a search string into the search box of whatever window is open in game.
    pub(super) fn paste_search(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        if self.paste("ctrl+f", &text, false, Modifiers::NONE) {
            self.close_panel();
        }
    }

    pub(super) fn tools_strings(&self) -> Vec<(String, String)> {
        self.cfg.notes.iter().filter(|n| !n.body.trim().is_empty()).map(|n| (n.title.clone(), n.body.clone())).collect()
    }

    // ---- map check ------------------------------------------------------------------------------

    /// The map profile of `game`'s active build, when it has one.
    pub(super) fn map_profile(&self, game: Game) -> Option<&MapProfile> {
        self.builds.library.active(game).and_then(|s| self.tools.profiles.get(&s.id))
    }

    /// The rules maps of `game` are checked with; none when the check is switched off.
    pub(super) fn map_rules(&self, game: Game) -> BuiltRules {
        if !self.cfg.map_check.enabled {
            return BuiltRules::default();
        }
        build_rules(&self.cfg.map_check, self.map_profile(game), game)
    }

    /// Says on a finished check whose ratings it used and which rules were left out.
    pub(super) fn label_map_check(&mut self, game: Game, view: &mut MapCheckView) {
        self.tools.rated_for = Some(self.rating_build(game));
        let build = self.builds.library.active(game).map(|s| s.name());
        view.profile = match (&build, self.map_profile(game)) {
            (Some(name), Some(_)) => format!("Rated with the map profile for “{name}”"),
            (Some(name), None) => format!("Rated with general Settings (“{name}” has no map profile; Tools → Map check creates one)"),
            (None, _) => "Rated with general Settings".to_owned(),
        };
        view.broken_rules = self.map_rules(game).errors;
        if let Some(p) = self.map_profile(game) {
            view.broken_rules.extend(p.validate(game).iter().map(|e| format!("Map profile: {e}")));
        }
    }

    /// The active build of `game`, as far as the map check's rating depends on it.
    fn rating_build(&self, game: Game) -> (Option<u64>, String) {
        self.builds.library.active(game).map(|s| (Some(s.id), s.name())).unwrap_or_default()
    }

    /// Checks the inspected item again when the build it was rated for is no longer the
    /// active one (another chosen, it removed or renamed, a removal undone).
    pub(super) fn follow_active_build(&mut self) {
        let Some(game) = self.check.as_ref().map(|c| c.item.game) else { return };
        if self.tools.rated_for.as_ref() != Some(&self.rating_build(game)) {
            self.refresh_map_check();
        }
    }

    /// Checks again the item on the Inspect tab, after the rules changed.
    fn refresh_map_check(&mut self) {
        let Some(item) = self.check.as_ref().map(|c| c.item.clone()).filter(is_checked) else { return };
        self.tools.rated_for = Some(self.rating_build(item.game));
        let mut map = check_item(&item, &self.danger_rules(item.game));
        if let Some(m) = &mut map {
            self.label_map_check(item.game, m);
        }
        let warnings = map.as_ref().map(super::translate::warnings_of).unwrap_or_default();
        self.ui.update_panel(move |s| {
            if let Some(i) = &mut s.item {
                i.map = map;
                i.warnings = warnings;
            }
        });
    }

    /// Brings the settings' map check up to date: hidden built-in warnings named the old way
    /// become rule ids (nothing is dropped), and broken rules are reported where the player
    /// edits them.
    pub(super) fn apply_map_settings(&mut self) {
        let (ids, unmatched) = migrate_ignore(&self.cfg.map_check.ignore);
        if ids != self.cfg.map_check.ignore {
            self.cfg.map_check.ignore = ids;
            self.save_config();
            let cfg = self.cfg.clone();
            self.ui.update_settings(move |s| s.adopt_map_check(&cfg));
        }
        self.tools.unmatched_ignores = unmatched;
        let errors = self.map_settings_errors();
        if errors.is_empty() {
            crate::status::clear("mapcheck.rules");
        } else {
            crate::status::warn("mapcheck.rules", "Map check", errors.join(" "), "Correct them under Settings → Widgets → Map check.");
        }
        self.ui.update_settings(move |s| s.map_rule_errors = errors);
        self.refresh_map_check();
    }

    fn map_settings_errors(&self) -> Vec<String> {
        let mut errors = build_rules(&self.cfg.map_check, None, self.active).errors;
        errors.extend(self.tools.unmatched_ignores.iter().map(|e| format!("“{e}” in your hidden-warnings list does not match any built-in rule; it is kept in Settings but hides nothing.")));
        errors
    }

    /// The keystones of the active build's shown tree stage; `None` while the tree is not loaded.
    fn build_keystones(&self, game: Game) -> Option<Vec<String>> {
        let (lists, _) = self.tree_lists(game);
        if lists.is_empty() {
            return None;
        }
        Some(lists.iter().filter(|l| l.title == "Keystones").flat_map(|l| l.rows.iter().map(|r| r.name.clone())).collect())
    }

    fn profile_section(&self) -> MapProfileView {
        let game = self.active;
        let mut view = match self.builds.library.active(game) {
            None => MapProfileView { rules: profile_view(game, "", None, None, &self.cfg.map_check.ignore).rules, ..MapProfileView::default() },
            Some(stored) => {
                let keystones = self.build_keystones(game);
                let suggestion = suggest_profile(&stored.build, keystones.as_deref().unwrap_or_default());
                let mut v = profile_view(game, &stored.name(), self.tools.profiles.get(&stored.id), Some(&suggestion), &self.cfg.map_check.ignore);
                if keystones.is_none() {
                    let note = "The build's passive tree is not loaded, so its keystones were not considered; open the Build tab once and come back.";
                    v.suggestion_note = if v.suggestion_note.is_empty() { note.to_owned() } else { format!("{} {note}", v.suggestion_note) };
                }
                v
            }
        };
        view.settings_errors = self.map_settings_errors();
        view
    }

    /// Changes the active build's profile and everything that shows it.
    fn edit_profile(&mut self, edit: impl FnOnce(&mut MapProfile) -> Result<(), String>) {
        let game = self.active;
        let Some((id, name)) = self.builds.library.active(game).map(|s| (s.id, s.name())) else {
            return self.toast("Select an active build first: a map profile belongs to a build.", Tone::Warn, 4);
        };
        let mut profile = self.tools.profiles.get(&id).cloned().unwrap_or_else(|| MapProfile { name: name.clone(), ..MapProfile::default() });
        if let Err(e) = edit(&mut profile) {
            return self.toast(e, Tone::Warn, 6);
        }
        profile.name = name;
        self.tools.profiles.insert(id, profile);
        self.store_profiles();
    }

    fn store_profiles(&mut self) {
        // Profiles of builds that were deleted (and are no longer in the trash) go with them.
        let library = &self.builds.library;
        self.tools.profiles.retain(|id, _| library.get(*id).is_some() || library.trash.iter().any(|t| t.stored.id == *id));
        crate::store::save_reporting(&profiles_path(), "Map profiles", &self.tools.profiles, false);
        self.refresh_tools_view();
        self.refresh_map_check();
    }

    pub(super) fn profile_rule(&mut self, id: String, state: u8) {
        if map_mod_rule(self.active, &id).is_none() {
            return;
        }
        self.edit_profile(|p| {
            set_rule_state(p, &id, state.min(5));
            Ok(())
        });
    }

    pub(super) fn profile_add_rule(&mut self, pattern: String, severity: String, label: String) {
        self.edit_profile(|p| {
            let rule = typed_rule(&pattern, &severity, &label).map_err(|e| format!("That rule was not added: {e}"))?;
            p.rules.push(rule);
            Ok(())
        });
    }

    pub(super) fn profile_remove_rule(&mut self, index: usize) {
        self.edit_profile(|p| {
            if index < p.rules.len() {
                p.rules.remove(index);
            }
            Ok(())
        });
    }

    /// Takes over what the build suggests, rule by rule; everything else in the profile stays.
    pub(super) fn profile_apply_suggestion(&mut self) {
        let game = self.active;
        let Some(stored) = self.builds.library.active(game) else { return };
        let suggestion = suggest_profile(&stored.build, self.build_keystones(game).as_deref().unwrap_or_default());
        if suggestion.reasons.is_empty() {
            return self.toast("This build suggests no map rules.", Tone::Info, 3);
        }
        let current = self.tools.profiles.get(&stored.id).cloned().unwrap_or_default();
        let changes: Vec<(String, u8)> = suggestion.reasons.iter().map(|r| (r.rule_id.clone(), state_of(r.severity))).filter(|(id, state)| rule_state(&current, id) != *state).collect();
        if changes.is_empty() {
            return self.toast("The profile already follows every suggestion.", Tone::Info, 3);
        }
        let applied = changes.len();
        self.edit_profile(|p| {
            for (id, state) in &changes {
                set_rule_state(p, id, *state);
            }
            Ok(())
        });
        self.toast(format!("Applied {}.", count(applied, "suggestion", "suggestions")), Tone::Good, 3);
    }

    /// Removes the active build's profile: its maps are rated by the general settings again.
    pub(super) fn profile_reset(&mut self) {
        let Some(id) = self.builds.library.active(self.active).map(|s| s.id) else { return };
        self.forget_profile(id);
    }

    /// Removes the profile kept under a build id.
    pub(super) fn forget_profile(&mut self, id: u64) {
        if self.tools.profiles.remove(&id).is_some() {
            self.store_profiles();
        }
    }

    // ---- sheets ---------------------------------------------------------------------------------

    pub(super) fn sheet(&mut self, index: usize) {
        self.sheet_index[self.active as usize] = index;
        self.tools.focus = None;
        self.refresh_tools_view();
    }

    pub(super) fn sheet_search(&mut self, query: String) {
        self.tools.sheet_query = query;
        self.refresh_tools_view();
    }

    /// Opens the sheet a search hit is in (it may belong to the other game) at its row.
    pub(super) fn sheet_jump(&mut self, poe2: bool, sheet: String, row: Option<usize>) {
        let game = if poe2 { Game::Poe2 } else { Game::Poe1 };
        if sextant_core::sheet(game, &sheet).is_none() {
            return;
        }
        if game == self.active
            && let Some(i) = sextant_core::sheets(game).iter().position(|s| s.id == sheet)
        {
            self.sheet_index[game as usize] = i;
        }
        self.tools.focus = Some((game, sheet, row));
        let view = self.tools_view();
        let key = row.map(|r| format!("sheet-row-{r}")).unwrap_or_else(|| "sheet-title".to_owned());
        self.ui.panel.update(move |s, tx| {
            s.adopt_tools(view);
            tx.scroll_into_view(key);
        });
    }

    fn sheets_view(&self) -> (Vec<String>, usize, SheetView, Vec<(String, String)>) {
        let game = self.active;
        let all = sextant_core::sheets(game);
        let index = self.sheet_index[game as usize].min(all.len().saturating_sub(1));
        let focused = self.tools.focus.as_ref().and_then(|(g, id, row)| sextant_core::sheet(*g, id).map(|s| (s, *row, *g != game)));
        let (current, index) = match focused {
            // A sheet of the other game is none of the chips.
            Some((s, row, other)) => (sheet_view(s, row, other), if other { usize::MAX } else { index }),
            None => (all.get(index).map(|s| sheet_view(s, None, false)).unwrap_or_default(), index),
        };
        let links = if game == Game::Poe1 {
            sextant_core::LabDifficulty::ALL.iter().map(|d| (format!("{} Labyrinth layout (poelab.com)", d.label()), sextant_core::lab_url(*d).to_owned())).collect()
        } else {
            Vec::new()
        };
        (all.iter().map(|s| s.title.clone()).collect(), index, current, links)
    }

    /// Everything the Tools tab shows.
    pub(super) fn tools_view(&mut self) -> ToolsView {
        let strings = self.tools_strings();
        let (sheets, sheet, current, links) = self.sheets_view();
        let regex = self.regex_view();
        // The other game's sheets only when both games are shown.
        let (sheet_hits, sheet_found) = sheet_hits(self.active, &self.tools.sheet_query, |g| self.shows(g));
        ToolsView {
            regex,
            strings,
            sheets,
            sheet,
            current,
            links,
            sheet_groups: sheet_groups(sextant_core::sheets(self.active)),
            sheet_query: self.tools.sheet_query.clone(),
            sheet_hits,
            sheet_found,
            profile: self.profile_section(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MapCheck as MapSettings, MapRule};

    #[test]
    fn the_stopwatch_says_what_its_hotkey_did() {
        let mut w = Stopwatch::default();
        w.toggle();
        assert_eq!(w.toggled_note(), "Timer started (00:00)");
        w.restore(Duration::from_secs(192));
        assert_eq!(w.toggled_note(), "Timer stopped at 03:12");
        w.toggle();
        assert_eq!(w.toggled_note(), "Timer resumed at 03:12");
        w.reset();
        w.toggle();
        assert_eq!(w.toggled_note(), "Timer started (00:00)", "a reset starts from nothing again");
    }

    fn data(game: Game) -> sextant_core::GameData {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/api");
        let read = |what: &str| std::fs::read_to_string(root.join(format!("trade{}_data_{what}.json", if game == Game::Poe2 { "2" } else { "" }))).unwrap();
        sextant_core::GameData::from_json(game, &read("stats"), &read("items"), &read("static")).unwrap()
    }

    /// Every real map, waystone, tablet, contract and logbook among the item fixtures.
    fn maps(game: Game) -> Vec<(String, ParsedItem)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/items").join(if game == Game::Poe2 { "poe2" } else { "poe1" });
        let data = data(game);
        let mut out: Vec<(String, ParsedItem)> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).ok()?)))
            .filter_map(|(name, text)| sextant_core::parse_item(&text, game, &data).ok().map(|i| (name, i)))
            .filter(|(_, i)| is_checked(i) && !i.modifiers.is_empty())
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn settings(rules: &[(&str, &str, &str)], ignore: &[&str]) -> MapSettings {
        MapSettings { enabled: true, rules: rules.iter().map(|(p, s, n)| MapRule { pattern: (*p).into(), severity: (*s).into(), note: (*n).into() }).collect(), ignore: ignore.iter().map(|s| (*s).to_owned()).collect() }
    }

    #[test]
    fn every_modifier_of_a_real_map_lands_in_exactly_one_list() {
        let mut seen = 0;
        for game in Game::ALL {
            let rules = build_rules(&settings(&[], &[]), None, game).rules;
            for (name, item) in maps(game) {
                let view = check_item(&item, &rules).unwrap_or_else(|| panic!("{name} is checked"));
                // The view shows the library's check whole: nothing it found is dropped, and
                // between them the four lists account for every modifier of the item.
                let check = RuleSet::lenient(rules.clone()).0.check(&item);
                assert_eq!((view.dangers.len(), view.good.len(), view.recognised.len(), view.unknown.len()), (check.dangers.len(), check.good.len(), check.recognised.len(), check.unknown.len()), "{name}");
                let reported: std::collections::BTreeSet<usize> = check.dangers.iter().chain(&check.good).map(|w| w.mod_index).collect();
                assert_eq!(reported.len() + view.recognised.len() + view.unknown.len(), item.modifiers.len(), "{name}: {view:?}");
                assert!(!view.headline.is_empty());
                // Unknown modifiers are announced, never passed off as safe.
                if !view.unknown.is_empty() {
                    assert!(view.headline.contains("not checked") && view.tone != Tone::Good, "{name}: {}", view.headline);
                }
                for line in view.dangers.iter().chain(&view.good) {
                    assert!(!line.label.is_empty() && !line.rule.is_empty(), "{name}: built-in rules carry their id");
                }
                seen += 1;
            }
        }
        assert!(seen >= 3, "the fixtures hold real maps and waystones ({seen} found)");
    }

    #[test]
    fn an_unidentified_map_is_not_called_plain_and_a_scarab_is_not_checked() {
        let data = data(Game::Poe1);
        let rules = build_rules(&settings(&[], &[]), None, Game::Poe1).rules;
        let map = "Item Class: Maps\nRarity: Rare\nStrand Map\n--------\nMap Tier: 16\n--------\nItem Level: 83\n--------\nUnidentified\n--------\nTravel to this Map by using it in a personal Map Device. Maps can only be used once.\n";
        let item = sextant_core::parse_item(map, Game::Poe1, &data).unwrap();
        assert!(item.flags.unidentified && item.modifiers.is_empty());
        let view = check_item(&item, &rules).unwrap();
        assert!(view.headline.starts_with("Unidentified"), "{}", view.headline);
        let scarab = "Item Class: Map Fragments\nRarity: Normal\nRusted Reliquary Scarab\n--------\nStack Size: 1/20\n--------\n50% more Unique Items found in Area\n--------\nCan be used in a personal Map Device to add modifiers to a Map.\n";
        let item = sextant_core::parse_item(scarab, Game::Poe1, &data).unwrap();
        assert!(item.modifiers.is_empty() && check_item(&item, &rules).is_none(), "{:?}", item.modifiers);
    }

    #[test]
    fn settings_rules_are_text_or_regex_and_good_stays_good() {
        let (name, item) = maps(Game::Poe1).into_iter().find(|(_, i)| i.modifiers.len() >= 2).expect("a rolled map");
        let first = item.modifiers[0].text.lines().next().unwrap().to_owned();
        let second = item.modifiers[1].text.lines().next().unwrap().to_owned();
        assert_ne!(first, second, "{name}");
        // Plain text is found anywhere in the line, whatever the case.
        let word = first.to_uppercase();
        // A regular expression between slashes; one that is plain text would not match.
        let pattern = format!("/^{}$/", second.chars().map(|c| if c.is_ascii_digit() { r"\d".to_owned() } else if c.is_alphanumeric() || c == ' ' { c.to_string() } else { ".".to_owned() }).collect::<String>());
        let mc = settings(&[(&word, "good", "I want this"), (&pattern, "deadly", "Never")], &[]);
        let built = build_rules(&mc, None, Game::Poe1);
        assert!(built.errors.is_empty(), "{:?}", built.errors);
        assert!(!built.rules[0].regex && built.rules[1].regex);
        let view = check_item(&item, &built.rules).unwrap();
        let good = view.good.iter().find(|l| l.label == "I want this").unwrap_or_else(|| panic!("{name}: {view:?}"));
        assert_eq!(good.tone, Tone::Good, "good is not a warning");
        assert!(good.rule.is_empty(), "the player's own rule has no built-in id");
        assert!(view.dangers.iter().any(|l| l.label == "Never" && l.tone == Tone::Bad), "{name}: {view:?}");
        assert!(view.headline.contains("deadly modifier"), "{}", view.headline);
    }

    #[test]
    fn broken_rules_are_reported_and_the_rest_still_work() {
        let mc = settings(&[("/(unclosed/", "deadly", "bad regex"), ("", "warning", "empty"), ("reflect", "sideways", "bad severity"), ("reflect", "danger", "old spelling"), ("Monsters", "", "no severity")], &[]);
        let built = build_rules(&mc, None, Game::Poe1);
        assert_eq!(built.errors.len(), 3, "{:?}", built.errors);
        assert!(built.errors[0].starts_with("Rule 1 (/(unclosed/)") && built.errors[1].starts_with("Rule 2 (no text)") && built.errors[2].starts_with("Rule 3 (reflect)"), "{:?}", built.errors);
        // Each names its rule once: the number is the settings' own, not the check's.
        assert_eq!(built.errors[1], "Rule 2 (no text): the pattern is empty");
        assert!(built.errors.iter().all(|e| !e.contains("rule 1:")), "{:?}", built.errors);
        let own: Vec<&DangerRule> = built.rules.iter().filter(|r| r.id.is_empty()).collect();
        assert_eq!(own.len(), 2);
        assert_eq!((own[0].severity, own[1].severity), (Severity::Deadly, Severity::Warning));
        assert!(built.rules.len() > own.len(), "the built-in rules are still there");
    }

    #[test]
    fn the_ignore_list_migrates_from_labels_without_losing_entries() {
        let rules = map_mod_rules(Game::Poe1);
        let by_label = rules.iter().find(|r| r.severity.is_some() && rules.iter().filter(|o| o.label == r.label).count() == 1).unwrap();
        let by_line = rules.iter().find(|r| r.id != by_label.id && r.examples.first().is_some_and(|e| classify_map_line(Game::Poe1, e).is_some_and(|c| c.id == r.id))).unwrap();
        let by_id = rules.iter().find(|r| r.id != by_label.id && r.id != by_line.id).unwrap();
        let old = vec![by_label.label.to_uppercase(), by_line.examples[0].clone(), by_id.id.clone(), "Something I typed once".to_owned(), by_label.label.clone()];
        let (new, unmatched) = migrate_ignore(&old);
        assert!(new.contains(&by_label.id) && new.contains(&by_line.id) && new.contains(&by_id.id), "{new:?}");
        assert_eq!(unmatched, vec!["Something I typed once".to_owned()]);
        assert!(new.contains(&"Something I typed once".to_owned()), "an entry that matches nothing is kept");
        assert_eq!(new.iter().filter(|i| **i == by_label.id).count(), 1, "no duplicates");
        // Migrating again changes nothing.
        assert_eq!(migrate_ignore(&new), (new.clone(), unmatched));
        // And the migrated ids switch the rules off, in the settings and under any profile.
        let mc = settings(&[], &new.iter().map(String::as_str).collect::<Vec<_>>());
        let mut profile = MapProfile::default();
        profile.cannot_run.insert(by_label.id.clone());
        for p in [None, Some(&profile)] {
            let built = build_rules(&mc, p, Game::Poe1);
            assert!(!built.rules.iter().find(|r| r.id == by_label.id).unwrap().enabled);
            assert!(built.rules.iter().any(|r| r.enabled && !r.id.is_empty()));
        }
    }

    #[test]
    fn a_build_profile_changes_how_a_real_map_is_rated() {
        // A map with a modifier the built-in rules report, and its rule.
        let base = build_rules(&settings(&[], &[]), None, Game::Poe1).rules;
        let (item, line) = maps(Game::Poe1).into_iter().find_map(|(_, i)| check_item(&i, &base).and_then(|v| v.dangers.iter().find(|l| !l.text.contains(" · ")).cloned()).map(|l| (i, l))).expect("a map with a reported modifier");
        let mut profile = MapProfile::default();
        for (state, expect) in [(5u8, Some(Tone::Bad)), (2, Some(Tone::Good)), (3, Some(Tone::Info)), (4, Some(Tone::Warn)), (1, None)] {
            set_rule_state(&mut profile, &line.rule, state);
            assert_eq!(rule_state(&profile, &line.rule), state);
            assert!(profile.validate(Game::Poe1).is_empty());
            let view = check_item(&item, &build_rules(&settings(&[], &[]), Some(&profile), Game::Poe1).rules).unwrap();
            let found = view.dangers.iter().chain(&view.good).find(|l| l.text == line.text).map(|l| l.tone);
            assert_eq!(found, expect, "state {state}");
            if state == 1 {
                assert!(view.recognised.contains(&line.text), "an ignored modifier is still listed as recognised");
            }
        }
        set_rule_state(&mut profile, &line.rule, 0);
        assert_eq!(profile, MapProfile::default(), "back to the built-in rating leaves nothing behind");
        // The profile's own rules come before the catalogue.
        profile.rules.push(typed_rule(line.text.split_whitespace().next().unwrap(), "good", "Mine").unwrap());
        let view = check_item(&item, &build_rules(&settings(&[], &[]), Some(&profile), Game::Poe1).rules).unwrap();
        assert!(view.good.iter().any(|l| l.label == "Mine"));
        // Profiles survive the trip to disk.
        let stored: BTreeMap<u64, MapProfile> = [(7u64, profile.clone())].into();
        assert_eq!(serde_json::from_str::<BTreeMap<u64, MapProfile>>(&serde_json::to_string(&stored).unwrap()).unwrap(), stored);
    }

    #[test]
    fn the_profile_view_lists_every_rule_and_only_pending_suggestions() {
        let game = Game::Poe1;
        let id = map_mod_rules(game).iter().find(|r| r.severity == Some(Severity::Warning)).unwrap().id.clone();
        let suggestion = sextant_core::ProfileSuggestion { profile: MapProfile::default(), reasons: vec![sextant_core::ProfileReason { rule_id: id.clone(), severity: Some(Severity::Deadly), reason: "the build cannot leech".into() }] };
        let v = profile_view(game, "Test build", None, Some(&suggestion), &[]);
        assert_eq!(v.rules.len(), map_mod_rules(game).len());
        assert!(!v.exists && v.summary.is_empty());
        assert_eq!(v.suggestion.len(), 1);
        assert_eq!((v.suggestion[0].1.as_str(), v.suggestion[0].2.as_str()), ("cannot run", "the build cannot leech"));
        // Once applied it is no longer offered.
        let mut p = MapProfile::default();
        set_rule_state(&mut p, &id, state_of(Some(Severity::Deadly)));
        p.rules.push(DangerRule { pattern: "(".into(), regex: true, severity: Severity::Deadly, label: "broken".into(), enabled: true, id: String::new(), note: String::new() });
        p.ignore.insert("no-such-rule".into());
        let v = profile_view(game, "Test build", Some(&p), Some(&suggestion), &[]);
        assert!(v.exists && v.suggestion.is_empty() && v.suggestion_note.contains("already"));
        assert_eq!(v.rules.iter().find(|r| r.id == id).unwrap().state, 5);
        assert!(v.summary.contains("1 cannot run") && v.summary.contains("1 own rule"), "{}", v.summary);
        assert_eq!(v.own[0].0, "/(/");
        assert!(!v.own[0].3.is_empty(), "the broken rule says what is wrong with it");
        assert_eq!(v.errors.len(), 2, "{:?}", v.errors);
        // Hidden in Settings, it is not reported whatever the profile says, and the view says so.
        let v = profile_view(game, "Test build", Some(&p), Some(&suggestion), &[format!(" {} ", id.to_uppercase())]);
        assert!(v.rules.iter().find(|r| r.id == id).unwrap().hidden);
        assert!(!v.summary.contains("cannot run") && v.summary.contains("1 hidden in Settings"), "{}", v.summary);
    }

    #[test]
    fn sheets_are_grouped_marked_and_attributed() {
        for game in Game::ALL {
            let all = sextant_core::sheets(game);
            let groups = sheet_groups(all);
            assert_eq!(groups.iter().map(|g| g.1.len()).sum::<usize>(), all.len(), "every sheet is in one group");
            assert!(groups.iter().all(|g| !g.0.is_empty()));
            for s in all {
                let v = sheet_view(s, None, false);
                assert_eq!(v.rows.len(), s.rows.len());
                assert_eq!(v.attribution, s.attribution());
                assert_eq!(v.source_url, s.source_url);
                assert_eq!(v.category, s.category);
                assert_eq!(!v.marks.is_empty(), s.has_emphasis(), "{}", s.id);
                if s.has_emphasis() {
                    assert_eq!(v.marks.len(), s.rows.len());
                    for (row, mark) in s.rows.iter().zip(&v.marks) {
                        assert_eq!(mark.0 != 0, row.tone.is_some());
                        assert_eq!(mark.1, row.tag.clone().unwrap_or_default());
                    }
                }
            }
        }
        assert!(Game::ALL.iter().any(|g| sextant_core::sheets(*g).iter().any(|s| s.has_emphasis())), "some sheet has emphasis to show");
    }

    #[test]
    fn sheet_search_finds_rows_in_both_games_and_points_at_them() {
        // Search for a real row label of each game from the other game's tab.
        for (active, other) in [(Game::Poe1, Game::Poe2), (Game::Poe2, Game::Poe1)] {
            // A row whose label is its own in the sheet, so the hit can only be that row.
            let (sheet, row) = sextant_core::sheets(other)
                .iter()
                .find_map(|s| s.rows.iter().position(|r| r.label.len() >= 5 && s.rows.iter().filter(|o| o.label.to_lowercase().contains(&r.label.to_lowercase())).count() == 1).map(|row| (s, row)))
                .unwrap();
            let (hits, _) = sheet_hits(active, &sheet.rows[row].label, |_| true);
            assert!(hits.len() <= SHEET_HITS);
            let hit = hits.iter().find(|h| h.sheet_id == sheet.id && h.poe2 == (other == Game::Poe2) && h.row == Some(row)).unwrap_or_else(|| panic!("{} / {}: {hits:?}", sheet.id, sheet.rows[row].label));
            assert!(hit.other_game && hit.sheet == sheet.title && !hit.snippet.is_empty());
            assert!(sheet.columns.contains(&hit.column), "{}", hit.column);
            // The view the jump opens marks that row.
            let v = sheet_view(sextant_core::sheet(other, &hit.sheet_id).unwrap(), hit.row, true);
            assert_eq!(v.highlight, Some(row));
            assert!(v.other_game);
        }
        assert_eq!(sheet_hits(Game::Poe1, "  ", |_| true), (Vec::new(), 0));
        assert_eq!(sheet_hits(Game::Poe1, "zzzz no such thing qqqq", |_| true), (Vec::new(), 0));
        // More than fit are counted, and a game that is not shown takes no place in the list.
        let (both, all) = sheet_hits(Game::Poe1, "life", |_| true);
        let (one, own) = sheet_hits(Game::Poe2, "life", |g| g == Game::Poe1);
        assert!(both.len() == SHEET_HITS && one.len() == SHEET_HITS && all > own && own > SHEET_HITS, "{all} {own}");
        assert!(one.iter().all(|h| !h.poe2));
        // A row index past the end (an old hit) highlights nothing rather than something wrong.
        let s = &sextant_core::sheets(Game::Poe1)[0];
        assert_eq!(sheet_view(s, Some(s.rows.len()), false).highlight, None);
    }

    #[test]
    fn stopwatch_banks_time_across_stops() {
        let mut w = Stopwatch::default();
        assert!(w.view().is_none(), "an unused stopwatch takes no room");
        w.toggle();
        assert!(w.running());
        w.toggle();
        let stopped = w.elapsed();
        assert!(!w.running());
        assert_eq!(w.elapsed(), stopped, "time stands still while stopped");
        assert!(w.view().is_some());
        w.reset();
        assert!(w.view().is_none() && w.elapsed().is_zero());
    }
}
