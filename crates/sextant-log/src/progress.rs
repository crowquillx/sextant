//! Levelling progress: what the log can honestly tell about a character's levels, the
//! experience penalty of the current area, plus the timers a levelling overlay needs.
//!
//! `Client.txt` contains no experience numbers. It has level-ups
//! (`Name (Class) is now level N`) and area changes (`Generating level N area "id"`), so
//! [`LevelTracker`] reports levels, the time spent at each and the monster level of the
//! current area, and the experience-penalty functions say how much of a monster's
//! experience a character of that level keeps there. Experience per hour or "percent to
//! next level" cannot be derived from the log and is deliberately absent.
//!
//! The penalty formulas are the ones documented by the community wikis:
//!
//! * Path of Exile 1: <https://www.poewiki.net/wiki/Experience#Experience_penalties>
//!   (read December 2026; the page carries a notice that parts of it may be outdated).
//! * Path of Exile 2: <https://www.poe2wiki.net/wiki/Experience#Level_adjustment>
//!   (revision of 30 November 2026, before 1.0: the percentages are shown as approximate).
//!
//! Only the formulas and the small constant tables are used.

use crate::area::{AreaKind, AreaTracker, AreaUpdate};
use crate::campaign::route;
use crate::character::same_name;
use crate::event::{EventKind, LogEvent, LogTime, ServerKind};
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------
// Experience penalty
// ---------------------------------------------------------------------------------------

/// Highest character level.
pub const MAX_LEVEL: u32 = 100;

/// Width of the level range around a character in which monsters give full experience:
/// `floor(3 + level / 16)`.
///
/// In Path of Exile 1 it applies on both sides of the character's level. In Path of
/// Exile 2 it applies only to monsters *above* the character and is capped at 7
/// (level 64 and higher); monsters below the character are penalised from the first level.
///
/// Sources: poewiki.net "Experience" (Experience penalties), poe2wiki.net "Experience"
/// (Level adjustment).
pub fn safe_zone(game: Game, char_level: u32) -> u32 {
    let zone = 3 + char_level / 16;
    match game {
        Game::Poe1 => zone,
        Game::Poe2 => zone.min(7),
    }
}

/// The highest area level a character can count on finding: Tier 17 maps in Path of
/// Exile 1, citadels and the highest map tier in Path of Exile 2. A few areas and map
/// modifiers go further.
const fn highest_area_level(game: Game) -> u32 {
    match game {
        Game::Poe1 => 84,
        Game::Poe2 => 80,
    }
}

/// The areas in which a character gets the most experience from a monster, as
/// [`best_areas`] finds them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BestAreas {
    /// The lowest area level of them.
    pub lowest: u32,
    /// The highest one; `None` when no area is too high for the character.
    pub highest: Option<u32>,
    /// The share of the experience kept there, in whole percent. Below 100 no area gives
    /// the character everything.
    pub percent: u32,
}

/// The area levels that give a character of `char_level` the most experience, by
/// [`xp_multiplier`] in whole percent, which is how the app shows it.
///
/// This is not simply `level ± safe_zone`: Path of Exile 1 counts areas above level 70 as
/// lower than they are, so that a character of level 87 or higher gets full experience
/// nowhere, and in Path of Exile 2 nobody above level 65 does.
pub fn best_areas(game: Game, char_level: u32) -> BestAreas {
    let percent = |area| (xp_multiplier(game, char_level, area) * 100.0).round() as u32;
    let top = highest_area_level(game);
    let best = (1..=top).map(percent).max().unwrap_or(0);
    let lowest = (1..=top).find(|a| percent(*a) == best).unwrap_or(1);
    let highest = (lowest..=top).rev().find(|a| percent(*a) == best).unwrap_or(top);
    BestAreas { lowest, highest: (highest < top).then_some(highest), percent: best }
}

impl std::fmt::Display for BestAreas {
    /// `area levels 54–66`, `area level 78 and up`, `60% at area level 84 and up`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.percent < 100 {
            write!(f, "{}% at ", self.percent)?;
        }
        match self.highest {
            None => write!(f, "area level {} and up", self.lowest),
            Some(h) if h == self.lowest => write!(f, "area level {h}"),
            Some(h) => write!(f, "area levels {}–{h}", self.lowest),
        }
    }
}

/// The monster level an area counts as for the experience penalty.
///
/// Path of Exile 1 treats areas above level 70 as lower:
/// `-0.03 × level² + 5.17 × level − 144.9` (level 75 counts as 74.10, level 83 as 77.54).
/// The wiki tabulates this up to level 84; higher inputs are clamped to 86, where the
/// formula peaks. Path of Exile 2 has no such adjustment.
///
/// Source: poewiki.net "Experience" (Experience penalties).
pub fn effective_monster_level(game: Game, area_level: u32) -> f64 {
    match game {
        Game::Poe1 if area_level > 70 => {
            let l = f64::from(area_level.min(86));
            -0.03 * l * l + 5.17 * l - 144.9
        }
        _ => f64::from(area_level),
    }
}

/// How many levels an area lies outside the character's safe range: negative when the
/// area is too low, positive when it is too high, zero inside the range. Fractional in
/// Path of Exile 1 for areas above level 70.
pub fn level_excess(game: Game, char_level: u32, area_level: u32) -> f64 {
    let player = f64::from(char_level);
    let monster = effective_monster_level(game, area_level);
    let zone = f64::from(safe_zone(game, char_level));
    let below = match game {
        Game::Poe1 => (player - zone) - monster,
        Game::Poe2 => player - monster,
    };
    let above = monster - (player + zone);
    if below > 0.0 {
        -below
    } else if above > 0.0 {
        above
    } else {
        0.0
    }
}

/// Share of a monster's experience kept because of the level difference alone
/// (1.0 inside the safe range, never below 0.01).
///
/// `max(((level + 5) / (level + 5 + excess^2.5))^e, 0.01)` with `e = 1.5` in Path of
/// Exile 1 and `e = 1.3` in Path of Exile 2, where `excess` is [`level_excess`].
///
/// Sources: poewiki.net "Experience" (Experience penalties), poe2wiki.net "Experience"
/// (Level adjustment).
pub fn level_difference_multiplier(game: Game, char_level: u32, area_level: u32) -> f64 {
    let excess = level_excess(game, char_level, area_level).abs();
    if excess == 0.0 {
        return 1.0;
    }
    let exponent = match game {
        Game::Poe1 => 1.5,
        Game::Poe2 => 1.3,
    };
    let base = f64::from(char_level) + 5.0;
    (base / (base + excess.powf(2.5))).powf(exponent).max(0.01)
}

/// The further Path of Exile 1 factor introduced in 3.1 for levels 95–99.
///
/// GGG never gave the numbers. Path of Building (the tooltip of the character level) and
/// Exile-UI both take 6.5%, 11.5%, 18.7%, 28.25% and 40% away; the wiki lists the same
/// figures as divisors (1.065 … 1.4), which is a little more generous. In whole percent
/// the two differ by one at most.
const POE1_LEVEL_95_FACTOR: [f64; 5] = [0.935, 0.885, 0.813, 0.7175, 0.6];

/// Share of experience kept at high character levels regardless of the area.
///
/// Path of Exile 1, level 95 and above: `1 / (1 + 0.1 × (level − 94))` times a further
/// factor of 0.935, 0.885, 0.813, 0.7175, 0.6 for levels 95 to 99 (level 100 gains no
/// experience; it is given level 99's value).
///
/// Path of Exile 2, level 66 and above:
/// `0.985^max(level−65, 0) × 0.925^max(level−90, 0) × 0.530^max(level−95, 0)`, rounded to
/// four decimals.
///
/// Sources: poewiki.net "Experience" (Experience penalties), Path of Building
/// (`src/Modules/Build.lua`, the factors for levels 95 to 99), poe2wiki.net "Experience"
/// (Level adjustment).
pub fn high_level_multiplier(game: Game, char_level: u32) -> f64 {
    match game {
        Game::Poe1 => {
            if char_level < 95 {
                return 1.0;
            }
            let level = char_level.min(99);
            1.0 / (1.0 + 0.1 * f64::from(level - 94)) * POE1_LEVEL_95_FACTOR[(level - 95) as usize]
        }
        Game::Poe2 => {
            let over = |n: u32| char_level.saturating_sub(n) as i32;
            let m = 0.985f64.powi(over(65)) * 0.925f64.powi(over(90)) * 0.530f64.powi(over(95));
            (m * 10_000.0).round() / 10_000.0
        }
    }
}

/// Share of a monster's experience a character of `char_level` keeps in an area of
/// `area_level`: [`level_difference_multiplier`] × [`high_level_multiplier`], never
/// below 0.01 in Path of Exile 1 (where the wiki states the floor on the product).
///
/// Party play, death penalties and experience modifiers are not part of this.
pub fn xp_multiplier(game: Game, char_level: u32, area_level: u32) -> f64 {
    let m = level_difference_multiplier(game, char_level, area_level) * high_level_multiplier(game, char_level);
    match game {
        Game::Poe1 => m.max(0.01),
        Game::Poe2 => m,
    }
}

fn levels(n: f64) -> String {
    let rounded = (n * 10.0).round() / 10.0;
    let unit = if rounded == 1.0 { "level" } else { "levels" };
    if rounded.fract() == 0.0 { format!("{rounded:.0} {unit}") } else { format!("{rounded:.1} {unit}") }
}

/// One line describing the experience a character gets in an area, for example
/// `Area level 45, you are 38: full experience` or
/// `Area level 52, you are 38: 43% experience (area is 9 levels above your safe range)`.
/// With a `≈` in Path of Exile 2, whose penalty nobody has measured again since 1.0.
pub fn xp_note(game: Game, char_level: u32, area_level: u32) -> String {
    let excess = level_excess(game, char_level, area_level);
    let high = high_level_multiplier(game, char_level);
    let head = format!("Area level {area_level}, you are {char_level}");
    if excess == 0.0 && high >= 1.0 {
        return format!("{head}: full experience");
    }
    let percent = (xp_multiplier(game, char_level, area_level) * 100.0).round();
    let side = if excess < 0.0 { "below" } else { "above" };
    let why = match (excess != 0.0, high < 1.0) {
        (true, false) => format!("area is {} {side} your safe range", levels(excess.abs())),
        (true, true) => format!("area is {} {side} your safe range, plus the high-level penalty", levels(excess.abs())),
        _ => "high-level penalty".to_string(),
    };
    format!("{head}: {}{percent:.0}% experience ({why})", if game == Game::Poe2 { "≈ " } else { "" })
}

// ---------------------------------------------------------------------------------------
// Level tracker
// ---------------------------------------------------------------------------------------

/// The character being tracked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CharacterInfo {
    /// Character name.
    pub name: String,
    /// Class or ascendancy as of the latest level-up.
    pub class: String,
    /// Current level.
    pub level: u32,
}

/// One level-up seen in the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelRecord {
    /// The level reached.
    pub level: u32,
    /// When it was reached.
    pub reached: LogTime,
    /// Seconds played at the previous level, when the tracker saw that level begin
    /// (`None` for the first level-up it sees, and after a skipped level).
    pub secs_at_previous: Option<i64>,
}

/// The area the character is in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedArea {
    /// Display name (from the log's own line when there was one, else the English name
    /// of the id).
    pub name: String,
    /// Internal id, when the log had a generation line for it.
    pub area_id: Option<String>,
    /// Monster level, when the log had a generation line for it.
    pub level: Option<u32>,
    /// Category of the area.
    #[serde(default = "unknown_kind")]
    pub kind: AreaKind,
}

fn unknown_kind() -> AreaKind {
    AreaKind::Unknown
}

fn default_idle_gap() -> i64 {
    crate::session::DEFAULT_IDLE_GAP_SECS
}

/// Follows one character's levels and the current area from log events.
///
/// Time is *played* time as far as the log shows it. Not counted: the time the client
/// was closed (after its exit line, or before it reconnects to the login server), AFK
/// mode, and silent gaps longer than the idle limit
/// ([`LevelTracker::set_idle_gap_secs`]).
///
/// Level-ups of party members are logged too. Unless [`LevelTracker::set_character`]
/// names the character, the tracker follows the first character it sees level up that
/// has not been seen joining or leaving the area (those lines are only written about
/// other players), drops that guess when such a line names it, and picks again after the
/// client returns to the login server.
///
/// The area is committed on the language-independent generation line, so it works in
/// every client language and in PoE2. Serialisable, so the history survives a restart;
/// [`LevelTracker::replay`] rebuilds it from the log instead.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LevelTracker {
    game: Game,
    wanted: Option<String>,
    character: Option<CharacterInfo>,
    history: Vec<LevelRecord>,
    levels_gained: u32,
    /// Played seconds on the tracker's own clock.
    played: i64,
    /// `played` at the moment the current level was reached.
    level_started_at: Option<i64>,
    last: Option<LogTime>,
    area: Option<TrackedArea>,
    #[serde(default = "default_areas")]
    areas: AreaTracker,
    /// Names seen in join/leave lines since the last login: other players.
    #[serde(default)]
    others: BTreeSet<String>,
    #[serde(default)]
    afk: bool,
    /// The client wrote its exit line; the clock is stopped until the next event.
    #[serde(default)]
    closed: bool,
    #[serde(default = "default_idle_gap")]
    idle_gap_secs: i64,
    #[serde(default)]
    deaths: u32,
    /// Deaths since the last login of names not known to be ours yet. A death alone proves
    /// nothing; once a level-up names the character, its earlier deaths count.
    #[serde(default)]
    earlier_deaths: BTreeMap<String, u32>,
    #[serde(default)]
    league: Option<String>,
}

fn default_areas() -> AreaTracker {
    AreaTracker::new(Game::Poe1)
}

impl LevelTracker {
    /// New tracker for a game.
    pub fn new(game: Game) -> Self {
        Self {
            game,
            wanted: None,
            character: None,
            history: Vec::new(),
            levels_gained: 0,
            played: 0,
            level_started_at: None,
            last: None,
            area: None,
            areas: AreaTracker::new(game),
            others: BTreeSet::new(),
            afk: false,
            closed: false,
            idle_gap_secs: default_idle_gap(),
            deaths: 0,
            earlier_deaths: BTreeMap::new(),
            league: None,
        }
    }

    /// Rebuilds the tracker from past events (for example the tail of the log read at
    /// start-up), keeping the game, the configured character and the idle limit.
    pub fn replay<'a>(&mut self, events: impl IntoIterator<Item = &'a LogEvent>) {
        let mut fresh = Self::new(self.game);
        fresh.wanted = self.wanted.clone();
        fresh.idle_gap_secs = self.idle_gap_secs;
        for ev in events {
            fresh.feed(ev);
        }
        *self = fresh;
    }

    /// Game being tracked.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Follows only this character (`None` returns to following the first one seen).
    /// A different character than the one tracked so far clears the level history.
    pub fn set_character(&mut self, name: Option<String>) {
        if let (Some(wanted), Some(current)) = (&name, &self.character)
            && !same_name(wanted, &current.name)
        {
            self.forget_character();
        }
        if let Some(name) = &name {
            self.others.retain(|o| !same_name(o, name));
            self.credit_earlier_deaths(name);
        }
        self.wanted = name;
    }

    /// The configured character name.
    pub fn wanted_character(&self) -> Option<&str> {
        self.wanted.as_deref()
    }

    /// Silent gaps between two events longer than this are not played time (default
    /// [`crate::session::DEFAULT_IDLE_GAP_SECS`]).
    pub fn set_idle_gap_secs(&mut self, secs: i64) {
        self.idle_gap_secs = secs.max(1);
    }

    /// Tells the tracker the character's level when no level-up has been seen yet
    /// (for example from the character list), without counting it as a level gained.
    pub fn set_known_level(&mut self, name: &str, class: &str, level: u32) {
        if self.character.as_ref().is_some_and(|c| !same_name(&c.name, name)) {
            self.forget_character();
        }
        self.credit_earlier_deaths(name);
        self.character = Some(CharacterInfo { name: name.to_string(), class: class.to_string(), level });
        self.level_started_at = None;
    }

    /// `name` turned out to be the player's character: the deaths seen before count.
    fn credit_earlier_deaths(&mut self, name: &str) {
        self.earlier_deaths.retain(|who, n| {
            let ours = same_name(who, name);
            self.deaths += if ours { *n } else { 0 };
            !ours
        });
    }

    fn forget_character(&mut self) {
        self.character = None;
        self.history.clear();
        self.levels_gained = 0;
        self.level_started_at = None;
        self.deaths = 0;
        self.league = None;
    }

    /// The tracked character, once a level-up was seen or a level was set.
    pub fn character(&self) -> Option<&CharacterInfo> {
        self.character.as_ref()
    }

    /// Current level.
    pub fn level(&self) -> Option<u32> {
        self.character.as_ref().map(|c| c.level)
    }

    /// League of the tracked character, from a `/whois` reply about it.
    pub fn league(&self) -> Option<&str> {
        self.league.as_deref()
    }

    /// Deaths of the tracked character seen by the tracker.
    pub fn deaths(&self) -> u32 {
        self.deaths
    }

    /// Whether AFK mode is on (the clock is stopped).
    pub fn afk(&self) -> bool {
        self.afk
    }

    /// Level-ups seen, oldest first.
    pub fn history(&self) -> &[LevelRecord] {
        &self.history
    }

    /// Levels gained since the tracker started.
    pub fn levels_gained(&self) -> u32 {
        self.levels_gained
    }

    /// The area the character is in.
    pub fn area(&self) -> Option<&TrackedArea> {
        self.area.as_ref()
    }

    /// Monster level of the current area.
    pub fn area_level(&self) -> Option<u32> {
        self.area.as_ref().and_then(|a| a.level)
    }

    /// Seconds between `last` and `until` that count as played.
    fn countable(&self, until: LogTime) -> i64 {
        self.countable_as(until, false)
    }

    /// `held`: nothing at `until` says the player was there (the live clock, a logout without
    /// an exit line), so no more than the live clock shows ([`crate::session::countable_gap`]).
    fn countable_as(&self, until: LogTime, held: bool) -> i64 {
        let Some(last) = self.last else { return 0 };
        if self.afk || self.closed {
            return 0;
        }
        crate::session::countable_gap(until.secs_since(last), crate::session::DEFAULT_STALE_SECS, self.idle_gap_secs, held)
    }

    fn played_at(&self, now: Option<LogTime>) -> i64 {
        match now {
            Some(now) => self.played + self.countable_as(now, true),
            None => self.played,
        }
    }

    /// Seconds played at the current level, as of `now` (`None`: as of the last event).
    /// `None` until the tracker has seen the current level begin.
    pub fn secs_at_current_level(&self, now: Option<LogTime>) -> Option<i64> {
        self.level_started_at.map(|start| self.played_at(now) - start)
    }

    /// Seconds played at `level`, for levels the tracker saw from start to end.
    pub fn secs_at_level(&self, level: u32) -> Option<i64> {
        self.history.iter().find(|r| r.level == level + 1).and_then(|r| r.secs_at_previous)
    }

    /// Average seconds per level over the last `n` completed levels (fewer when fewer
    /// are known); `None` when no level was timed from start to end.
    pub fn avg_secs_per_level(&self, n: usize) -> Option<f64> {
        let timed: Vec<i64> = self.history.iter().rev().filter_map(|r| r.secs_at_previous).take(n).collect();
        (!timed.is_empty()).then(|| timed.iter().sum::<i64>() as f64 / timed.len() as f64)
    }

    /// Share of monster experience kept in the current area ([`xp_multiplier`]).
    pub fn xp_multiplier(&self) -> Option<f64> {
        Some(xp_multiplier(self.game, self.level()?, self.area_level()?))
    }

    /// One line about the experience in the current area ([`xp_note`]), once both the
    /// character's level and the area's monster level are known. Towns and hideouts
    /// have a monster level too; the caller decides whether to show the note there
    /// ([`TrackedArea::kind`]).
    pub fn xp_note(&self) -> Option<String> {
        Some(xp_note(self.game, self.level()?, self.area_level()?))
    }

    fn follows(&self, name: &str) -> bool {
        match (&self.wanted, &self.character) {
            (Some(wanted), _) => same_name(wanted, name),
            (None, _) if self.others.contains(name) => false,
            (None, Some(current)) => current.name == name,
            (None, None) => true,
        }
    }

    /// Whether `name` is the configured character or the one a level-up showed.
    fn known(&self, name: &str) -> bool {
        self.wanted.as_deref().is_some_and(|w| same_name(w, name)) || self.character.as_ref().is_some_and(|c| same_name(&c.name, name))
    }

    fn sync_area(&mut self) {
        self.area = self.areas.current().map(|v| TrackedArea { name: v.name.clone(), area_id: v.area_id.clone(), level: v.level, kind: v.kind });
    }

    /// Feeds one event. Returns `true` when the tracked character levelled up.
    pub fn feed(&mut self, ev: &LogEvent) -> bool {
        if ev.game != self.game {
            return false;
        }
        let restarted = matches!(ev.kind, EventKind::Connecting { server: ServerKind::Login, .. });
        if !restarted {
            self.played += self.countable(ev.time);
        } else {
            // Back at character select without an exit line: the character was in its area
            // until now, as far as the live clock showed it.
            self.played += self.countable_as(ev.time, true);
        }
        self.last = Some(ev.time);
        self.closed = false;
        if self.areas.feed(ev) != AreaUpdate::None {
            self.sync_area();
        }
        match &ev.kind {
            EventKind::Connecting { server: ServerKind::Login, .. } => {
                self.afk = false;
                self.others.clear();
                self.earlier_deaths.clear();
                // Back at character selection: another character may be played next.
                if self.wanted.is_none() {
                    self.forget_character();
                }
                false
            }
            EventKind::ClientExit => {
                self.closed = true;
                self.afk = false;
                false
            }
            EventKind::AfkMode { on, .. } => {
                self.afk = *on;
                false
            }
            EventKind::PlayerJoined { player } | EventKind::PlayerLeft { player } => {
                if !self.wanted.as_deref().is_some_and(|w| same_name(w, player)) {
                    self.others.insert(player.clone());
                    self.earlier_deaths.remove(player);
                    // The character followed so far turns out to be a party member.
                    if self.character.as_ref().is_some_and(|c| &c.name == player) {
                        self.forget_character();
                    }
                }
                false
            }
            EventKind::Death { character } | EventKind::Suicide { character } => {
                // A death alone proves nothing: it counts once the character is known.
                if self.known(character) {
                    self.deaths += 1;
                } else if self.wanted.is_none() && !self.others.contains(character) {
                    *self.earlier_deaths.entry(character.clone()).or_default() += 1;
                }
                false
            }
            // The reply to `/whois` gives the level without waiting for a level-up. It is
            // only taken for a name already known to be ours: anyone can be asked about.
            EventKind::Whois { character, level, class, league, .. } => {
                if self.known(character) {
                    self.league = Some(league.clone());
                    if self.character.as_ref().map(|c| c.level) != Some(*level) {
                        self.level_started_at = None;
                    }
                    self.character = Some(CharacterInfo { name: character.clone(), class: class.clone(), level: *level });
                }
                false
            }
            EventKind::LevelUp { character, class, level } if self.follows(character) => {
                let previous = self.character.as_ref().map(|c| c.level);
                // Only a step of exactly one level times the previous level.
                let secs_at_previous = match (previous, self.level_started_at) {
                    (Some(p), Some(start)) if p + 1 == *level => Some(self.played - start),
                    _ => None,
                };
                self.credit_earlier_deaths(character);
                self.history.push(LevelRecord { level: *level, reached: ev.time, secs_at_previous });
                self.levels_gained += 1;
                self.level_started_at = Some(self.played);
                self.character = Some(CharacterInfo { name: character.clone(), class: class.clone(), level: *level });
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------------------
// Stopwatch and countdown
// ---------------------------------------------------------------------------------------

/// A monotonic time source for [`Stopwatch`] and [`Countdown`].
pub trait TimeSource: Send + Sync {
    /// Time since an arbitrary fixed origin; never goes backwards.
    fn now(&self) -> Duration;
}

/// The real monotonic clock.
#[derive(Clone, Copy, Debug)]
pub struct MonotonicClock(Instant);

impl MonotonicClock {
    /// A clock whose origin is now.
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeSource for MonotonicClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }
}

/// A clock that moves only when told to, for tests.
#[derive(Debug, Default)]
pub struct ManualClock(Mutex<Duration>);

impl ManualClock {
    /// A clock standing at zero.
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves the clock forward.
    pub fn advance(&self, by: Duration) {
        let mut now = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *now += by;
    }
}

impl TimeSource for ManualClock {
    fn now(&self) -> Duration {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A stopwatch that can be paused and resumed; the time adds up across runs.
#[derive(Clone)]
pub struct Stopwatch {
    clock: Arc<dyn TimeSource>,
    accumulated: Duration,
    running_since: Option<Duration>,
}

impl std::fmt::Debug for Stopwatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stopwatch").field("elapsed", &self.elapsed()).field("running", &self.is_running()).finish()
    }
}

impl Default for Stopwatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Stopwatch {
    /// A stopped stopwatch at zero on the real clock.
    pub fn new() -> Self {
        Self::with_clock(Arc::new(MonotonicClock::new()))
    }

    /// A stopped stopwatch at zero on the given clock.
    pub fn with_clock(clock: Arc<dyn TimeSource>) -> Self {
        Self { clock, accumulated: Duration::ZERO, running_since: None }
    }

    /// Starts or resumes; does nothing while running.
    pub fn start(&mut self) {
        if self.running_since.is_none() {
            self.running_since = Some(self.clock.now());
        }
    }

    /// Pauses, keeping the time so far; does nothing while stopped.
    pub fn stop(&mut self) {
        if let Some(since) = self.running_since.take() {
            self.accumulated += self.clock.now().saturating_sub(since);
        }
    }

    /// Starts when stopped, stops when running. Returns whether it runs now.
    pub fn toggle(&mut self) -> bool {
        if self.is_running() { self.stop() } else { self.start() }
        self.is_running()
    }

    /// Stops and returns to zero.
    pub fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.running_since = None;
    }

    /// Whether it is running.
    pub fn is_running(&self) -> bool {
        self.running_since.is_some()
    }

    /// Total time measured so far.
    pub fn elapsed(&self) -> Duration {
        self.accumulated + self.running_since.map(|since| self.clock.now().saturating_sub(since)).unwrap_or_default()
    }

    /// Starts the stopwatch as if it had already measured `elapsed` (restoring a saved one).
    pub fn set_elapsed(&mut self, elapsed: Duration) {
        self.accumulated = elapsed;
        if self.running_since.is_some() {
            self.running_since = Some(self.clock.now());
        }
    }
}

/// A countdown from a set duration that can be paused and resumed.
#[derive(Clone, Debug)]
pub struct Countdown {
    watch: Stopwatch,
    duration: Duration,
}

impl Countdown {
    /// A stopped countdown of `duration` on the real clock.
    pub fn new(duration: Duration) -> Self {
        Self { watch: Stopwatch::new(), duration }
    }

    /// A stopped countdown of `duration` on the given clock.
    pub fn with_clock(clock: Arc<dyn TimeSource>, duration: Duration) -> Self {
        Self { watch: Stopwatch::with_clock(clock), duration }
    }

    /// Sets a new duration and returns to the start, stopped.
    pub fn set_duration(&mut self, duration: Duration) {
        self.duration = duration;
        self.watch.reset();
    }

    /// The duration counted down from.
    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// Starts or resumes.
    pub fn start(&mut self) {
        self.watch.start();
    }

    /// Pauses.
    pub fn stop(&mut self) {
        self.watch.stop();
    }

    /// Returns to the full duration, stopped.
    pub fn reset(&mut self) {
        self.watch.reset();
    }

    /// Whether it is counting (it keeps "running" after reaching zero until stopped).
    pub fn is_running(&self) -> bool {
        self.watch.is_running()
    }

    /// Time left; zero once finished.
    pub fn remaining(&self) -> Duration {
        self.duration.saturating_sub(self.watch.elapsed())
    }

    /// Whether the time is up.
    pub fn finished(&self) -> bool {
        self.watch.elapsed() >= self.duration
    }

    /// Done fraction, 0.0–1.0 (1.0 for a zero duration).
    pub fn fraction(&self) -> f32 {
        if self.duration.is_zero() { 1.0 } else { (self.watch.elapsed().as_secs_f32() / self.duration.as_secs_f32()).min(1.0) }
    }
}

/// `1:02:03` or `2:03`.
pub fn format_duration(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

// ---------------------------------------------------------------------------------------
// Campaign splits
// ---------------------------------------------------------------------------------------

/// The moment an act was first reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Split {
    /// Act number as [`crate::campaign::CampaignAct::number`] counts it.
    pub act: u8,
    /// Wall-clock time of the log line.
    pub reached: LogTime,
    /// Play time of the run when the act was reached, in seconds. `None` in runs saved by
    /// Sextant 0.1.0, which timed acts by the wall clock (see [`Splits::is_legacy`]).
    #[serde(default)]
    pub played: Option<i64>,
}

/// Speed-run style timing of the campaign: when each act was reached and how long each took,
/// in play time. Play time follows the log like the session clock does: a silent gap longer
/// than [`crate::DEFAULT_IDLE_GAP_SECS`] and the time between closing the client and starting it
/// again are not counted, so a campaign played over several evenings is not timed in months.
///
/// An act counts as reached when the first of its areas is entered (see
/// [`Splits::act_of_area`]). Acts are only ever recorded in ascending order, so going back to an
/// earlier act's town changes nothing, and only one act at a time, so a waypoint to a town far
/// ahead of the run (a character that finished the campaign outside this log) changes nothing
/// either. A new character entering the campaign's first area
/// starts a new run. Serialisable, so a run survives a restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Splits {
    game: Game,
    started: Option<LogTime>,
    splits: Vec<Split>,
    finished: Option<LogTime>,
    /// Play time since the start, up to `last`.
    #[serde(default)]
    played: i64,
    /// The last log line counted; `None` while the client is closed.
    #[serde(default)]
    last: Option<LogTime>,
    /// Play time at the end of the campaign.
    #[serde(default)]
    finished_played: Option<i64>,
    /// No area was made since character select: the next one is where a character starts.
    #[serde(default)]
    at_select: bool,
}

/// Whether `next` can come after `current` in a campaign: the acts are walked in order.
fn act_follows(current: u8, next: u8) -> bool {
    next <= current || next == current + 1
}

/// Area id (lower case) to act number, plus the area that ends the campaign.
struct AreaActs {
    acts: HashMap<String, u8>,
    end_area: Option<String>,
    /// The campaign's first area: entering it again after act 1 means a new character.
    first_area: Option<String>,
}

impl AreaActs {
    fn of(game: Game) -> Self {
        let mut acts: HashMap<String, u8> = HashMap::new();
        for act in route(game) {
            for step in act.steps {
                acts.entry(step.area_id.to_ascii_lowercase()).or_insert(act.number);
            }
        }
        // The route ends in the endgame town; it appears nowhere earlier.
        let steps = crate::campaign::steps_for(game, crate::campaign::RouteOptions::default());
        let end_area = steps
            .last()
            .filter(|s| s.step.town)
            .map(|s| s.step.area_id.to_ascii_lowercase())
            .filter(|id| steps.iter().filter(|s| s.step.area_id.eq_ignore_ascii_case(id)).count() == 1);
        let first_area = steps.first().map(|s| s.step.area_id.to_ascii_lowercase());
        Self { acts, end_area, first_area }
    }

    /// The table of a game, built on first use.
    fn get(game: Game) -> &'static AreaActs {
        static POE1: OnceLock<AreaActs> = OnceLock::new();
        static POE2: OnceLock<AreaActs> = OnceLock::new();
        match game {
            Game::Poe1 => POE1.get_or_init(|| AreaActs::of(Game::Poe1)),
            Game::Poe2 => POE2.get_or_init(|| AreaActs::of(Game::Poe2)),
        }
    }
}

impl Splits {
    /// An empty run for a game.
    pub fn new(game: Game) -> Self {
        Self { game, started: None, splits: Vec::new(), finished: None, played: 0, last: None, finished_played: None, at_select: false }
    }

    /// Game of the run.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Forgets everything recorded.
    pub fn reset(&mut self) {
        *self = Self::new(self.game);
    }

    /// Whether the run was recorded by the wall clock (Sextant 0.1.0) and should be rebuilt
    /// from the log rather than continued.
    pub fn is_legacy(&self) -> bool {
        self.splits.iter().any(|s| s.played.is_none())
    }

    /// Counts the time up to `at` as play, unless the gap is too long to be play; `held`: no
    /// line at `at` says the player was there ([`crate::session::countable_gap`]).
    fn tick_as(&mut self, at: LogTime, held: bool) {
        if self.started.is_none() || self.finished.is_some() {
            return;
        }
        match self.last {
            Some(last) => {
                self.played += crate::session::countable_gap(at.secs_since(last), crate::session::DEFAULT_STALE_SECS, crate::session::DEFAULT_IDLE_GAP_SECS, held);
                // Also when the clock went back (the end of summer time): what follows counts
                // from here, rather than not at all until the clock passes `last` again.
                self.last = Some(at);
            }
            None => self.last = Some(at),
        }
    }

    fn tick(&mut self, at: LogTime) {
        self.tick_as(at, false);
    }

    /// Play time up to `now`, counting of the time since the last line what the session's live
    /// clock counts: all of it while short, then no more than the stale limit.
    fn played_at(&self, now: LogTime) -> i64 {
        let since = self.last.map_or(0, |last| crate::session::countable_gap(now.secs_since(last), crate::session::DEFAULT_STALE_SECS, crate::session::DEFAULT_IDLE_GAP_SECS, true));
        self.played + since
    }

    /// When the run started: the first act reached, unless [`Splits::start`] set it.
    pub fn started(&self) -> Option<LogTime> {
        self.started
    }

    /// When the area that ends the campaign route was entered.
    pub fn finished(&self) -> Option<LogTime> {
        self.finished
    }

    /// The acts reached so far, in order.
    pub fn splits(&self) -> &[Split] {
        &self.splits
    }

    /// The act the run is in.
    pub fn current_act(&self) -> Option<u8> {
        self.splits.last().map(|s| s.act)
    }

    /// Sets the start of the run explicitly (for example at character creation).
    pub fn start(&mut self, at: LogTime) {
        self.started = Some(at);
        self.played = 0;
        self.last = Some(at);
    }

    /// Records that `act` was reached at `at`. Returns `true` when that is news: the
    /// act is later than every act recorded so far.
    pub fn reach_act(&mut self, act: u8, at: LogTime) -> bool {
        if self.finished.is_some() || self.splits.last().is_some_and(|s| s.act >= act) {
            return false;
        }
        if self.started.is_none() {
            self.start(at);
        }
        self.tick(at);
        self.splits.push(Split { act, reached: at, played: Some(self.played) });
        true
    }

    /// Records the end of the campaign. Returns `true` the first time.
    pub fn finish(&mut self, at: LogTime) -> bool {
        if self.finished.is_some() || self.splits.is_empty() {
            return false;
        }
        self.tick(at);
        self.finished = Some(at);
        self.finished_played = Some(self.played);
        true
    }

    /// The act an area id belongs to: read from the id itself where it names the act
    /// (`1_3_town`, `2_6_4`, `G2_1`), otherwise looked up in the campaign route.
    pub fn act_of_area(&self, area_id: &str) -> Option<u8> {
        let id = area_id.to_ascii_lowercase();
        // PoE2's old Cruel difficulty prefixed the ids with `C_`.
        let id = match self.game {
            Game::Poe2 => id.strip_prefix("c_").unwrap_or(&id),
            Game::Poe1 => &id,
        };
        let from_id = match self.game {
            // `{part}_{act}_{zone}`
            Game::Poe1 => {
                let mut parts = id.split('_');
                let part: Option<u8> = parts.next().and_then(|p| p.parse().ok());
                let act: Option<u8> = parts.next().and_then(|a| a.parse().ok());
                match (part, act) {
                    (Some(1), Some(act @ 1..=5)) | (Some(2), Some(act @ 6..=10)) => Some(act),
                    _ => None,
                }
            }
            // `g{act}_{zone}`
            Game::Poe2 => id.strip_prefix('g').and_then(|rest| rest.split('_').next()).and_then(|n| n.parse::<u8>().ok()).filter(|n| *n >= 1),
        };
        // An id that names no act (`Labyrinth_Airlock`): the route's first use of it, or the
        // game's own table when that puts it earlier (the Labyrinth opens in Act 3; the route
        // runs it in Act 4).
        from_id.or_else(|| {
            let routed = AreaActs::get(self.game).acts.get(id).copied()?;
            let table = crate::area::area_info(self.game, id).map(|a| a.act).filter(|a| *a >= 1);
            Some(table.map_or(routed, |t| t.min(routed)))
        })
    }

    /// Feeds a log event (only area generation lines of the right game matter; they are
    /// the same in every client language). Returns `true` when a new act was reached or
    /// the campaign was finished.
    pub fn feed(&mut self, ev: &LogEvent) -> bool {
        if ev.game != self.game {
            return false;
        }
        match ev.kind {
            // The client was started: the time since its last line was not play.
            EventKind::Connecting { server: ServerKind::Login, .. } => {
                self.at_select = true;
                if self.started.is_some() && self.finished.is_none() {
                    // Without an exit line before it, the time since the last line is counted
                    // as the live clock showed it.
                    self.tick_as(ev.time, true);
                    self.last = Some(ev.time);
                }
            }
            EventKind::ClientExit => {
                self.tick(ev.time);
                self.last = None;
            }
            _ => self.tick(ev.time),
        }
        let EventKind::AreaGenerated { area_id, .. } = &ev.kind else { return false };
        let from_select = std::mem::take(&mut self.at_select);
        let id = crate::area::normalize_area_id(area_id);
        let lower = id.to_ascii_lowercase();
        let areas = AreaActs::get(self.game);
        if areas.end_area.as_deref() == Some(lower.as_str()) {
            // Only the end of this run's campaign: another character (one that finished long
            // ago, entering its endgame town) does not end a run still in an earlier act.
            let last_act = self.act_of_area(id);
            return last_act.is_none_or(|last| self.current_act().is_some_and(|act| act >= last)) && self.finish(ev.time);
        }
        // The first area again, after the run got past act 1, as the first area after character
        // select: another character's campaign. Walked back into from act 1's town, the same.
        if from_select && areas.first_area.as_deref() == Some(lower.as_str()) && (self.finished.is_some() || self.current_act().is_some_and(|act| act > 1)) {
            self.reset();
        }
        match self.act_of_area(id) {
            Some(act) if self.follows_on(act) => self.reach_act(act, ev.time),
            _ => false,
        }
    }

    /// Whether entering an area of `act` can be the run's next act. The campaign is walked in
    /// order, so an area more than one act ahead means the character got there outside this log
    /// (a character that finished the campaign long ago, waypointing to an old town): it says
    /// nothing about how long this run's acts took.
    fn follows_on(&self, act: u8) -> bool {
        self.current_act().is_none_or(|current| act_follows(current, act))
    }

    /// Whether the run should be rebuilt from the log rather than continued: it was timed by the
    /// wall clock (Sextant 0.1.0), or it holds an act that could not have followed the one
    /// before it (Sextant 0.1.1 recorded a waypoint from Act 3 to an interlude as Act 5).
    pub fn needs_rebuild(&self) -> bool {
        self.is_legacy() || self.splits.windows(2).any(|w| !act_follows(w[0].act, w[1].act))
    }

    /// Rebuilds the run from past events (the log tail read at start-up). An explicit
    /// [`Splits::start`] is forgotten.
    pub fn replay<'a>(&mut self, events: impl IntoIterator<Item = &'a LogEvent>) {
        self.reset();
        for ev in events {
            self.feed(ev);
        }
    }

    /// Seconds from the start of the run to reaching `act`.
    pub fn secs_to_act(&self, act: u8) -> Option<i64> {
        let split = self.splits.iter().find(|s| s.act == act)?;
        Some(split.played.unwrap_or_else(|| split.reached.secs_since(self.started.unwrap_or(split.reached))))
    }

    /// Seconds spent in `act`: from reaching it to reaching the next recorded act (or
    /// the end of the campaign). For the act in progress it is the time up to `now`,
    /// and `None` without a `now`.
    pub fn act_secs(&self, act: u8, now: Option<LogTime>) -> Option<i64> {
        let i = self.splits.iter().position(|s| s.act == act)?;
        let split = self.splits[i];
        if let Some(from) = split.played {
            let end = match self.splits.get(i + 1) {
                Some(next) => next.played?,
                None => self.finished_played.or_else(|| now.map(|n| self.played_at(n)))?,
            };
            return Some((end - from).max(0));
        }
        let end = match self.splits.get(i + 1) {
            Some(next) => next.reached,
            None => self.finished.or(now)?,
        };
        Some(end.secs_since(split.reached).max(0))
    }

    /// `(act, seconds)` for every act whose duration is known (see [`Splits::act_secs`]).
    pub fn act_durations(&self, now: Option<LogTime>) -> Vec<(u8, i64)> {
        self.splits.iter().filter_map(|s| Some((s.act, self.act_secs(s.act, now)?))).collect()
    }

    /// Seconds from the start to the end of the campaign, or to `now` while it runs.
    pub fn total_secs(&self, now: Option<LogTime>) -> Option<i64> {
        self.started?;
        if self.is_legacy() {
            return Some(self.finished.or(now)?.secs_since(self.started?).max(0));
        }
        self.finished_played.or_else(|| now.map(|n| self.played_at(n)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::parse_line;

    fn ev(game: Game, time: &str, payload: &str) -> LogEvent {
        parse_line(&format!("2026/12/07 {time} 1 abc [INFO Client 1] {payload}"), game).unwrap_or_else(|| panic!("unparsed: {payload}"))
    }

    fn t(time: &str) -> LogTime {
        LogTime::parse(&format!("2026/12/07 {time}")).unwrap()
    }

    fn close(a: f64, b: f64, tolerance: f64) -> bool {
        (a - b).abs() <= tolerance
    }

    #[test]
    fn poe1_safe_zone_and_range() {
        // Wiki table: 1–15 → 3, 16–31 → 4, 32–47 → 5, 48–63 → 6, 64–79 → 7, 80–95 → 8, 96+ → 9.
        for (level, zone) in [(1, 3), (15, 3), (16, 4), (24, 4), (31, 4), (32, 5), (48, 6), (64, 7), (79, 7), (80, 8), (95, 8), (96, 9), (100, 9)] {
            assert_eq!(safe_zone(Game::Poe1, level), zone, "level {level}");
        }
        assert_eq!(best_areas(Game::Poe1, 24).to_string(), "area levels 20–28");
        assert_eq!(best_areas(Game::Poe1, 2).to_string(), "area levels 1–5");
    }

    #[test]
    fn poe1_level_difference_matches_the_wiki_examples() {
        // "a level 24 character receives 95% experience for level 19 monsters, 52.5% for
        // level 17 monsters, and 20% for level 15 monsters."
        for area in 20..=28 {
            assert_eq!(xp_multiplier(Game::Poe1, 24, area), 1.0, "area {area}");
        }
        assert!(close(xp_multiplier(Game::Poe1, 24, 19), 0.95, 0.001));
        assert!(close(xp_multiplier(Game::Poe1, 24, 17), 0.525, 0.001));
        assert!(close(xp_multiplier(Game::Poe1, 24, 15), 0.20, 0.001));
        // Symmetric: one level above the range costs the same as one below.
        assert_eq!(xp_multiplier(Game::Poe1, 24, 29), xp_multiplier(Game::Poe1, 24, 19));
        // The floor is 1%.
        assert_eq!(xp_multiplier(Game::Poe1, 60, 1), 0.01);
        assert_eq!(level_excess(Game::Poe1, 24, 15), -5.0);
        assert_eq!(level_excess(Game::Poe1, 24, 30), 2.0);
    }

    #[test]
    fn poe1_high_areas_count_as_lower() {
        // Wiki table of effective monster levels.
        for (area, effective) in [(70, 70.0), (71, 70.94), (75, 74.10), (77, 75.32), (80, 76.70), (82, 77.32), (83, 77.54), (84, 77.70)] {
            assert!(close(effective_monster_level(Game::Poe1, area), effective, 0.006), "area {area}");
        }
        assert_eq!(effective_monster_level(Game::Poe1, 45), 45.0);
        assert_eq!(effective_monster_level(Game::Poe1, 100), effective_monster_level(Game::Poe1, 86));
        assert_eq!(effective_monster_level(Game::Poe2, 82), 82.0);
        // Level 90 in a level 83 area: safe zone 8, effective level 77.54, so 4.46 levels short.
        assert!(close(level_excess(Game::Poe1, 90, 83), -4.46, 0.001));
        let expected = (95.0f64 / (95.0 + 4.46f64.powf(2.5))).powf(1.5);
        assert!(close(xp_multiplier(Game::Poe1, 90, 83), expected, 1e-9));
        assert!(xp_multiplier(Game::Poe1, 90, 83) < 1.0);
        // Level 85 keeps everything there: 85 - 8 = 77 ≤ 77.54.
        assert_eq!(xp_multiplier(Game::Poe1, 85, 83), 1.0);
    }

    #[test]
    fn poe1_level_95_penalty() {
        assert_eq!(high_level_multiplier(Game::Poe1, 94), 1.0);
        // Path of Building and Exile-UI: 0.850, 0.738, 0.625, 0.513, 0.400.
        for (level, share) in [(95, 0.935 / 1.1), (96, 0.885 / 1.2), (97, 0.813 / 1.3), (98, 0.7175 / 1.4), (99, 0.6 / 1.5)] {
            assert!(close(high_level_multiplier(Game::Poe1, level), share, 1e-12), "level {level}");
        }
        assert_eq!(high_level_multiplier(Game::Poe1, 100), high_level_multiplier(Game::Poe1, 99));
        // Both penalties multiply.
        let both = level_difference_multiplier(Game::Poe1, 96, 83) * high_level_multiplier(Game::Poe1, 96);
        assert!(close(xp_multiplier(Game::Poe1, 96, 83), both, 1e-12));
        assert!(both < 0.5 && both > 0.01);
        assert_eq!(xp_multiplier(Game::Poe1, 99, 1), 0.01);
    }

    #[test]
    fn the_best_areas_agree_with_the_percentage_shown() {
        for game in [Game::Poe1, Game::Poe2] {
            for level in 1..=MAX_LEVEL {
                let best = best_areas(game, level);
                let shown = |area: u32| (xp_multiplier(game, level, area) * 100.0).round() as u32;
                let range = best.lowest..=best.highest.unwrap_or(highest_area_level(game));
                for area in 1..=highest_area_level(game) {
                    if range.contains(&area) {
                        assert_eq!(shown(area), best.percent, "{game:?} level {level}, area {area}");
                    } else {
                        assert!(shown(area) < best.percent, "{game:?} level {level}, area {area}");
                    }
                }
            }
        }
        // The level 90 character of the report was told "area levels 82–98" next to 58%.
        assert_eq!(best_areas(Game::Poe1, 90).to_string(), "60% at area level 84 and up");
        assert_eq!(best_areas(Game::Poe1, 60).to_string(), "area levels 54–66");
        assert_eq!(best_areas(Game::Poe1, 84), BestAreas { lowest: 78, highest: None, percent: 100 });
        // Nobody gets everything any more from these levels on.
        assert!(best_areas(Game::Poe1, 86).percent == 100 && best_areas(Game::Poe1, 87).percent < 100);
        assert!(best_areas(Game::Poe2, 65).percent == 100 && best_areas(Game::Poe2, 66).percent < 100);
        assert_eq!(best_areas(Game::Poe2, 70).to_string(), "93% at area levels 70–77");
        assert_eq!(BestAreas { lowest: 9, highest: Some(9), percent: 100 }.to_string(), "area level 9");
    }

    #[test]
    fn poe2_range_is_one_sided_and_capped() {
        // Wiki table: 1–15 → +3, 16–31 → +4, 32–47 → +5, 48–63 → +6, 64+ → +7.
        for (level, zone) in [(1, 3), (15, 3), (16, 4), (31, 4), (32, 5), (47, 5), (48, 6), (63, 6), (64, 7), (80, 7), (100, 7)] {
            assert_eq!(safe_zone(Game::Poe2, level), zone, "level {level}");
        }
        assert_eq!(best_areas(Game::Poe2, 32).to_string(), "area levels 32–37");
        // "a level 32 player fighting a level 30 monster has an effective difference of 2";
        // "a level 32 player fights a level 40 monster … the effective difference is 3".
        assert_eq!(level_excess(Game::Poe2, 32, 30), -2.0);
        assert_eq!(level_excess(Game::Poe2, 32, 40), 3.0);
        assert_eq!(level_excess(Game::Poe2, 32, 37), 0.0);
        assert_eq!(xp_multiplier(Game::Poe2, 32, 32), 1.0);
        assert_eq!(xp_multiplier(Game::Poe2, 32, 37), 1.0);
        assert!(close(xp_multiplier(Game::Poe2, 32, 30), (37.0f64 / (37.0 + 2.0f64.powf(2.5))).powf(1.3), 1e-12));
        assert!(close(xp_multiplier(Game::Poe2, 32, 40), (37.0f64 / (37.0 + 3.0f64.powf(2.5))).powf(1.3), 1e-12));
        // "At high levels, this occurs at a difference of around 25 levels below the player."
        assert_eq!(level_difference_multiplier(Game::Poe2, 60, 30), 0.01);
        assert!(level_difference_multiplier(Game::Poe2, 60, 40) > 0.01);
    }

    #[test]
    fn poe2_high_level_penalty_matches_the_wiki_table() {
        for (level, multiplier) in [
            (1, 1.0),
            (65, 1.0),
            (66, 0.9850),
            (67, 0.9702),
            (70, 0.9272),
            (72, 0.8996),
            (81, 0.7852),
            (85, 0.7391),
            (90, 0.6853),
            (91, 0.6244),
            (92, 0.5689),
        ] {
            assert_eq!(high_level_multiplier(Game::Poe2, level), multiplier, "level {level}");
        }
        assert!(high_level_multiplier(Game::Poe2, 96) < high_level_multiplier(Game::Poe2, 95) * 0.53);
        assert!(close(xp_multiplier(Game::Poe2, 90, 82), 0.6853 * level_difference_multiplier(Game::Poe2, 90, 82), 1e-12));
    }

    #[test]
    fn notes() {
        assert_eq!(xp_note(Game::Poe1, 38, 42), "Area level 42, you are 38: full experience");
        assert_eq!(xp_note(Game::Poe2, 38, 43), "Area level 43, you are 38: full experience");
        assert_eq!(xp_note(Game::Poe1, 38, 52), "Area level 52, you are 38: 6% experience (area is 9 levels above your safe range)");
        assert_eq!(xp_note(Game::Poe1, 24, 19), "Area level 19, you are 24: 95% experience (area is 1 level below your safe range)");
        assert_eq!(xp_note(Game::Poe2, 32, 30), "Area level 30, you are 32: ≈ 83% experience (area is 2 levels below your safe range)");
        assert_eq!(xp_note(Game::Poe1, 90, 83), "Area level 83, you are 90: 58% experience (area is 4.5 levels below your safe range)");
        assert_eq!(xp_note(Game::Poe2, 70, 72), "Area level 72, you are 70: ≈ 93% experience (high-level penalty)");
        assert_eq!(
            xp_note(Game::Poe2, 92, 82),
            "Area level 82, you are 92: ≈ 9% experience (area is 10 levels below your safe range, plus the high-level penalty)"
        );
    }

    #[test]
    fn tracks_levels_times_and_the_area() {
        let g = Game::Poe1;
        let mut tr = LevelTracker::new(g);
        assert!(tr.character().is_none() && tr.xp_note().is_none() && tr.avg_secs_per_level(3).is_none());
        tr.feed(&ev(g, "10:00:00", "Generating level 2 area \"1_1_2\" with seed 77"));
        tr.feed(&ev(g, "10:00:05", ": You have entered The Coast."));
        assert_eq!(tr.area_level(), Some(2));
        assert_eq!(tr.area().unwrap().area_id.as_deref(), Some("1_1_2"));
        // Level is unknown until the first level-up.
        assert!(tr.xp_note().is_none() && tr.secs_at_current_level(None).is_none());

        assert!(tr.feed(&ev(g, "10:02:00", ": MyWitch (Witch) is now level 2")));
        assert_eq!(tr.character(), Some(&CharacterInfo { name: "MyWitch".into(), class: "Witch".into(), level: 2 }));
        assert_eq!(tr.history()[0].secs_at_previous, None);
        assert_eq!(tr.xp_note().as_deref(), Some("Area level 2, you are 2: full experience"));
        // A party member's level-up is not ours.
        assert!(!tr.feed(&ev(g, "10:03:00", ": Friend (Duelist) is now level 9")));
        assert_eq!(tr.level(), Some(2));

        assert!(tr.feed(&ev(g, "10:06:00", ": MyWitch (Witch) is now level 3")));
        assert!(tr.feed(&ev(g, "10:16:00", ": MyWitch (Witch) is now level 4")));
        assert_eq!((tr.secs_at_level(2), tr.secs_at_level(3), tr.secs_at_level(4)), (Some(240), Some(600), None));
        assert_eq!(tr.levels_gained(), 3);
        assert_eq!(tr.avg_secs_per_level(5), Some(420.0));
        assert_eq!(tr.avg_secs_per_level(1), Some(600.0));
        assert_eq!(tr.secs_at_current_level(None), Some(0));
        assert_eq!(tr.secs_at_current_level(Some(t("10:20:00"))), Some(240));

        // An area without a generation line has no level, so no note.
        tr.feed(&ev(g, "10:21:00", ": You have entered Lioneye's Watch."));
        assert_eq!((tr.area().unwrap().name.as_str(), tr.area_level()), ("Lioneye's Watch", None));
        assert!(tr.xp_note().is_none() && tr.xp_multiplier().is_none());
        tr.feed(&ev(g, "10:22:00", "Generating level 13 area \"1_1_9\" with seed 5"));
        tr.feed(&ev(g, "10:22:03", ": You have entered The Cavern of Wrath."));
        assert_eq!(tr.xp_note().as_deref(), Some("Area level 13, you are 4: 3% experience (area is 6 levels above your safe range)"));
        // Events of the other game are ignored.
        assert!(!tr.feed(&ev(Game::Poe2, "10:23:00", ": MyWitch (Witch) is now level 50")));
        assert_eq!((tr.level(), tr.game()), (Some(4), g));
    }

    #[test]
    fn deaths_before_the_first_level_up_count_once_the_character_is_known() {
        let g = Game::Poe2;
        let log = [
            ev(g, "10:00:00", "Generating level 4 area \"G1_4\" with seed 2913"),
            ev(g, "10:01:00", ": Me has been slain."),
            ev(g, "10:02:00", ": Friend has joined the area."),
            ev(g, "10:03:00", ": Friend has been slain."),
            ev(g, "10:04:00", ": Passer has been slain."),
            ev(g, "10:05:00", ": Me (Druid) is now level 5"),
            ev(g, "10:06:00", ": Me has been slain."),
        ];
        let mut tr = LevelTracker::new(g);
        let mut session = crate::session::SessionTracker::new(g);
        for (i, e) in log.iter().enumerate() {
            tr.feed(e);
            session.feed(e);
            if i < 5 {
                assert_eq!(tr.deaths(), 0, "a death alone proves nothing");
            }
        }
        assert_eq!(tr.deaths(), 2);
        assert_eq!(session.summary(None).deaths, tr.deaths(), "the Session tab shows both counts");
        // The same with the name configured, in whatever case it was typed.
        for name in ["Me", "me"] {
            let mut tr = LevelTracker::new(g);
            tr.set_character(Some(name.into()));
            log.iter().for_each(|e| _ = tr.feed(e));
            assert_eq!((tr.deaths(), tr.level(), tr.history().len()), (2, Some(5), 1), "{name}");
            let mut session = crate::session::SessionTracker::new(g);
            session.set_character(Some(name.into()));
            log.iter().for_each(|e| session.feed(e));
            assert_eq!((session.summary(None).deaths, session.level_history().len()), (2, 1), "{name}");
        }
        // Named only afterwards: the deaths seen so far are its own.
        let mut tr = LevelTracker::new(g);
        log[..5].iter().for_each(|e| _ = tr.feed(e));
        tr.set_character(Some("me".into()));
        assert_eq!(tr.deaths(), 1);
        // Back at character selection another character may follow.
        let mut tr = LevelTracker::new(g);
        log[..2].iter().for_each(|e| _ = tr.feed(e));
        tr.feed(&ev(g, "10:04:30", "Async connecting to fra.login.pathofexile.com:20481"));
        tr.feed(&log[5]);
        assert_eq!(tr.deaths(), 0);
    }

    #[test]
    fn time_with_the_client_closed_is_not_played_time() {
        let g = Game::Poe2;
        let mut tr = LevelTracker::new(g);
        tr.set_character(Some("Stormy".into()));
        tr.feed(&ev(g, "10:00:00", ": Stormy (Sorceress) is now level 10"));
        tr.feed(&ev(g, "10:05:00", ": Trade accepted."));
        // Two hours later the client is started again. Of the time it was closed, only the ten
        // minutes the live clock showed count.
        tr.feed(&ev(g, "12:05:00", "Async connecting to fra.login.pathofexile.com:20481"));
        assert!(tr.area().is_none());
        // With a named character the history survives the restart.
        assert_eq!(tr.level(), Some(10));
        tr.feed(&ev(g, "12:10:00", ": Stormy (Stormweaver) is now level 11"));
        assert_eq!(tr.secs_at_level(10), Some(300 + 600 + 300));
        assert_eq!(tr.character().unwrap().class, "Stormweaver");
        // Skipping a level (or a new character with the same name) is not timed.
        tr.feed(&ev(g, "12:20:00", ": Stormy (Stormweaver) is now level 13"));
        assert_eq!(tr.history().last().unwrap().secs_at_previous, None);
        assert_eq!(tr.avg_secs_per_level(10), Some(1200.0));
    }

    #[test]
    fn a_logout_counts_what_the_clock_showed_and_the_clock_holds_when_quiet() {
        let g = Game::Poe1;
        let mut tr = LevelTracker::new(g);
        tr.set_character(Some("MyWitch".into()));
        tr.feed(&ev(g, "10:00:00", ": MyWitch (Witch) is now level 2"));
        // Quiet for 25 minutes: the live clock stops at the stale limit and stays there.
        assert_eq!(tr.secs_at_current_level(Some(t("10:05:00"))), Some(300));
        assert_eq!(tr.secs_at_current_level(Some(t("10:25:00"))), Some(crate::session::DEFAULT_STALE_SECS));
        // Back at character select without an exit line: what the clock showed is kept, and
        // the five minutes after it.
        tr.feed(&ev(g, "10:25:00", "Async connecting to login.pathofexile.com:20481"));
        tr.feed(&ev(g, "10:30:00", ": MyWitch (Witch) is now level 3"));
        assert_eq!(tr.secs_at_level(2), Some(crate::session::DEFAULT_STALE_SECS + 300));
        // ...but not after a closed client.
        tr.feed(&ev(g, "10:31:00", "Closing game"));
        tr.feed(&ev(g, "10:40:00", "Async connecting to login.pathofexile.com:20481"));
        tr.feed(&ev(g, "10:41:00", ": MyWitch (Witch) is now level 4"));
        assert_eq!(tr.secs_at_level(3), Some(120));
    }

    #[test]
    fn follows_the_first_character_until_the_login_screen() {
        let g = Game::Poe1;
        let mut tr = LevelTracker::new(g);
        tr.feed(&ev(g, "10:00:00", ": Alpha (Marauder) is now level 5"));
        tr.feed(&ev(g, "10:01:00", ": Beta (Ranger) is now level 7"));
        assert_eq!(tr.character().unwrap().name, "Alpha");
        tr.feed(&ev(g, "11:00:00", "Async connecting to fra.login.pathofexile.com:20481"));
        assert!(tr.character().is_none() && tr.history().is_empty());
        tr.feed(&ev(g, "11:01:00", ": Beta (Ranger) is now level 8"));
        assert_eq!((tr.character().unwrap().name.as_str(), tr.levels_gained()), ("Beta", 1));
        // Naming another character starts over; naming the same one keeps the history.
        tr.set_character(Some("Beta".into()));
        assert_eq!(tr.level(), Some(8));
        tr.set_character(Some("Gamma".into()));
        assert!(tr.character().is_none());
        assert!(!tr.feed(&ev(g, "11:02:00", ": Beta (Ranger) is now level 9")));
        // A level known from elsewhere gives notes before the first level-up, untimed.
        tr.set_known_level("Gamma", "Witch", 30);
        assert_eq!((tr.level(), tr.levels_gained(), tr.secs_at_current_level(None)), (Some(30), 0, None));
        assert!(tr.feed(&ev(g, "11:10:00", ": Gamma (Witch) is now level 31")));
        assert_eq!(tr.history()[0].secs_at_previous, None);
    }

    #[test]
    fn stopwatch_accumulates_across_runs() {
        let clock = Arc::new(ManualClock::new());
        let mut w = Stopwatch::with_clock(clock.clone());
        assert_eq!((w.elapsed(), w.is_running()), (Duration::ZERO, false));
        clock.advance(Duration::from_secs(5));
        assert_eq!(w.elapsed(), Duration::ZERO);
        w.start();
        clock.advance(Duration::from_secs(10));
        w.start(); // no effect while running
        assert_eq!(w.elapsed(), Duration::from_secs(10));
        w.stop();
        clock.advance(Duration::from_secs(100));
        w.stop();
        assert_eq!(w.elapsed(), Duration::from_secs(10));
        assert!(w.toggle());
        clock.advance(Duration::from_millis(2500));
        assert_eq!(w.elapsed(), Duration::from_millis(12_500));
        assert!(format!("{w:?}").contains("running: true"));
        w.set_elapsed(Duration::from_secs(60));
        clock.advance(Duration::from_secs(1));
        assert_eq!(w.elapsed(), Duration::from_secs(61));
        w.reset();
        assert_eq!((w.elapsed(), w.is_running()), (Duration::ZERO, false));
        // The real clock works too.
        let mut real = Stopwatch::default();
        real.start();
        real.stop();
        assert!(real.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn countdown_runs_out_and_pauses() {
        let clock = Arc::new(ManualClock::new());
        let mut c = Countdown::with_clock(clock.clone(), Duration::from_secs(90));
        assert_eq!((c.remaining(), c.finished(), c.is_running()), (Duration::from_secs(90), false, false));
        c.start();
        clock.advance(Duration::from_secs(30));
        assert_eq!(c.remaining(), Duration::from_secs(60));
        assert!(close(f64::from(c.fraction()), 1.0 / 3.0, 1e-6));
        c.stop();
        clock.advance(Duration::from_secs(500));
        assert_eq!(c.remaining(), Duration::from_secs(60));
        c.start();
        clock.advance(Duration::from_secs(61));
        assert_eq!((c.remaining(), c.finished(), c.fraction()), (Duration::ZERO, true, 1.0));
        c.reset();
        assert_eq!((c.remaining(), c.finished()), (Duration::from_secs(90), false));
        c.start();
        c.set_duration(Duration::from_secs(10));
        assert_eq!((c.duration(), c.is_running(), c.remaining()), (Duration::from_secs(10), false, Duration::from_secs(10)));
        let zero = Countdown::new(Duration::ZERO);
        assert!(zero.finished() && zero.fraction() == 1.0);
        assert_eq!(format_duration(Duration::from_secs(123)), "2:03");
        assert_eq!(format_duration(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(format_duration(Duration::ZERO), "0:00");
    }

    fn enter(s: &mut Splits, time: &str, id: &str, name: &str) -> bool {
        let g = s.game();
        let reached = s.feed(&ev(g, time, &format!("Generating level 1 area \"{id}\" with seed 1")));
        assert!(!s.feed(&ev(g, time, &format!(": You have entered {name}."))));
        reached
    }

    #[test]
    fn splits_record_each_act_once_in_order() {
        let mut s = Splits::new(Game::Poe1);
        assert!(s.current_act().is_none() && s.total_secs(Some(t("10:00:00"))).is_none());
        assert!(enter(&mut s, "10:00:00", "1_1_1", "The Twilight Strand"));
        assert!(!enter(&mut s, "10:03:00", "1_1_town", "Lioneye's Watch"));
        assert!(enter(&mut s, "10:30:00", "1_2_1", "The Southern Forest"));
        // Back to the first town: nothing changes.
        assert!(!enter(&mut s, "10:40:00", "1_1_town", "Lioneye's Watch"));
        assert!(!enter(&mut s, "10:41:00", "HideoutCelestial", "Celestial Hideout"));
        assert!(enter(&mut s, "11:15:00", "1_3_1", "The City of Sarn"));
        assert_eq!(s.splits().iter().map(|x| x.act).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!((s.started(), s.current_act()), (Some(t("10:00:00")), Some(3)));
        assert_eq!((s.secs_to_act(1), s.secs_to_act(2), s.secs_to_act(3), s.secs_to_act(4)), (Some(0), Some(1800), Some(4500), None));
        assert_eq!((s.act_secs(1, None), s.act_secs(2, None), s.act_secs(3, None)), (Some(1800), Some(2700), None));
        assert_eq!(s.act_secs(3, Some(t("11:20:00"))), Some(300));
        assert_eq!(s.act_durations(None), vec![(1, 1800), (2, 2700)]);
        assert_eq!(s.total_secs(Some(t("11:20:00"))), Some(4800));
        assert_eq!(s.total_secs(None), None);
        // An area entered without a generation line cannot be placed.
        assert!(!s.feed(&ev(Game::Poe1, "11:21:00", ": You have entered Highgate.")));
        // The other game's events are ignored.
        assert!(!s.feed(&ev(Game::Poe2, "11:22:00", "Generating level 1 area \"1_4_1\" with seed 1")));
        assert!(!s.feed(&ev(Game::Poe2, "11:22:01", ": You have entered The Aqueduct.")));
        assert_eq!(s.current_act(), Some(3));
    }

    #[test]
    fn splits_finish_survive_serialisation_and_reset() {
        let mut s = Splits::new(Game::Poe1);
        s.start(t("09:55:00"));
        // A run picked up in the middle records the acts it sees.
        assert!(enter(&mut s, "10:00:00", "2_9_town", "Highgate"));
        assert!(enter(&mut s, "10:30:00", "2_10_town", "Oriath Docks"));
        assert_eq!(s.secs_to_act(9), Some(300));
        let json = serde_json::to_string(&s).unwrap();
        let mut back: Splits = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
        assert!(enter(&mut back, "11:00:00", "2_11_endgame_town", "Karui Shores"));
        assert_eq!(back.finished(), Some(t("11:00:00")));
        assert_eq!((back.act_secs(10, None), back.total_secs(None)), (Some(1800), Some(3900)));
        // Nothing is recorded after the end.
        assert!(!enter(&mut back, "11:05:00", "2_11_endgame_town", "Karui Shores"));
        assert!(!back.reach_act(11, t("11:06:00")));
        back.reset();
        assert!(back.splits().is_empty() && back.started().is_none() && back.finished().is_none());
        // The end without any act is not a finish.
        assert!(!enter(&mut back, "12:00:00", "2_11_endgame_town", "Karui Shores"));
    }

    fn ev_on(game: Game, date: &str, time: &str, payload: &str) -> LogEvent {
        parse_line(&format!("{date} {time} 1 abc [INFO Client 1] {payload}"), game).unwrap_or_else(|| panic!("unparsed: {payload}"))
    }

    #[test]
    fn splits_count_play_time_not_the_days_between_sittings() {
        let g = Game::Poe1;
        let area = |id: &str| format!("Generating level 1 area \"{id}\" with seed 1");
        let mut s = Splits::new(g);
        assert!(s.feed(&ev_on(g, "2026/02/01", "20:00:00", &area("1_1_1"))));
        s.feed(&ev_on(g, "2026/02/01", "20:40:00", ": You have entered Lioneye's Watch."));
        // Closed for the night; started again the next evening.
        s.feed(&ev_on(g, "2026/02/01", "21:00:00", "Closing game"));
        s.feed(&ev_on(g, "2026/02/02", "19:00:00", "Async connecting to login.pathofexile.com:20481"));
        assert!(s.feed(&ev_on(g, "2026/02/02", "19:10:00", &area("1_2_1"))));
        // Act 1 took the 70 minutes played, not a day.
        assert_eq!(s.act_secs(1, None), Some(70 * 60));
        // Away for two hours mid-act (no lines): only the ten minutes the live clock showed.
        s.feed(&ev_on(g, "2026/02/02", "19:20:00", ": You have entered The Southern Forest."));
        let shown = s.total_secs(Some(LogTime::parse("2026/02/02 21:19:00").unwrap()));
        assert!(s.feed(&ev_on(g, "2026/02/02", "21:20:00", &area("1_3_1"))));
        assert_eq!(s.total_secs(Some(LogTime::parse("2026/02/02 21:20:00").unwrap())), shown, "the line that ends the silence takes nothing back");
        assert_eq!(s.act_secs(2, None), Some(10 * 60 + 10 * 60));
        assert_eq!(s.total_secs(Some(LogTime::parse("2026/02/02 21:25:00").unwrap())), Some(70 * 60 + 20 * 60 + 5 * 60));
        // Walking back to the Twilight Strand from Lioneye's Watch is the same run.
        s.feed(&ev_on(g, "2026/02/02", "21:30:00", &area("1_1_town")));
        assert!(!s.feed(&ev_on(g, "2026/02/02", "21:31:00", &area("1_1_1"))));
        assert_eq!(s.splits().iter().map(|x| x.act).collect::<Vec<_>>(), vec![1, 2, 3]);
        // Nine months later a new character walks onto the Twilight Strand: a new run.
        s.feed(&ev_on(g, "2026/11/21", "17:58:00", "Async connecting to login.pathofexile.com:20481"));
        assert!(s.feed(&ev_on(g, "2026/11/21", "18:00:00", &area("1_1_1"))));
        assert_eq!(s.splits().iter().map(|x| x.act).collect::<Vec<_>>(), vec![1]);
        assert_eq!(s.started(), LogTime::parse("2026/11/21 18:00:00"));
        assert_eq!(s.total_secs(Some(LogTime::parse("2026/11/21 18:10:00").unwrap())), Some(600));
    }

    #[test]
    fn splits_keep_the_time_before_a_logout() {
        let g = Game::Poe1;
        let area = |id: &str| format!("Generating level 1 area \"{id}\" with seed 1");
        let mut s = Splits::new(g);
        assert!(s.feed(&ev_on(g, "2026/02/01", "20:00:00", &area("1_1_1"))));
        s.feed(&ev_on(g, "2026/02/01", "20:10:00", ": You have entered The Coast."));
        // Five quiet minutes, then character select: the five minutes were play.
        s.feed(&ev_on(g, "2026/02/01", "20:15:00", "Async connecting to login.pathofexile.com:20481"));
        assert_eq!(s.total_secs(Some(LogTime::parse("2026/02/01 20:15:00").unwrap())), Some(15 * 60));
        // The live clock holds at the stale limit rather than dropping back.
        let quiet = LogTime::parse("2026/02/01 20:45:00").unwrap();
        assert_eq!(s.total_secs(Some(quiet)), Some(15 * 60 + crate::session::DEFAULT_STALE_SECS));
    }

    #[test]
    fn runs_saved_by_the_wall_clock_are_recognised() {
        let mut s = Splits::new(Game::Poe1);
        s.reach_act(1, t("10:00:00"));
        assert!(!s.is_legacy());
        // What Sextant 0.1.0 saved: no play time anywhere.
        let mut value = serde_json::to_value(&s).unwrap();
        value["splits"][0].as_object_mut().unwrap().remove("played");
        for key in ["played", "last", "finished_played"] {
            value.as_object_mut().unwrap().remove(key);
        }
        let old: Splits = serde_json::from_value(value).unwrap();
        assert!(old.is_legacy());
    }

    #[test]
    fn an_area_acts_ahead_of_the_run_is_not_a_split() {
        // The log's last campaign area was in Act 3; months later the character, long past the
        // campaign, waypoints from its hideout to a later act's town.
        let mut s = Splits::new(Game::Poe2);
        assert!(enter(&mut s, "10:00:00", "G3_14", "Utzaal"));
        assert!(!enter(&mut s, "10:05:00", "HideoutShoreline", "Shoreline Hideout"));
        assert!(!enter(&mut s, "10:07:00", "G5_town", "Oriath"));
        assert_eq!(s.current_act(), Some(3));
        // The next act in order still counts.
        assert!(enter(&mut s, "10:30:00", "G4_town", "Kingsmarch"));
        assert!(enter(&mut s, "11:00:00", "G5_town", "Oriath"));
        assert_eq!(s.current_act(), Some(5));
        // PoE1 skips nothing either.
        let mut p1 = Splits::new(Game::Poe1);
        assert!(enter(&mut p1, "10:00:00", "1_2_1", "The Southern Forest"));
        assert!(!enter(&mut p1, "10:10:00", "2_8_town", "The Sarn Encampment"));
        assert_eq!(p1.current_act(), Some(2));
        // A run saved with such a skip is rebuilt from the log on the next start.
        let mut saved = Splits::new(Game::Poe2);
        saved.reach_act(3, t("10:00:00"));
        assert!(!saved.needs_rebuild());
        saved.reach_act(5, t("10:07:00"));
        assert!(saved.needs_rebuild());
    }

    #[test]
    fn another_characters_endgame_town_does_not_end_the_run() {
        let mut s = Splits::new(Game::Poe2);
        assert!(enter(&mut s, "10:00:00", "G1_1", "The Riverbank"));
        assert!(enter(&mut s, "11:00:00", "G2_1", "Vastiri Outskirts"));
        // The endgame character logs in for a moment.
        assert!(!enter(&mut s, "11:11:00", "G_Endgame_Town", "The Ziggurat Refuge"));
        assert_eq!(s.finished(), None);
        assert!(enter(&mut s, "12:00:00", "G3_1", "Sandswept Marsh"));
        assert_eq!(s.current_act(), Some(3));
    }

    #[test]
    fn the_clock_going_back_an_hour_loses_no_play() {
        let mut s = Splits::new(Game::Poe1);
        assert!(enter(&mut s, "01:00:00", "1_1_1", "The Twilight Strand"));
        for m in [10, 20, 30, 40, 50, 59] {
            enter(&mut s, &format!("01:{m:02}:00"), "1_1_2", "The Coast");
        }
        // Summer time ends: 02:00 becomes 01:00 again, and the run goes on for another hour.
        for m in [0, 10, 20, 30, 40, 50] {
            enter(&mut s, &format!("01:{m:02}:30"), "1_1_2", "The Coast");
        }
        assert!(enter(&mut s, "01:59:30", "1_2_1", "The Southern Forest"));
        assert_eq!(s.act_secs(1, None), Some(59 * 60 + 59 * 60), "only the jump back itself is lost");
    }

    #[test]
    fn splits_follow_the_poe2_acts_past_the_route() {
        let mut s = Splits::new(Game::Poe2);
        assert!(enter(&mut s, "10:00:00", "G1_1", "The Riverbank"));
        assert!(!enter(&mut s, "10:05:00", "G1_town", "Clearfell Encampment"));
        assert!(enter(&mut s, "11:00:00", "G2_1", "Vastiri Outskirts"));
        assert!(enter(&mut s, "12:00:00", "G3_1", "Sandswept Marsh"));
        assert!(enter(&mut s, "13:00:00", "G4_town", "Kingsmarch"));
        // Names the route does not have; the area ids say which act they are.
        assert!(enter(&mut s, "14:00:00", "G5_1", "Somewhere new"));
        assert_eq!(s.current_act(), Some(5));
        assert!(enter(&mut s, "14:30:00", "G6_1", "Somewhere newer"));
        assert_eq!(s.act_of_area("C_G2_1"), Some(2));
        assert_eq!(s.act_of_area("MapSomething"), None);
        assert!(enter(&mut s, "15:00:00", "G_Endgame_Town", "The Ziggurat Refuge"));
        assert_eq!(s.total_secs(None), Some(5 * 3600));
        assert_eq!(s.act_durations(None).len(), 6);
        // Manual splits work without the route.
        let mut manual = Splits::new(Game::Poe2);
        assert!(manual.reach_act(1, t("08:00:00")));
        assert!(!manual.reach_act(1, t("08:10:00")));
        assert!(manual.reach_act(2, t("08:30:00")));
        assert!(manual.finish(t("09:00:00")) && !manual.finish(t("09:10:00")));
        assert_eq!(manual.act_durations(None), vec![(1, 1800), (2, 1800)]);
    }
}
