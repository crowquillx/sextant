//! [`SessionTracker`]: play-session statistics derived from log events.

use crate::event::{EventKind, LogEvent, LogTime, ServerKind};
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;
use std::collections::{HashMap, HashSet};

/// Broad category of an area, guessed from its internal id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AreaKind {
    /// Towns and league hubs.
    Town,
    /// A hideout.
    Hideout,
    /// An endgame map.
    Map,
    /// A campaign (story) zone.
    Campaign,
    /// Anything else with a known id (labyrinth, heist, delve, trials, …).
    Other,
    /// No generation line was seen for the area.
    Unknown,
}

/// League hubs whose ids do not follow the `*_town` convention.
const TOWN_IDS: &[&str] = &["heisthub", "kalguuransettlersleague", "delve_main"];

/// Classifies an internal area id such as `MapWorldsBeach`, `HideoutCelestial`,
/// `1_1_town`, `2_6_4`, `G1_town` or `G2_3`.
pub fn classify_area(area_id: &str, game: Game) -> AreaKind {
    let id = area_id.to_ascii_lowercase();
    if id.contains("hideout") {
        return AreaKind::Hideout;
    }
    if id.ends_with("_town") || id.contains("_town_") || TOWN_IDS.contains(&id.as_str()) {
        return AreaKind::Town;
    }
    if id.starts_with("map") {
        return AreaKind::Map;
    }
    let b = id.as_bytes();
    let campaign = match game {
        // `{part}_{act}_{zone}`
        Game::Poe1 => b.len() >= 3 && b[0].is_ascii_digit() && b[1] == b'_' && b[2].is_ascii_digit(),
        // `G{act}_{zone}`, optionally prefixed (`C_G1_1` in the old Cruel difficulty) or `P{n}_…` interludes.
        Game::Poe2 => {
            let core = id.strip_prefix("c_").unwrap_or(&id).as_bytes();
            core.len() >= 2 && (core[0] == b'g' || core[0] == b'p') && core[1].is_ascii_digit()
        }
    };
    if campaign { AreaKind::Campaign } else { AreaKind::Other }
}

/// The area the player is in right now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentArea {
    /// Display name.
    pub name: String,
    /// Internal id from the generation line.
    pub area_id: Option<String>,
    /// Monster level.
    pub level: Option<u32>,
    /// Category.
    pub kind: AreaKind,
    /// When the area was entered.
    pub entered: LogTime,
    /// Seconds spent in it during this visit.
    pub secs: i64,
}

/// One map instance (re-entering the same instance continues the same run).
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
    /// Total seconds spent inside.
    pub secs: i64,
    /// Deaths inside.
    pub deaths: u32,
}

/// Snapshot of the session statistics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    /// First event of the session.
    pub started: Option<LogTime>,
    /// Seconds spent in areas (all kinds), excluding time the client was closed.
    pub duration_secs: i64,
    /// Current area, if known.
    pub current_area: Option<CurrentArea>,
    /// Seconds per area kind.
    pub secs_in_town: i64,
    /// Seconds in hideouts.
    pub secs_in_hideout: i64,
    /// Seconds in maps.
    pub secs_in_maps: i64,
    /// Seconds in campaign zones.
    pub secs_in_campaign: i64,
    /// Seconds in other/unknown areas.
    pub secs_elsewhere: i64,
    /// Distinct non-town, non-hideout instances entered.
    pub areas_entered: u32,
    /// Distinct map instances entered.
    pub maps_entered: u32,
    /// Average seconds per map instance.
    pub avg_map_secs: Option<f64>,
    /// Map instances per hour of session time.
    pub maps_per_hour: Option<f64>,
    /// Non-town instances per hour of session time.
    pub areas_per_hour: Option<f64>,
    /// Deaths.
    pub deaths: u32,
    /// Levels gained.
    pub levels_gained: u32,
    /// Latest known character level.
    pub character_level: Option<u32>,
    /// Seconds spent in AFK mode.
    pub afk_secs: i64,
    /// Whether AFK mode is currently on.
    pub afk: bool,
}

/// Pure state machine tracking areas, time and character progress. Feed it every [`LogEvent`].
#[derive(Clone, Debug)]
pub struct SessionTracker {
    game: Game,
    character: Option<String>,
    started: Option<LogTime>,
    last: Option<LogTime>,
    pending: Option<(u32, String, u64)>,
    current: Option<CurrentArea>,
    current_run: Option<usize>,
    secs: HashMap<AreaKind, i64>,
    seen: HashSet<(String, u64)>,
    runs: Vec<MapRun>,
    areas_entered: u32,
    deaths: u32,
    levels_gained: u32,
    level: Option<u32>,
    afk_since: Option<LogTime>,
    afk_secs: i64,
}

impl SessionTracker {
    /// New, empty session for a game.
    pub fn new(game: Game) -> Self {
        Self {
            game,
            character: None,
            started: None,
            last: None,
            pending: None,
            current: None,
            current_run: None,
            secs: HashMap::new(),
            seen: HashSet::new(),
            runs: Vec::new(),
            areas_entered: 0,
            deaths: 0,
            levels_gained: 0,
            level: None,
            afk_since: None,
            afk_secs: 0,
        }
    }

    /// Restricts death and level-up counting to this character (party members'
    /// messages are logged too). Without it every such message counts.
    pub fn set_character(&mut self, name: Option<String>) {
        self.character = name;
    }

    /// Map instances of this session, oldest first.
    pub fn map_runs(&self) -> &[MapRun] {
        &self.runs
    }

    /// The current area, with `secs` as of the last event.
    pub fn current_area(&self) -> Option<&CurrentArea> {
        self.current.as_ref()
    }

    fn is_me(&self, name: &str) -> bool {
        self.character.as_deref().is_none_or(|c| c == name)
    }

    /// Books the time since the current area's last checkpoint up to `until`.
    fn settle(&mut self, until: LogTime) {
        let Some(cur) = &mut self.current else { return };
        let checkpoint_secs = until.secs_since(cur.entered).max(0);
        let delta = checkpoint_secs - cur.secs;
        if delta <= 0 {
            return;
        }
        cur.secs = checkpoint_secs;
        *self.secs.entry(cur.kind).or_default() += delta;
        if let Some(i) = self.current_run {
            self.runs[i].secs += delta;
        }
    }

    /// Feeds one event.
    pub fn feed(&mut self, ev: &LogEvent) {
        if ev.game != self.game {
            return;
        }
        self.started.get_or_insert(ev.time);
        match &ev.kind {
            EventKind::Connecting { server: ServerKind::Login, .. } => {
                // Client (re)started: time since the last line was not play time.
                if let Some(last) = self.last {
                    self.settle(last);
                    if let Some(since) = self.afk_since.take() {
                        self.afk_secs += last.secs_since(since).max(0);
                    }
                }
                self.current = None;
                self.current_run = None;
                self.pending = None;
            }
            EventKind::AreaGenerated { level, area_id, seed } => {
                self.pending = Some((*level, area_id.clone(), *seed));
            }
            EventKind::AreaEntered { area } => {
                self.settle(ev.time);
                let pending = self.pending.take();
                let kind = pending.as_ref().map_or(AreaKind::Unknown, |(_, id, _)| classify_area(id, self.game));
                self.current_run = None;
                if let Some((level, id, seed)) = &pending {
                    let counts = !matches!(kind, AreaKind::Town | AreaKind::Hideout);
                    let first_visit = self.seen.insert((id.clone(), *seed));
                    if counts && first_visit {
                        self.areas_entered += 1;
                    }
                    if kind == AreaKind::Map {
                        let idx = match self.runs.iter().position(|r| &r.area_id == id && r.seed == *seed) {
                            Some(i) => i,
                            None => {
                                self.runs.push(MapRun {
                                    name: area.clone(),
                                    area_id: id.clone(),
                                    level: *level,
                                    seed: *seed,
                                    started: ev.time,
                                    secs: 0,
                                    deaths: 0,
                                });
                                self.runs.len() - 1
                            }
                        };
                        self.current_run = Some(idx);
                    }
                }
                self.current = Some(CurrentArea {
                    name: area.clone(),
                    area_id: pending.as_ref().map(|p| p.1.clone()),
                    level: pending.as_ref().map(|p| p.0),
                    kind,
                    entered: ev.time,
                    secs: 0,
                });
            }
            EventKind::Death { character } if self.is_me(character) => {
                self.deaths += 1;
                if let Some(i) = self.current_run {
                    self.runs[i].deaths += 1;
                }
            }
            EventKind::LevelUp { character, level, .. } if self.is_me(character) => {
                self.levels_gained += 1;
                self.level = Some(*level);
            }
            EventKind::AfkMode { on: true, .. } => {
                self.afk_since.get_or_insert(ev.time);
            }
            EventKind::AfkMode { on: false, .. } => {
                if let Some(since) = self.afk_since.take() {
                    self.afk_secs += ev.time.secs_since(since).max(0);
                }
            }
            _ => {}
        }
        self.settle(ev.time);
        self.last = Some(ev.time);
    }

    /// Statistics as of `now` (pass the current local time to include the time since
    /// the last log line; `None` uses the last event's time).
    pub fn summary(&self, now: Option<LogTime>) -> SessionSummary {
        let mut snapshot = self.clone();
        let now = now.or(self.last);
        if let Some(now) = now {
            snapshot.settle(now);
        }
        let get = |k: AreaKind| snapshot.secs.get(&k).copied().unwrap_or(0);
        let duration_secs: i64 = snapshot.secs.values().sum();
        let hours = duration_secs as f64 / 3600.0;
        let maps = snapshot.runs.len() as u32;
        let secs_in_maps = get(AreaKind::Map);
        let afk_open = match (snapshot.afk_since, now) {
            (Some(since), Some(now)) => now.secs_since(since).max(0),
            _ => 0,
        };
        SessionSummary {
            started: snapshot.started,
            duration_secs,
            current_area: snapshot.current.clone(),
            secs_in_town: get(AreaKind::Town),
            secs_in_hideout: get(AreaKind::Hideout),
            secs_in_maps,
            secs_in_campaign: get(AreaKind::Campaign),
            secs_elsewhere: get(AreaKind::Other) + get(AreaKind::Unknown),
            areas_entered: snapshot.areas_entered,
            maps_entered: maps,
            avg_map_secs: (maps > 0).then(|| secs_in_maps as f64 / f64::from(maps)),
            maps_per_hour: (maps > 0 && hours > 0.0).then(|| f64::from(maps) / hours),
            areas_per_hour: (snapshot.areas_entered > 0 && hours > 0.0).then(|| f64::from(snapshot.areas_entered) / hours),
            deaths: snapshot.deaths,
            levels_gained: snapshot.levels_gained,
            character_level: snapshot.level,
            afk_secs: snapshot.afk_secs + afk_open,
            afk: snapshot.afk_since.is_some(),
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
    fn classifies_area_ids() {
        use AreaKind::*;
        for (id, game, kind) in [
            ("MapWorldsBeach", Game::Poe1, Map),
            ("MapAtlasFortress", Game::Poe1, Map),
            ("HideoutCelestial", Game::Poe1, Hideout),
            ("1_1_town", Game::Poe1, Town),
            ("2_6_town", Game::Poe1, Town),
            ("2_11_endgame_town", Game::Poe1, Town),
            ("HeistHub", Game::Poe1, Town),
            ("KalguuranSettlersLeague", Game::Poe1, Town),
            ("1_1_2", Game::Poe1, Campaign),
            ("2_10_9", Game::Poe1, Campaign),
            ("Labyrinth_Airlock", Game::Poe1, Other),
            ("SanctumFoyer_1_1", Game::Poe1, Other),
            ("G1_town", Game::Poe2, Town),
            ("G1_1", Game::Poe2, Campaign),
            ("G3_12", Game::Poe2, Campaign),
            ("C_G2_town", Game::Poe2, Town),
            ("C_G2_3_1", Game::Poe2, Campaign),
            ("MapDecay", Game::Poe2, Map),
            ("HideoutFelled", Game::Poe2, Hideout),
            ("Sanctum_1_Foyer", Game::Poe2, Other),
        ] {
            assert_eq!(classify_area(id, game), kind, "{id}");
        }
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
        assert_eq!(s.secs_in_maps, 180 + 120 + 180);
        assert_eq!(s.secs_in_hideout, 120 + 60 + 60);
        assert_eq!(s.duration_secs, 720);
        assert_eq!(s.avg_map_secs, Some(240.0));
        assert_eq!(s.maps_per_hour, Some(10.0));
        assert_eq!(s.deaths, 1);
        assert_eq!(s.levels_gained, 1);
        assert_eq!(s.character_level, Some(91));
        assert_eq!(s.afk_secs, 90);
        assert!(!s.afk);
        let cur = s.current_area.clone().unwrap();
        assert_eq!((cur.name.as_str(), cur.kind, cur.level, cur.secs), ("Beach", AreaKind::Map, Some(83), 180));

        let runs = t.map_runs();
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].secs, runs[0].deaths, runs[0].seed), (300, 1, 111));
        assert_eq!(runs[1].secs, 180);

        // Asking with a later "now" extends the open area and nothing else.
        let later = t.summary(Some(LogTime::new(2024, 12, 7, 12, 13, 0)));
        assert_eq!(later.secs_in_maps, s.secs_in_maps + 60);
        assert_eq!(later.current_area.unwrap().secs, 240);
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
        assert_eq!(s.secs_in_hideout, 600 + 60);
        assert_eq!(s.afk_secs, 300);
        assert!(!s.afk);
    }

    #[test]
    fn ignores_events_of_the_other_game() {
        let mut t = SessionTracker::new(Game::Poe2);
        feed(&mut t, "10:00:00", ": You have entered The Coast.");
        assert_eq!(t.summary(None), SessionSummary::default());
    }
}
