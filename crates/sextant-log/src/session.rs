//! [`SessionTracker`]: play-session statistics derived from log events.
//!
//! Area changes are committed on the language-independent `Generating level …` line (see
//! [`crate::area`]). Play time is *active* time: AFK periods, the time the client was
//! closed and long silent gaps are kept out of it.

pub use crate::area::{AreaKind, classify_area};
use crate::area::{AreaTracker, AreaUpdate};
use crate::character::{CharacterIdentity, KnownCharacter};
use crate::event::{EventKind, LogEvent, LogTime, ServerKind};
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::collections::{BTreeMap, HashSet};

/// The area the player is in right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentArea {
    /// Display name (as the client logged it, else the English name of the id).
    pub name: String,
    /// Internal id from the generation line.
    pub area_id: Option<String>,
    /// Monster level.
    pub level: Option<u32>,
    /// Category.
    pub kind: AreaKind,
    /// When the area was entered.
    pub entered: LogTime,
    /// Active seconds spent in it during this visit (AFK time excluded).
    pub secs: i64,
    /// Instance seed.
    #[serde(default)]
    pub seed: Option<u64>,
    /// Seconds of this visit spent in AFK mode.
    #[serde(default)]
    pub afk_secs: i64,
}

/// One map instance (re-entering the same instance continues the same run, and Vaal side
/// areas entered from it belong to it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapRun {
    /// Display name.
    pub name: String,
    /// Internal id.
    pub area_id: String,
    /// Monster level.
    pub level: u32,
    /// Instance seed.
    pub seed: u64,
    /// When the map was first entered.
    pub started: LogTime,
    /// Total active seconds spent inside, side areas included.
    pub secs: i64,
    /// Deaths of the player's character inside.
    pub deaths: u32,
    /// Map tier derived from the monster level (PoE1: level − 67, PoE2: level − 64), when
    /// that is at least 1.
    #[serde(default)]
    pub tier: Option<u32>,
    /// How many times the instance was entered (1 + portals taken back in).
    #[serde(default)]
    pub entries: u32,
    /// Vaal side areas entered from this map.
    #[serde(default)]
    pub side_areas: u32,
    /// Seconds of `secs` spent in those side areas.
    #[serde(default)]
    pub side_secs: i64,
    /// Last time the player was seen inside.
    #[serde(default)]
    pub last_seen: Option<LogTime>,
    /// NPCs and bosses that spoke inside (league mechanics announce themselves this way:
    /// `Einhar, Beastmaster`, `Alva, Master Explorer`, `Strange Voice`, …), in order of
    /// first appearance.
    #[serde(default)]
    pub speakers: Vec<String>,
    /// Monsters killed inside, from two `/kills` replies (one before, one after), when both
    /// were seen.
    #[serde(default)]
    pub kills: Option<u64>,
    /// The map has a discoverable hideout.
    #[serde(default)]
    pub hideout_discoverable: bool,
}

/// A level-up of the player's character during the session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLevel {
    /// Character name.
    pub character: String,
    /// Class or ascendancy.
    pub class: String,
    /// Level reached.
    pub level: u32,
    /// When.
    pub time: LogTime,
    /// Area id it happened in.
    pub area_id: Option<String>,
}

/// Snapshot of the session statistics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    /// First event of the session.
    pub started: Option<LogTime>,
    /// Active seconds spent in areas (all kinds): AFK time, time with the client closed and
    /// silent gaps longer than the idle limit are not in it.
    pub duration_secs: i64,
    /// Current area, if known.
    pub current_area: Option<CurrentArea>,
    /// Seconds per area kind.
    pub secs_in_town: i64,
    /// Seconds in hideouts.
    pub secs_in_hideout: i64,
    /// Seconds in maps (Vaal side areas not included).
    pub secs_in_maps: i64,
    /// Seconds in campaign zones.
    pub secs_in_campaign: i64,
    /// Seconds in other/unknown areas (everything not listed separately).
    pub secs_elsewhere: i64,
    /// Distinct non-town, non-hideout instances entered.
    pub areas_entered: u32,
    /// Distinct map instances entered (Vaal side areas are not maps).
    pub maps_entered: u32,
    /// Average seconds per map instance, side areas included.
    pub avg_map_secs: Option<f64>,
    /// Map instances per hour of session time.
    pub maps_per_hour: Option<f64>,
    /// Non-town instances per hour of session time.
    pub areas_per_hour: Option<f64>,
    /// Deaths of the player's character.
    pub deaths: u32,
    /// Levels gained by the player's character.
    pub levels_gained: u32,
    /// Latest known character level.
    pub character_level: Option<u32>,
    /// Seconds spent in AFK mode (not part of `duration_secs`).
    pub afk_secs: i64,
    /// Whether AFK mode is currently on.
    pub afk: bool,
    /// Seconds in Vaal side areas.
    #[serde(default)]
    pub secs_in_side_areas: i64,
    /// Seconds in other endgame content: Labyrinth, Heist, Delve, Sanctum, boss arenas and
    /// league instances.
    #[serde(default)]
    pub secs_in_endgame_content: i64,
    /// Seconds for every area kind that has any, largest first.
    #[serde(default)]
    pub secs_by_kind: Vec<(AreaKind, i64)>,
    /// `duration_secs + afk_secs`.
    #[serde(default)]
    pub wall_secs: i64,
    /// The player's character, as far as known.
    #[serde(default)]
    pub character: Option<KnownCharacter>,
    /// Deaths of other players (party members) seen in the log.
    #[serde(default)]
    pub party_deaths: u32,
    /// Total play time of the character from the last `/played` reply.
    #[serde(default)]
    pub played_secs: Option<u64>,
    /// Total deaths of the character from the last `/deaths` reply.
    #[serde(default)]
    pub total_deaths: Option<u32>,
    /// Total kills of the character from the last `/kills` reply.
    #[serde(default)]
    pub total_kills: Option<u64>,
    /// Monsters left in the area from the last `/remaining` reply there (`true`: "more than").
    #[serde(default)]
    pub monsters_remaining: Option<(u32, bool)>,
    /// The client is closed (an exit line was the last thing logged) or nothing was logged
    /// for longer than the stale limit, so the clock is not running.
    #[serde(default)]
    pub paused: bool,
    /// Seconds since the last log event at the time of the snapshot.
    #[serde(default)]
    pub secs_since_last_event: Option<i64>,
    /// Seconds of the silence since the clock last moved that the totals count as play in the
    /// current area: all of it while short, then no more than the stale limit. Add it to a
    /// [`MapRun`]'s `secs` for the running map's time.
    #[serde(default)]
    pub live_secs: i64,
}

/// Which part of a list of events a session is rebuilt from ([`SessionTracker::replay`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayScope {
    /// Every event.
    All,
    /// Events after the last login-server connection (the current client run).
    SinceLastLogin,
    /// Events of the calendar day of the given time (the log's local time).
    Day(LogTime),
    /// Events after the last silent gap of at least this many seconds ("this sitting").
    AfterGap(i64),
}

impl ReplayScope {
    /// Index of the first event in scope.
    pub fn start_index(self, events: &[LogEvent]) -> usize {
        match self {
            ReplayScope::All => 0,
            ReplayScope::SinceLastLogin => {
                // A login is two or three lines (`Async connecting`, `Connected to`); start at the first.
                let mut i = match events.iter().rposition(|e| matches!(e.kind, EventKind::Connecting { server: ServerKind::Login, .. })) {
                    Some(i) => i,
                    None => return 0,
                };
                while i > 0 && matches!(events[i - 1].kind, EventKind::Connecting { server: ServerKind::Login, .. }) {
                    i -= 1;
                }
                i
            }
            ReplayScope::Day(day) => events.iter().position(|e| (e.time.year, e.time.month, e.time.day) == (day.year, day.month, day.day)).unwrap_or(events.len()),
            ReplayScope::AfterGap(secs) => (1..events.len()).rev().find(|&i| events[i].time.secs_since(events[i - 1].time) >= secs).unwrap_or(0),
        }
    }
}

/// Silent gaps between two log events longer than this are not counted as play.
pub const DEFAULT_IDLE_GAP_SECS: i64 = 3600;
/// [`SessionTracker::summary`] stops extending the open area after this long without events.
pub const DEFAULT_STALE_SECS: i64 = 600;

/// The part of `delta` seconds of silence that counts as play. When a log line ends it, all of
/// it up to `idle` and none of a longer one (a new sitting). When nothing confirms the player
/// was there (`held`: the live clock, a pause, a resume), no more than `stale`: the live clock
/// stops there, and what it showed is what a pause or a resume keeps, so it never goes back.
pub(crate) fn countable_gap(delta: i64, stale: i64, idle: i64, held: bool) -> i64 {
    if delta <= 0 {
        0
    } else if held {
        delta.min(stale)
    } else if delta > idle {
        0
    } else {
        delta
    }
}

/// Pure state machine tracking areas, time and character progress. Feed it every
/// [`LogEvent`]. Serialisable, so a session survives a restart; [`SessionTracker::replay`]
/// rebuilds one from the log instead.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionTracker {
    game: Game,
    identity: CharacterIdentity,
    started: Option<LogTime>,
    last: Option<LogTime>,
    /// Up to when time has been booked; `None` while the client is closed.
    clock: Option<LogTime>,
    areas: AreaTracker,
    current: Option<CurrentArea>,
    current_run: Option<usize>,
    /// The run a side area belongs to, kept while the player is away from the map itself.
    parent_run: Option<usize>,
    secs: BTreeMap<AreaKind, i64>,
    seen: HashSet<(String, u64)>,
    runs: Vec<MapRun>,
    areas_entered: u32,
    deaths: u32,
    party_deaths: u32,
    levels: Vec<SessionLevel>,
    level: Option<u32>,
    afk: bool,
    afk_secs: i64,
    idle_gap_secs: i64,
    stale_secs: i64,
    played_secs: Option<u64>,
    total_deaths: Option<u32>,
    total_kills: Option<u64>,
    /// `/kills` total seen first while in the current run.
    run_kills_base: Option<(usize, u64)>,
    monsters_remaining: Option<(u32, bool)>,
    exited: bool,
}

impl SessionTracker {
    /// New, empty session for a game.
    pub fn new(game: Game) -> Self {
        Self {
            game,
            identity: CharacterIdentity::new(),
            started: None,
            last: None,
            clock: None,
            areas: AreaTracker::new(game),
            current: None,
            current_run: None,
            parent_run: None,
            secs: BTreeMap::new(),
            seen: HashSet::new(),
            runs: Vec::new(),
            areas_entered: 0,
            deaths: 0,
            party_deaths: 0,
            levels: Vec::new(),
            level: None,
            afk: false,
            afk_secs: 0,
            idle_gap_secs: DEFAULT_IDLE_GAP_SECS,
            stale_secs: DEFAULT_STALE_SECS,
            played_secs: None,
            total_deaths: None,
            total_kills: None,
            run_kills_base: None,
            monsters_remaining: None,
            exited: false,
        }
    }

    /// Builds a session by feeding the events in `scope` (see [`ReplayScope`]). The
    /// configuration of `self` (game, character, limits) is kept; its statistics are replaced.
    pub fn replay(&mut self, events: &[LogEvent], scope: ReplayScope) {
        let mut fresh = Self::new(self.game);
        fresh.identity.set_character(self.identity.configured().map(str::to_string));
        fresh.idle_gap_secs = self.idle_gap_secs;
        fresh.stale_secs = self.stale_secs;
        for ev in &events[scope.start_index(events).min(events.len())..] {
            fresh.feed(ev);
        }
        *self = fresh;
    }

    /// Starts an empty session: the statistics go, the configuration and what is known about
    /// the character stay.
    pub fn new_session(&mut self) {
        let mut fresh = Self::new(self.game);
        fresh.identity = self.identity.clone();
        fresh.idle_gap_secs = self.idle_gap_secs;
        fresh.stale_secs = self.stale_secs;
        *self = fresh;
    }

    /// Game of the session.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Names the player's character, so that party members' deaths and level-ups are not
    /// counted. Without it the character is worked out from the log
    /// (see [`CharacterIdentity`]).
    pub fn set_character(&mut self, name: Option<String>) {
        self.identity.set_character(name);
    }

    /// The player's character as far as known (configured or worked out).
    pub fn character(&self) -> Option<&KnownCharacter> {
        self.identity.character()
    }

    /// Whether `name` has been seen joining or leaving the area since the last login: a party
    /// member or a visitor, not the player.
    pub fn is_other(&self, name: &str) -> bool {
        self.identity.others().any(|o| o == name)
    }

    /// Silent gaps between two events longer than this are not play time
    /// (default [`DEFAULT_IDLE_GAP_SECS`]; `i64::MAX` counts everything).
    pub fn set_idle_gap_secs(&mut self, secs: i64) {
        self.idle_gap_secs = secs.max(1);
    }

    /// How long after the last event [`SessionTracker::summary`] keeps the clock running
    /// (default [`DEFAULT_STALE_SECS`]).
    pub fn set_stale_secs(&mut self, secs: i64) {
        self.stale_secs = secs.max(0);
    }

    /// Stops the clock at `at`: the game window is gone or the game was closed without
    /// writing an exit line. The next event starts it again. Of the silence before `at`, no
    /// more is counted than the live clock showed.
    pub fn pause(&mut self, at: LogTime) {
        self.advance_by(at, true);
        self.clock = None;
        self.exited = true;
    }

    /// Starts the clock again at `at` (the player said they are back), counting of the silence
    /// before it only what the live clock showed, and nothing of a pause.
    pub fn resume(&mut self, at: LogTime) {
        self.advance_by(at, true);
        self.clock = Some(at);
        self.last = Some(at);
        self.exited = false;
    }

    /// Map instances of this session, oldest first.
    pub fn map_runs(&self) -> &[MapRun] {
        &self.runs
    }

    /// Index in [`SessionTracker::map_runs`] of the run the clock counts for now: the map the
    /// character is in, or the one a side area was entered from.
    pub fn current_run_index(&self) -> Option<usize> {
        self.current_run.filter(|i| *i < self.runs.len())
    }

    /// Level-ups of the player's character during the session, oldest first.
    pub fn level_history(&self) -> &[SessionLevel] {
        &self.levels
    }

    /// The current area, with `secs` as of the last event.
    pub fn current_area(&self) -> Option<&CurrentArea> {
        self.current.as_ref()
    }

    /// Time of the last event fed.
    pub fn last_event(&self) -> Option<LogTime> {
        self.last
    }

    /// Books the time since the last checkpoint up to `until`, as a log line there confirms it.
    fn advance(&mut self, until: LogTime) {
        self.advance_by(until, false);
    }

    /// Books the time since the last checkpoint up to `until`; `held`: nothing at `until`
    /// says the player was there ([`countable_gap`]).
    fn advance_by(&mut self, until: LogTime, held: bool) {
        let Some(from) = self.clock else { return };
        let gap = until.secs_since(from);
        if gap <= 0 {
            return;
        }
        self.clock = Some(until);
        let delta = countable_gap(gap, self.stale_secs, self.idle_gap_secs, held);
        let Some(cur) = &mut self.current else { return };
        if self.afk {
            self.afk_secs += delta;
            cur.afk_secs += delta;
            return;
        }
        cur.secs += delta;
        *self.secs.entry(cur.kind).or_default() += delta;
        if let Some(i) = self.current_run {
            let run = &mut self.runs[i];
            run.secs += delta;
            run.last_seen = Some(until);
            if cur.kind == AreaKind::SideArea {
                run.side_secs += delta;
            }
        }
    }

    fn enter_area(&mut self, time: LogTime) {
        let Some(visit) = self.areas.current().cloned() else { return };
        let kind = visit.kind;
        let was_run = self.current_run.or(self.parent_run);
        self.current_run = None;
        self.monsters_remaining = None;
        if let (Some(id), Some(seed)) = (&visit.area_id, visit.seed) {
            let first_visit = self.seen.insert((id.to_ascii_lowercase(), seed));
            if kind.is_combat() && first_visit {
                self.areas_entered += 1;
            }
            match kind {
                AreaKind::Map => {
                    let idx = match self.runs.iter().position(|r| r.area_id.eq_ignore_ascii_case(id) && r.seed == seed) {
                        Some(i) => i,
                        None => {
                            let level = visit.level.unwrap_or(0);
                            let base = match self.game {
                                Game::Poe1 => 67,
                                Game::Poe2 => 64,
                            };
                            self.runs.push(MapRun {
                                name: visit.name.clone(),
                                area_id: id.clone(),
                                level,
                                seed,
                                started: time,
                                secs: 0,
                                deaths: 0,
                                tier: level.checked_sub(base).filter(|t| *t >= 1),
                                entries: 0,
                                side_areas: 0,
                                side_secs: 0,
                                last_seen: Some(time),
                                speakers: Vec::new(),
                                kills: None,
                                hideout_discoverable: false,
                            });
                            self.runs.len() - 1
                        }
                    };
                    self.runs[idx].entries += 1;
                    self.current_run = Some(idx);
                    self.parent_run = Some(idx);
                }
                // A Vaal side area belongs to the map it was entered from.
                AreaKind::SideArea => {
                    if let Some(i) = was_run {
                        if first_visit {
                            self.runs[i].side_areas += 1;
                        }
                        self.current_run = Some(i);
                        self.parent_run = Some(i);
                    }
                }
                // Selling in the hideout keeps the run open for the way back through the portal.
                AreaKind::Hideout | AreaKind::Town => {}
                _ => self.parent_run = None,
            }
        } else {
            self.parent_run = None;
        }
        // The kill count taken in a map stays valid in the hideout it was left for.
        if self.run_kills_base.is_some_and(|(i, _)| Some(i) != self.current_run.or(self.parent_run)) {
            self.run_kills_base = None;
        }
        self.current = Some(CurrentArea { name: visit.name, area_id: visit.area_id, level: visit.level, kind, entered: time, secs: 0, seed: visit.seed, afk_secs: 0 });
    }

    /// Feeds one event.
    pub fn feed(&mut self, ev: &LogEvent) {
        if ev.game != self.game {
            return;
        }
        self.started.get_or_insert(ev.time);
        let login = matches!(ev.kind, EventKind::Connecting { server: ServerKind::Login, .. });
        if login {
            // Back at character select, or the client (re)started. Without an exit line before
            // it, a logout moments later had the character in its area until now: counted as
            // the live clock showed it. A start hours later follows a client closed unseen.
            if self.clock.is_some_and(|c| ev.time.secs_since(c) <= self.idle_gap_secs) {
                self.advance_by(ev.time, true);
            }
            self.clock = None;
            self.afk = false;
            // Another character may be played next: a guessed one's level goes with the guess.
            if self.identity.configured().is_none() {
                self.level = None;
            }
        } else {
            self.advance(ev.time);
        }
        self.exited = false;
        let about_me = self.identity.feed(ev);
        match self.areas.feed(ev) {
            AreaUpdate::Entered => self.enter_area(ev.time),
            AreaUpdate::Named => {
                if let (Some(cur), Some(visit)) = (&mut self.current, self.areas.current()) {
                    cur.name = visit.name.clone();
                    if let Some(i) = self.current_run
                        && cur.kind == AreaKind::Map
                        && self.runs[i].entries == 1
                    {
                        self.runs[i].name = visit.name.clone();
                    }
                }
            }
            AreaUpdate::Left => {
                self.current = None;
                self.current_run = None;
                self.parent_run = None;
            }
            AreaUpdate::None => {}
        }
        match &ev.kind {
            EventKind::Death { .. } | EventKind::Suicide { .. } => {
                if about_me {
                    self.deaths += 1;
                    if let Some(i) = self.current_run {
                        self.runs[i].deaths += 1;
                    }
                } else {
                    self.party_deaths += 1;
                }
            }
            EventKind::LevelUp { character, class, level } if about_me => {
                self.level = Some(*level);
                self.levels.push(SessionLevel {
                    character: character.clone(),
                    class: class.clone(),
                    level: *level,
                    time: ev.time,
                    area_id: self.current.as_ref().and_then(|c| c.area_id.clone()),
                });
            }
            EventKind::Whois { level, .. } if about_me => self.level = Some(*level),
            EventKind::AfkMode { on, .. } => self.afk = *on,
            EventKind::PlayedTime { secs } => self.played_secs = Some(*secs),
            EventKind::DeathCount { deaths } => self.total_deaths = Some(*deaths),
            EventKind::MonstersRemaining { count, more_than } => self.monsters_remaining = Some((*count, *more_than)),
            EventKind::KillCount { kills } => {
                self.total_kills = Some(*kills);
                if let Some(i) = self.current_run {
                    match self.run_kills_base {
                        Some((run, base)) if run == i => self.runs[i].kills = Some(kills.saturating_sub(base)),
                        _ => self.run_kills_base = Some((i, *kills)),
                    }
                } else if let Some((run, base)) = self.run_kills_base.take() {
                    // Asked again back in the hideout: the difference is the map's kills.
                    self.runs[run].kills = Some(kills.saturating_sub(base));
                }
            }
            EventKind::NpcDialogue { speaker, .. } => {
                if let Some(i) = self.current_run
                    && !self.runs[i].speakers.iter().any(|s| s == speaker)
                {
                    self.runs[i].speakers.push(speaker.clone());
                }
            }
            EventKind::HideoutDiscoverable => {
                if let Some(i) = self.current_run {
                    self.runs[i].hideout_discoverable = true;
                }
            }
            EventKind::ClientExit => {
                self.afk = false;
                self.exited = true;
            }
            _ => {}
        }
        self.clock = if matches!(ev.kind, EventKind::ClientExit) { None } else { Some(ev.time) };
        self.last = Some(ev.time);
    }

    /// Statistics as of `now` (pass the current local time to include the time since the
    /// last log line; `None` uses the last event's time). When the last event is older than
    /// the stale limit, or the client was closed, the clock stays at the last event.
    pub fn summary(&self, now: Option<LogTime>) -> SessionSummary {
        let mut snapshot = self.clone();
        let since_last = match (now, self.last) {
            (Some(now), Some(last)) => Some(now.secs_since(last).max(0)),
            _ => None,
        };
        let stale = since_last.is_some_and(|s| s > self.stale_secs);
        // Silence beyond the stale limit holds the clock there rather than taking it back.
        let live_secs = match (now, self.clock) {
            (Some(now), Some(clock)) if self.current.is_some() && !self.afk => countable_gap(now.secs_since(clock), self.stale_secs, self.idle_gap_secs, true),
            _ => 0,
        };
        if let Some(now) = now {
            snapshot.advance_by(now, true);
        }
        let get = |k: AreaKind| snapshot.secs.get(&k).copied().unwrap_or(0);
        let duration_secs: i64 = snapshot.secs.values().sum();
        let hours = duration_secs as f64 / 3600.0;
        let maps = snapshot.runs.len() as u32;
        let secs_in_maps = get(AreaKind::Map);
        let run_secs: i64 = snapshot.runs.iter().map(|r| r.secs).sum();
        let endgame = [AreaKind::Labyrinth, AreaKind::Heist, AreaKind::Delve, AreaKind::Sanctum, AreaKind::Boss, AreaKind::League].into_iter().map(get).sum();
        let mut secs_by_kind: Vec<(AreaKind, i64)> = snapshot.secs.iter().map(|(k, v)| (*k, *v)).filter(|(_, v)| *v > 0).collect();
        secs_by_kind.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        SessionSummary {
            started: snapshot.started,
            duration_secs,
            current_area: snapshot.current.clone(),
            secs_in_town: get(AreaKind::Town),
            secs_in_hideout: get(AreaKind::Hideout),
            secs_in_maps,
            secs_in_campaign: get(AreaKind::Campaign),
            secs_elsewhere: get(AreaKind::Other) + get(AreaKind::Unknown) + get(AreaKind::Pvp),
            areas_entered: snapshot.areas_entered,
            maps_entered: maps,
            avg_map_secs: (maps > 0).then(|| run_secs as f64 / f64::from(maps)),
            maps_per_hour: (maps > 0 && hours > 0.0).then(|| f64::from(maps) / hours),
            areas_per_hour: (snapshot.areas_entered > 0 && hours > 0.0).then(|| f64::from(snapshot.areas_entered) / hours),
            deaths: snapshot.deaths,
            levels_gained: snapshot.levels.len() as u32,
            character_level: snapshot.level.or_else(|| snapshot.identity.character().and_then(|c| c.level)),
            afk_secs: snapshot.afk_secs,
            afk: snapshot.afk,
            secs_in_side_areas: get(AreaKind::SideArea),
            secs_in_endgame_content: endgame,
            secs_by_kind,
            wall_secs: duration_secs + snapshot.afk_secs,
            character: snapshot.identity.character().cloned(),
            party_deaths: snapshot.party_deaths,
            played_secs: snapshot.played_secs,
            total_deaths: snapshot.total_deaths,
            total_kills: snapshot.total_kills,
            monsters_remaining: snapshot.monsters_remaining,
            paused: snapshot.exited || stale || (snapshot.clock.is_none() && snapshot.last.is_some()),
            secs_since_last_event: since_last,
            live_secs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::parse_line;

    fn feed(t: &mut SessionTracker, clock: &str, payload: &str) {
        let line = format!("2024/12/07 {clock} 1 cff945b9 [INFO Client 1] {payload}");
        t.feed(&parse_line(&line, Game::Poe1).unwrap_or_else(|| panic!("unparsed: {payload}")));
    }

    fn enter(t: &mut SessionTracker, clock: &str, level: u32, id: &str, seed: u64, name: &str) {
        feed(t, clock, &format!("Generating level {level} area \"{id}\" with seed {seed}"));
        feed(t, clock, &format!(": You have entered {name}."));
    }

    #[test]
    fn mapping_session_statistics() {
        let mut t = SessionTracker::new(Game::Poe1);
        t.set_character(Some("MyWitch".into()));
        enter(&mut t, "12:00:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        enter(&mut t, "12:02:00", 83, "MapWorldsBeach", 111, "Beach");
        feed(&mut t, "12:04:00", ": MyWitch has been slain.");
        feed(&mut t, "12:04:10", ": PartyDude has been slain."); // not us
        // Back to the hideout to sell, then into the same map instance again.
        enter(&mut t, "12:05:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        enter(&mut t, "12:06:00", 83, "MapWorldsBeach", 111, "Beach");
        feed(&mut t, "12:07:30", ": MyWitch (Elementalist) is now level 91");
        feed(&mut t, "12:07:40", ": PartyDude (Juggernaut) is now level 70");
        enter(&mut t, "12:08:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        // A different instance of the same map is a new run.
        enter(&mut t, "12:09:00", 83, "MapWorldsBeach", 222, "Beach");
        feed(&mut t, "12:10:00", ": AFK mode is now ON. Autoreply \"This player is AFK.\"");
        feed(&mut t, "12:11:30", ": AFK mode is now OFF.");
        feed(&mut t, "12:12:00", ": Trade accepted.");

        let s = t.summary(None);
        assert_eq!(s.started, Some(LogTime::new(2024, 12, 7, 12, 0, 0)));
        assert_eq!(s.maps_entered, 2);
        assert_eq!(s.areas_entered, 2);
        // The 90 seconds of AFK in the second map are not play time.
        assert_eq!(s.secs_in_maps, 180 + 120 + 90);
        assert_eq!(s.secs_in_hideout, 120 + 60 + 60);
        assert_eq!(s.duration_secs, 630);
        assert_eq!(s.wall_secs, 720);
        assert_eq!(s.avg_map_secs, Some(195.0));
        assert_eq!(s.maps_per_hour, Some(2.0 / (630.0 / 3600.0)));
        assert_eq!(s.party_deaths, 1);
        assert_eq!(s.secs_by_kind, vec![(AreaKind::Map, 390), (AreaKind::Hideout, 240)]);
        assert_eq!(s.deaths, 1);
        assert_eq!(s.levels_gained, 1);
        assert_eq!(s.character_level, Some(91));
        assert_eq!(s.afk_secs, 90);
        assert!(!s.afk);
        let cur = s.current_area.clone().unwrap();
        assert_eq!((cur.name.as_str(), cur.kind, cur.level, cur.secs), ("Beach", AreaKind::Map, Some(83), 90));
        assert_eq!(cur.afk_secs, 90);

        let runs = t.map_runs();
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].secs, runs[0].deaths, runs[0].seed, runs[0].entries, runs[0].tier), (300, 1, 111, 2, Some(16)));
        assert_eq!(runs[1].secs, 90);
        assert_eq!(t.level_history().len(), 1);
        assert_eq!(t.level_history()[0].area_id.as_deref(), Some("MapWorldsBeach"));

        // Asking with a later "now" extends the open area and nothing else.
        let later = t.summary(Some(LogTime::new(2024, 12, 7, 12, 13, 0)));
        assert_eq!(later.secs_in_maps, s.secs_in_maps + 60);
        assert_eq!(later.current_area.unwrap().secs, 150);
        assert_eq!(t.summary(None), s, "summary must not mutate the tracker");
    }

    #[test]
    fn campaign_towns_and_unknown_areas() {
        let mut t = SessionTracker::new(Game::Poe1);
        enter(&mut t, "10:00:00", 1, "1_1_1", 5, "The Twilight Strand");
        enter(&mut t, "10:03:00", 1, "1_1_town", 1, "Lioneye's Watch");
        enter(&mut t, "10:04:00", 2, "1_1_2", 6, "The Coast");
        // No generation line (e.g. tailer started mid-way): kind is unknown.
        feed(&mut t, "10:06:00", ": You have entered The Mud Flats.");
        feed(&mut t, "10:07:00", ": Somebody has joined the area.");
        let s = t.summary(None);
        assert_eq!(s.secs_in_campaign, 180 + 120);
        assert_eq!(s.secs_in_town, 60);
        assert_eq!(s.secs_elsewhere, 60);
        assert_eq!(s.areas_entered, 2);
        assert_eq!(s.maps_entered, 0);
        assert_eq!(s.avg_map_secs, None);
        assert_eq!(s.current_area.unwrap().kind, AreaKind::Unknown);
        // Without a configured character every death counts.
        feed(&mut t, "10:07:30", ": Anyone has been slain.");
        assert_eq!(t.summary(None).deaths, 1);
    }

    #[test]
    fn client_restart_does_not_count_offline_time() {
        let mut t = SessionTracker::new(Game::Poe1);
        enter(&mut t, "10:00:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        feed(&mut t, "10:05:00", ": AFK mode is now ON. Autoreply \"x\"");
        feed(&mut t, "10:10:00", "#Someone: last line before closing the game");
        feed(&mut t, "18:00:00", "Async connecting to fra.login.pathofexile.com:20481");
        enter(&mut t, "18:01:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        feed(&mut t, "18:02:00", ": Trade cancelled.");
        let s = t.summary(None);
        // 5 minutes played, 5 minutes AFK, nothing while the client was closed.
        assert_eq!(s.secs_in_hideout, 300 + 60);
        assert_eq!(s.afk_secs, 300);
        assert!(!s.afk);
    }

    #[test]
    fn the_running_map_is_the_one_entered_again_and_its_clock_holds_when_quiet() {
        let mut t = SessionTracker::new(Game::Poe1);
        enter(&mut t, "10:00:00", 83, "MapWorldsBeach", 111, "Beach");
        enter(&mut t, "10:02:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        enter(&mut t, "10:03:00", 83, "MapWorldsMesa", 222, "Mesa");
        enter(&mut t, "10:04:00", 60, "HideoutCelestial", 1, "Celestial Hideout");
        assert_eq!(t.current_run_index(), None, "the hideout is not a map");
        // Back through an older portal: the clock counts for the first run, not the newest.
        enter(&mut t, "10:05:00", 83, "MapWorldsBeach", 111, "Beach");
        assert_eq!(t.current_run_index(), Some(0));
        let at = |h, m| Some(LogTime::new(2024, 12, 7, h, m, 0));
        assert_eq!(t.summary(at(10, 6)).live_secs, 60);
        // Quiet for half an hour: the live clock stops at the stale limit and stays there.
        let quiet = t.summary(at(10, 35));
        assert_eq!((quiet.live_secs, quiet.paused), (DEFAULT_STALE_SECS, true));
        assert_eq!(quiet.secs_in_maps, 120 + 60 + DEFAULT_STALE_SECS);
        t.pause(LogTime::new(2024, 12, 7, 10, 35, 0));
        assert_eq!(t.summary(at(10, 50)).live_secs, 0);
        assert_eq!(t.map_runs()[0].secs, 120 + DEFAULT_STALE_SECS, "a pause keeps what the clock showed");
    }

    #[test]
    fn a_guessed_characters_level_goes_at_character_select() {
        let mut t = SessionTracker::new(Game::Poe1);
        feed(&mut t, "10:00:00", ": Alt (Witch) is now level 12");
        assert_eq!(t.summary(None).character_level, Some(12));
        feed(&mut t, "10:05:00", "Async connecting to fra.login.pathofexile.com:20481");
        assert_eq!(t.summary(None).character_level, None, "the next character may be another");
        let mut pinned = SessionTracker::new(Game::Poe1);
        pinned.set_character(Some("Main".into()));
        feed(&mut pinned, "10:00:00", ": Main (Witch) is now level 90");
        feed(&mut pinned, "10:05:00", "Async connecting to fra.login.pathofexile.com:20481");
        assert_eq!(pinned.summary(None).character_level, Some(90));
    }

    #[test]
    fn ignores_events_of_the_other_game() {
        let mut t = SessionTracker::new(Game::Poe2);
        feed(&mut t, "10:00:00", ": You have entered The Coast.");
        assert_eq!(t.summary(None), SessionSummary::default());
    }
}
