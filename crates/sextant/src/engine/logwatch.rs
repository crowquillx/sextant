//! Everything that follows the game's `Client.txt`: finding the log, tailing it, rebuilding the
//! trackers at start-up, keeping them across restarts, and working out which character is being
//! played.
//!
//! The pure part ([`Trackers`], [`Book`], [`start_up`]) has no engine in it and is what the tests
//! run against the log fixtures; the `impl Engine` half wires it to the tailer threads, the
//! status list and the views.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sextant_core::Game;
use sextant_log::{
    AreaKind, CampaignProgress, CompletedTrade, EventKind, GuideStore, LevelTracker, LocationSource, LogEvent, LogLocation, LogTailer, LogTime, ReplayScope, ServerKind, SessionTracker, Splits,
    StartAt, TailMessage, TailReader, TailStatus, TailerOptions, TradeChange, TradeTracker,
};

use super::Engine;
use crate::bus::Msg;
use crate::config::Config;
use crate::ui::model::Tone;

/// How much of an existing log is read back at start-up: many hours of play.
pub const BACKLOG_BYTES: u64 = 4 << 20;
/// Lines kept in the session log view.
const FEED_MAX: usize = 400;
/// The log is looked for again this often, so a game installed or started later is picked up and
/// the install being played wins over one that was played last week.
const LOCATE_EVERY: Duration = Duration::from_secs(30);
/// Tracker state is written at most this often while it changes.
const SAVE_EVERY: Duration = Duration::from_secs(20);
/// A log nobody wrote to for this long is reported as quiet.
const QUIET_AFTER: Duration = Duration::from_secs(300);
/// The raw tail is checked for an unsupported client language this often.
const LANGUAGE_SCAN_EVERY: Duration = Duration::from_secs(600);
/// Requests restored at start-up that are older than this and whose partner is not here are
/// dropped, unless the auto-dismiss setting asks for longer.
const STALE_REQUEST_SECS: i64 = 30 * 60;

// ------------------------------------------------------------------------------------------
// Time
// ------------------------------------------------------------------------------------------

/// `t` moved by `secs` (log timestamps are civil local time without a zone).
pub fn log_time_plus(t: LogTime, secs: i64) -> LogTime {
    let total = t.unix_secs() + secs;
    let days = total.div_euclid(86_400);
    let rem = total.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    LogTime::new(year.clamp(0, 9999) as u16, month as u8, day as u8, (rem / 3600) as u8, (rem % 3600 / 60) as u8, (rem % 60) as u8)
}

/// `14:02`, the clock part of a log timestamp.
pub fn clock(t: LogTime) -> String {
    format!("{:02}:{:02}", t.hour, t.minute)
}

/// `Dec 7 14:02`.
pub fn day_clock(t: LogTime) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {} {}", MONTHS[usize::from(t.month.clamp(1, 12)) - 1], t.day, clock(t))
}

// ------------------------------------------------------------------------------------------
// Bookkeeping beside the library's trackers
// ------------------------------------------------------------------------------------------

/// A character named by the log, offered in settings as "this is me".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenCharacter {
    pub name: String,
    pub class: Option<String>,
    pub level: Option<u32>,
    pub league: Option<String>,
    pub last: LogTime,
    /// Seen joining or leaving the area: those lines are only written about other players.
    pub other: bool,
    /// Seen levelling up or dying (as opposed to only being asked about with `/whois`).
    pub played: bool,
}

impl SeenCharacter {
    /// `level 92 Deadeye · Standard`.
    pub fn detail(&self) -> String {
        let mut parts = Vec::new();
        match (self.level, &self.class) {
            (Some(l), Some(c)) => parts.push(format!("level {l} {c}")),
            (Some(l), None) => parts.push(format!("level {l}")),
            (None, Some(c)) => parts.push(c.clone()),
            (None, None) => {}
        }
        if let Some(l) = &self.league {
            parts.push(l.clone());
        }
        parts.join(" · ")
    }
}

/// One line of the session log view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedLine {
    pub time: LogTime,
    pub text: String,
    /// 0 neutral, 1 good, 2 warning, 3 bad, 4 info, 5 accent.
    pub tone: u8,
    /// The line announces an area; its text is replaced when the client names the area.
    #[serde(default)]
    pub area: bool,
}

impl FeedLine {
    pub fn tone(&self) -> Tone {
        match self.tone {
            1 => Tone::Good,
            2 => Tone::Warn,
            3 => Tone::Bad,
            4 => Tone::Info,
            5 => Tone::Accent,
            _ => Tone::Neutral,
        }
    }
}

/// Session facts the library's trackers do not count.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extras {
    pub passives_allocated: u32,
    pub passives_refunded: u32,
    /// Passive points received (Path of Exile 2 announces them).
    pub points: u32,
    pub weapon_points: u32,
    /// Age of the character from the last `/age` reply, in seconds.
    pub character_age: Option<u64>,
    /// Times the client connected to the login server.
    pub logins: u32,
    pub trades_cancelled: u32,
    /// The last `/whois` reply about somebody else: who, and what it said.
    pub last_whois: Option<(String, String)>,
}

/// What the app itself remembers about a game's log, next to the library's trackers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    /// Timestamp of the newest event applied and how many events with that timestamp were:
    /// where to continue from after a restart.
    pub marker: Option<(LogTime, u32)>,
    pub chars: Vec<SeenCharacter>,
    /// Hideouts entered: area id, display name, visits.
    pub hideouts: Vec<(String, String, u32)>,
    pub feed: VecDeque<FeedLine>,
    /// Chat, whispers and instance-server connections as the log has them. Kept apart from
    /// `feed` so a busy global chat cannot push the session's own events out of it; the log
    /// view shows them on request.
    #[serde(default)]
    pub chatter: VecDeque<FeedLine>,
    pub extras: Extras,
    /// The character whose guide position is loaded; empty while it has no name yet.
    #[serde(default)]
    pub guide_character: String,
    /// The guide was started over for a character that has not been named yet.
    #[serde(default)]
    pub guide_fresh: bool,
    /// The session clock was stopped by hand and stays stopped until it is resumed or the
    /// game is started again.
    #[serde(default)]
    pub paused: bool,
    /// Speakers already listed for the current area.
    #[serde(skip)]
    speakers: Vec<String>,
    /// Sessions that ended, oldest first, for the Session tab's "Earlier sessions".
    #[serde(default)]
    pub earlier: Vec<PastSession>,
}

/// A session that ended, as "Earlier sessions" lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastSession {
    /// When it started; also what tells a session rebuilt from the log again from a new one.
    pub started: LogTime,
    /// The session on one line ([`super::session::summary_line`]).
    pub line: String,
}

/// Earlier sessions kept per game.
pub const EARLIER_SESSIONS: usize = 30;
/// A session with less play than this (Sextant started and closed again, say) is not kept.
const KEEP_SESSION_SECS: i64 = 5 * 60;

fn area_key(s: &SessionTracker) -> Option<(Option<String>, Option<u64>, LogTime)> {
    s.current_area().map(|a| (a.area_id.clone(), a.seed, a.entered))
}

fn area_line(s: &SessionTracker) -> Option<String> {
    let a = s.current_area()?;
    let mut text = format!("Entered {}", a.name);
    if a.kind != AreaKind::Unknown {
        text.push_str(&format!(" · {}", a.kind.label()));
    }
    if let Some(l) = a.level.filter(|l| *l > 0) {
        text.push_str(&format!(" · level {l}"));
    }
    Some(text)
}

/// `1 hour 11 minutes`, for the replies to `/played` and `/age`.
pub fn long_span(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    let unit = |n: u64, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if d > 0 {
        parts.push(unit(d, "day"));
    }
    if h > 0 {
        parts.push(unit(h, "hour"));
    }
    if d == 0 && (m > 0 || h == 0) {
        parts.push(unit(m, "minute"));
    }
    parts.join(" ")
}

impl Book {
    fn push(&mut self, time: LogTime, text: impl Into<String>, tone: u8) {
        self.feed.push_back(FeedLine { time, text: text.into(), tone, area: false });
        while self.feed.len() > FEED_MAX {
            self.feed.pop_front();
        }
    }

    fn push_chatter(&mut self, time: LogTime, text: String, tone: u8) {
        self.chatter.push_back(FeedLine { time, text, tone, area: false });
        while self.chatter.len() > FEED_MAX {
            self.chatter.pop_front();
        }
    }

    /// The session log with the chat and server lines put back in, oldest first.
    pub fn feed_with_chatter(&self) -> Vec<&FeedLine> {
        let mut all: Vec<&FeedLine> = Vec::with_capacity(self.feed.len() + self.chatter.len());
        let (mut a, mut b) = (self.feed.iter().peekable(), self.chatter.iter().peekable());
        loop {
            match (a.peek(), b.peek()) {
                // At the same second the event comes first: a whisper's card line follows it.
                (Some(x), Some(y)) if x.time <= y.time => all.extend(a.next()),
                (_, Some(_)) => all.extend(b.next()),
                (Some(_), None) => all.extend(a.next()),
                (None, None) => break,
            }
        }
        all
    }

    /// A line the engine adds itself (a trade outcome, a rotation of the log).
    pub fn say(&mut self, time: LogTime, text: impl Into<String>, tone: Tone) {
        let tone = match tone {
            Tone::Neutral => 0,
            Tone::Good => 1,
            Tone::Warn => 2,
            Tone::Bad => 3,
            Tone::Info => 4,
            Tone::Accent => 5,
        };
        self.push(time, text, tone);
    }

    fn seen(&mut self, name: &str, time: LogTime) -> &mut SeenCharacter {
        let i = match self.chars.iter().position(|c| c.name == name) {
            Some(i) => i,
            None => {
                self.chars.push(SeenCharacter { name: name.to_owned(), class: None, level: None, league: None, last: time, other: false, played: false });
                self.chars.len() - 1
            }
        };
        let c = &mut self.chars[i];
        c.last = time;
        c
    }

    /// Characters that can be the player's own, most recently seen first.
    pub fn candidates(&self) -> Vec<&SeenCharacter> {
        let mut out: Vec<&SeenCharacter> = self.chars.iter().filter(|c| !c.other && c.played).collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.last));
        out
    }

    /// Keeps `session`, which is about to end, among the earlier sessions: as it stood at
    /// `now`, or at its last line. A session already kept (rebuilt from the log again after a
    /// restart) replaces its copy rather than being listed twice.
    pub fn keep_session(&mut self, session: &SessionTracker, now: Option<LogTime>) {
        let sum = session.summary(now);
        let Some(started) = sum.started.filter(|_| sum.duration_secs >= KEEP_SESSION_SECS) else { return };
        self.earlier.retain(|p| p.started != started);
        self.earlier.push(PastSession { started, line: super::session::summary_line(&sum) });
        self.earlier.sort_by_key(|p| p.started);
        let excess = self.earlier.len().saturating_sub(EARLIER_SESSIONS);
        self.earlier.drain(..excess);
    }

    /// Starts the session log and its counters over.
    pub fn reset_session(&mut self) {
        self.feed.clear();
        self.chatter.clear();
        self.extras = Extras::default();
        self.speakers.clear();
    }

    fn advance_marker(&mut self, time: LogTime) {
        self.marker = Some(match self.marker {
            Some((t, n)) if t == time => (t, n + 1),
            _ => (time, 1),
        });
    }

    /// Records what `ev` means for the views. `session` has already been fed the event;
    /// `area_before` is its area before that.
    fn note(&mut self, ev: &LogEvent, session: &SessionTracker, area_before: Option<(Option<String>, Option<u64>, LogTime)>) {
        self.advance_marker(ev.time);
        let own = |name: &str| session.character().is_some_and(|c| c.name == name);
        let entered = area_key(session) != area_before && session.current_area().is_some();
        if entered {
            self.speakers.clear();
            if let Some(a) = session.current_area()
                && a.kind == AreaKind::Hideout
                && let Some(id) = &a.area_id
            {
                match self.hideouts.iter_mut().find(|(known, _, _)| known.eq_ignore_ascii_case(id)) {
                    Some(h) => {
                        h.1 = a.name.clone();
                        h.2 += 1;
                    }
                    None => self.hideouts.push((id.clone(), a.name.clone(), 1)),
                }
            }
            if let Some(text) = area_line(session) {
                self.feed.push_back(FeedLine { time: ev.time, text, tone: 0, area: true });
                while self.feed.len() > FEED_MAX {
                    self.feed.pop_front();
                }
            }
        }
        match &ev.kind {
            EventKind::AreaEntered { .. } | EventKind::SceneSource { .. } => {
                // The client named the area that was announced by id a moment ago.
                if !entered
                    && let Some(text) = area_line(session)
                    && let Some(last) = self.feed.back_mut().filter(|l| l.area)
                {
                    last.text = text;
                    if let Some(a) = session.current_area()
                        && let Some(id) = &a.area_id
                        && let Some(h) = self.hideouts.iter_mut().find(|(known, _, _)| known.eq_ignore_ascii_case(id))
                    {
                        h.1 = a.name.clone();
                    }
                }
            }
            EventKind::PlayerJoined { player } | EventKind::PlayerLeft { player } => {
                if !session.character().is_some_and(|c| c.configured && &c.name == player)
                    && let Some(c) = self.chars.iter_mut().find(|c| &c.name == player)
                {
                    c.other = true;
                }
            }
            EventKind::LevelUp { character, class, level } => {
                let c = self.seen(character, ev.time);
                c.class = Some(class.clone());
                c.level = Some(*level);
                c.played = true;
                // A party member who joined before it was listed is still not the player.
                c.other |= session.is_other(character);
                if own(character) {
                    self.push(ev.time, format!("{character} is now level {level} ({class})"), 1);
                } else {
                    self.push(ev.time, format!("{character} ({class}) reached level {level}"), 0);
                }
            }
            EventKind::Death { character } | EventKind::Suicide { character } => {
                let c = self.seen(character, ev.time);
                c.played = true;
                c.other |= session.is_other(character);
                let how = if matches!(ev.kind, EventKind::Suicide { .. }) { " (by their own hand)" } else { "" };
                if own(character) {
                    self.push(ev.time, format!("{character} died{how}"), 3);
                } else {
                    self.push(ev.time, format!("{character} died{how} · not your character"), 0);
                }
            }
            EventKind::Whois { character, level, class, league, area } => {
                let c = self.seen(character, ev.time);
                c.class = Some(class.clone());
                c.level = Some(*level);
                c.league = Some(league.clone());
                let mut text = format!("{character}: level {level} {class}, {league} league");
                if let Some(a) = area {
                    text.push_str(&format!(", in {a}"));
                }
                if !own(character) {
                    self.extras.last_whois = Some((character.clone(), text.clone()));
                }
                self.push(ev.time, text, 4);
            }
            EventKind::PlayedTime { secs } => self.push(ev.time, format!("Played for {}", long_span(*secs)), 4),
            EventKind::CharacterAge { secs } => {
                self.extras.character_age = Some(*secs);
                self.push(ev.time, format!("Character created {} ago", long_span(*secs)), 4);
            }
            EventKind::DeathCount { deaths } => self.push(ev.time, format!("{deaths} {} in total", if *deaths == 1 { "death" } else { "deaths" }), 4),
            EventKind::KillCount { kills } => self.push(ev.time, format!("{kills} {} killed in total", if *kills == 1 { "monster" } else { "monsters" }), 4),
            EventKind::MonstersRemaining { count, more_than } => {
                self.push(ev.time, super::session::monsters_text(*count, *more_than), 4)
            }
            EventKind::NpcDialogue { speaker, text } => {
                // Once per speaker and area: bosses talk all through a fight.
                if !self.speakers.iter().any(|s| s == speaker) {
                    self.speakers.push(speaker.clone());
                    let short: String = text.chars().take(90).collect();
                    self.push(ev.time, format!("{speaker}: {short}{}", if text.chars().count() > 90 { "…" } else { "" }), 5);
                }
            }
            EventKind::PassiveAllocated { name, id, allocated } => {
                let shown = if name.trim().is_empty() { id } else { name };
                if *allocated {
                    self.extras.passives_allocated += 1;
                    self.push(ev.time, format!("Passive allocated: {shown}"), 0);
                } else {
                    self.extras.passives_refunded += 1;
                    self.push(ev.time, format!("Passive refunded: {shown}"), 0);
                }
            }
            EventKind::PassivePointsReceived { count, weapon_set } => {
                if *weapon_set {
                    self.extras.weapon_points += count;
                } else {
                    self.extras.points += count;
                }
                self.push(ev.time, format!("Received {count} {}passive point{}", if *weapon_set { "weapon set " } else { "" }, if *count == 1 { "" } else { "s" }), 1);
            }
            EventKind::HideoutDiscoverable => self.push(ev.time, "This map has a hideout to discover", 5),
            EventKind::ClientExit => self.push(ev.time, "The game was closed", 0),
            EventKind::Connecting { server: ServerKind::Login, .. } => {
                // A login is two or three lines; one entry is enough.
                if !self.feed.back().is_some_and(|l| l.text == "Connected to the login server" && ev.time.secs_since(l.time) < 30) {
                    self.extras.logins += 1;
                    self.push(ev.time, "Connected to the login server", 0);
                }
            }
            EventKind::AfkMode { on, .. } => self.push(ev.time, if *on { "AFK mode on" } else { "AFK mode off" }, if *on { 2 } else { 0 }),
            EventKind::DndMode { on, .. } => self.push(ev.time, if *on { "Do Not Disturb on: whispers are not delivered" } else { "Do Not Disturb off" }, if *on { 2 } else { 0 }),
            EventKind::TradeAccepted => self.push(ev.time, "Trade accepted", 1),
            EventKind::TradeCancelled => {
                self.extras.trades_cancelled += 1;
                self.push(ev.time, "Trade cancelled", 0);
            }
            EventKind::Chat { channel, player, guild, text } => {
                let channel = match channel {
                    sextant_log::ChatChannel::Global => "#",
                    sextant_log::ChatChannel::Trade => "$",
                    sextant_log::ChatChannel::Party => "%",
                    sextant_log::ChatChannel::Guild => "&",
                    sextant_log::ChatChannel::Local => "",
                };
                let guild = guild.as_deref().map(|g| format!("<{g}> ")).unwrap_or_default();
                self.push_chatter(ev.time, format!("{channel}{guild}{player}: {text}"), 0);
            }
            EventKind::WhisperFrom { player, guild, text } => {
                let guild = guild.as_deref().map(|g| format!("<{g}> ")).unwrap_or_default();
                self.push_chatter(ev.time, format!("From {guild}{player}: {text}"), 4);
            }
            EventKind::WhisperTo { player, text } => self.push_chatter(ev.time, format!("To {player}: {text}"), 0),
            EventKind::Connecting { server: ServerKind::Instance, address } => self.push_chatter(ev.time, format!("Connecting to instance server {address}"), 0),
            _ => {}
        }
    }
}

// ------------------------------------------------------------------------------------------
// The trackers of one game, fed together
// ------------------------------------------------------------------------------------------

/// Everything one game's log drives.
pub struct Trackers<'a> {
    pub session: &'a mut SessionTracker,
    pub level: &'a mut LevelTracker,
    pub splits: &'a mut Splits,
    pub campaign: &'a mut CampaignProgress,
    pub trades: &'a mut TradeTracker,
    pub book: &'a mut Book,
}

/// What one event changed.
#[derive(Debug, Default)]
pub struct Fed {
    /// The guide moved.
    pub stepped: bool,
    /// A new act was reached or the campaign finished.
    pub split: bool,
    /// The tracked character levelled up.
    pub levelled: bool,
    pub changes: Vec<TradeChange>,
}

/// A login this long after the last line starts a new session: the player sat down again.
pub const NEW_SESSION_AFTER_SECS: i64 = 6 * 3600;

/// Whether a session last written to at `last` is over by `now` (a login or Sextant's start).
pub fn session_is_over(last: Option<LogTime>, now: LogTime) -> bool {
    last.is_some_and(|last| now.secs_since(last) > NEW_SESSION_AFTER_SECS)
}

impl Trackers<'_> {
    pub fn feed(&mut self, ev: &LogEvent) -> Fed {
        let login = matches!(ev.kind, EventKind::Connecting { server: ServerKind::Login, .. });
        if login && ev.game == self.session.game() && session_is_over(self.session.last_event(), ev.time) {
            self.book.keep_session(self.session, Some(ev.time));
            self.session.new_session();
            self.book.reset_session();
        }
        let before = area_key(self.session);
        self.session.feed(ev);
        if matches!(ev.kind, EventKind::Connecting { server: ServerKind::Login, .. }) {
            self.book.paused = false;
        } else if self.book.paused {
            // The library restarts a stopped clock with the next line; a pause asked for by
            // hand holds.
            self.session.pause(ev.time);
        }
        let levelled = self.level.feed(ev);
        let split = self.splits.feed(ev);
        let stepped = self.campaign.feed(ev);
        let changes = self.trades.feed_all(ev);
        self.book.note(ev, self.session, before);
        Fed { stepped, split, levelled, changes }
    }
}

/// How the trackers were brought up to date at start-up.
#[derive(Debug, PartialEq)]
pub enum StartUp {
    /// The saved state was continued with this many events written since it was saved.
    Continued(usize),
    /// There was no usable saved state: everything was rebuilt from the tail of the log.
    Replayed(usize),
}

/// A copy of `tracker` whose history is `history`. The history lives in its own file (it is
/// what `sextant history` prints), so the tracker is saved without it and gets it back here.
pub fn tracker_with_history(tracker: &TradeTracker, history: &[CompletedTrade]) -> Option<TradeTracker> {
    let mut value = serde_json::to_value(tracker).ok()?;
    value.as_object_mut()?.insert("history".into(), serde_json::to_value(history).ok()?);
    serde_json::from_value(value).ok()
}

fn same_trade(a: &CompletedTrade, b: &CompletedTrade) -> bool {
    a.time == b.time && a.player == b.player && a.item == b.item && a.direction == b.direction
}

/// Brings the trackers up to date from `events`, the tail of the log read at start-up.
///
/// With `restored` state whose marker lies inside `events`, only what was written after the
/// marker is fed: the result is the same as if Sextant had been running all along. Otherwise
/// the session is rebuilt from the last login, the level history, splits and guide from the
/// whole tail, and the trade requests from the last login (trades completed in the tail are
/// added to the history unless it already has them).
/// `stale` says the log has not been written to for [`NEW_SESSION_AFTER_SECS`]: the game is
/// closed and its last session is over, so none is rebuilt or continued from it (the
/// character, levels, splits and guide still are).
pub fn start_up(t: &mut Trackers<'_>, events: &[LogEvent], restored: bool, stale: bool) -> (StartUp, Vec<TradeChange>) {
    let (how, changes) = catch_up(t, events, restored, stale);
    if stale {
        t.book.keep_session(t.session, None);
        t.session.new_session();
        t.book.reset_session();
    }
    (how, changes)
}

/// Where the events after a saved marker start: just past the `count`th event of the run of
/// events at `mark`. Found by position, not by comparing times, because the log's clock goes
/// back an hour when summer time ends: what follows the marker can be earlier than it, and what
/// came before it later. Of several runs at that second, the last. `None` when the events do not
/// hold the marker whole (the tail starts inside its run, or the log is another one).
fn resume_index(events: &[LogEvent], mark: LogTime, count: u32) -> Option<usize> {
    let last = events.iter().rposition(|e| e.time == mark)?;
    let first = events[..last].iter().rposition(|e| e.time != mark).map_or(0, |i| i + 1);
    if first == 0 {
        return None;
    }
    let from = first + count as usize;
    (from <= last + 1).then_some(from)
}

fn catch_up(t: &mut Trackers<'_>, events: &[LogEvent], restored: bool, stale: bool) -> (StartUp, Vec<TradeChange>) {
    // Act times saved by 0.1.0 ran on the wall clock, and 0.1.1 could record an act it never
    // reached in order: rebuild those from the log.
    if t.splits.needs_rebuild() {
        t.splits.replay(events);
    }
    if restored
        && let Some((mark, count)) = t.book.marker
        && let Some(from) = resume_index(events, mark, count)
    {
        let mut changes = Vec::new();
        for ev in &events[from..] {
            changes.extend(t.feed(ev).changes);
        }
        return (StartUp::Continued(events.len() - from), changes);
    }
    // An old log's last login was another day: its trade requests are long gone.
    let since_login = if stale { events.len() } else { ReplayScope::SinceLastLogin.start_index(events).min(events.len()) };
    // The saved session is replaced by the one rebuilt from the log; one that began before it,
    // or when the log holds nothing (it was deleted), is over and goes among the earlier sessions.
    let saved_session = t.session.clone();
    t.session.replay(events, ReplayScope::SinceLastLogin);
    if let Some(saved) = saved_session.summary(None).started
        && t.session.summary(None).started.is_none_or(|rebuilt| saved < rebuilt)
    {
        t.book.keep_session(&saved_session, None);
    }
    t.level.replay(events);
    t.splits.replay(events);
    // The guide is one character's: an earlier login in the tail may have been another one.
    t.campaign.replay(&events[ReplayScope::SinceLastLogin.start_index(events).min(events.len())..]);
    // The app's own notes: characters and hideouts from the whole tail, the session log from
    // the last login on, using scratch trackers so nothing is counted twice.
    let guide = (std::mem::take(&mut t.book.guide_character), t.book.guide_fresh);
    let earlier = std::mem::take(&mut t.book.earlier);
    *t.book = Book { guide_character: guide.0, guide_fresh: guide.1, earlier, ..Book::default() };
    let game = t.session.game();
    let mut scratch_session = SessionTracker::new(game);
    scratch_session.set_character(t.session.character().filter(|c| c.configured).map(|c| c.name.clone()));
    let mut scratch_trades = TradeTracker::new();
    scratch_trades.set_ignored(t.trades.ignored().to_vec());
    // (The home hideout and the auto-dismiss switch are applied by the engine afterwards.)
    for (i, ev) in events.iter().enumerate() {
        if i == since_login {
            scratch_session = SessionTracker::new(game);
            scratch_session.set_character(t.session.character().filter(|c| c.configured).map(|c| c.name.clone()));
            t.book.reset_session();
        }
        let before = area_key(&scratch_session);
        scratch_session.feed(ev);
        t.book.note(ev, &scratch_session, before);
        if i >= since_login {
            scratch_trades.feed_all(ev);
        }
    }
    let mut history: Vec<CompletedTrade> = t.trades.history().to_vec();
    for done in scratch_trades.history() {
        if !history.iter().any(|h| same_trade(h, done)) {
            history.push(done.clone());
        }
    }
    history.sort_by_key(|h| h.time);
    let merged = tracker_with_history(&scratch_trades, &history).unwrap_or_else(|| TradeTracker::with_history(history));
    *t.trades = merged;
    (StartUp::Replayed(events.len()), Vec::new())
}

// ------------------------------------------------------------------------------------------
// The state file
// ------------------------------------------------------------------------------------------

/// What is written to `log-state-<game>.json`.
#[derive(Default, Serialize, Deserialize)]
pub struct Saved {
    /// The log the state was built from; state of another file is not continued.
    pub path: Option<PathBuf>,
    pub session: Option<SessionTracker>,
    pub level: Option<LevelTracker>,
    pub splits: Option<Splits>,
    /// The trade tracker without its history (open requests, AFK/DND, hideout visits).
    pub trades: Option<serde_json::Value>,
    #[serde(default)]
    pub book: Book,
}

impl Saved {
    pub fn of(path: Option<&Path>, session: &SessionTracker, level: &LevelTracker, splits: &Splits, trades: &TradeTracker, book: &Book) -> Saved {
        Saved {
            path: path.map(Path::to_path_buf),
            session: Some(session.clone()),
            level: Some(level.clone()),
            splits: Some(splits.clone()),
            trades: tracker_with_history(trades, &[]).and_then(|t| serde_json::to_value(t).ok()),
            book: book.clone(),
        }
    }

    /// The saved trade tracker with `history` put back.
    pub fn trades(&self, history: &[CompletedTrade]) -> Option<TradeTracker> {
        let tracker: TradeTracker = serde_json::from_value(self.trades.clone()?).ok()?;
        tracker_with_history(&tracker, history)
    }
}

pub fn state_path(game: Game) -> PathBuf {
    Config::state_dir().join(format!("log-state-{}.json", game.short()))
}

pub fn guides_path() -> PathBuf {
    Config::state_dir().join("guides.json")
}

/// Guides of the user's own (see `guide_edit`), apart from the characters' progress.
pub fn guide_book_path() -> PathBuf {
    Config::state_dir().join("guide-edits.json")
}

// ------------------------------------------------------------------------------------------
// Client language
// ------------------------------------------------------------------------------------------

/// The client language Sextant cannot read, when the raw log lines show one: system messages
/// (`… ] : text`) written in Japanese, Chinese or Turkish (in Path of Exile 2 since 1.0).
/// Korean, which is supported, is not reported.
pub fn unsupported_language<'a>(lines: impl IntoIterator<Item = &'a str>, game: Game) -> Option<&'static str> {
    let (mut kana, mut han, mut turkish) = (0u32, 0u32, 0u32);
    for line in lines {
        let Some(payload) = line.split_once("] ").map(|(_, p)| p) else { continue };
        // Chat from other players starts with a name or a channel sign, system text with ": ".
        if !payload.starts_with(": ") || sextant_log::parse_line(line, game).is_some() {
            continue;
        }
        let has = |lo: u32, hi: u32| payload.chars().any(|c| (lo..=hi).contains(&(c as u32)));
        if has(0xAC00, 0xD7A3) {
            continue;
        }
        if has(0x3040, 0x30FF) {
            kana += 1;
        } else if has(0x4E00, 0x9FFF) {
            han += 1;
        } else if payload.contains(['ğ', 'Ğ', 'ı', 'İ', 'ş', 'Ş']) {
            // Letters no other client language has. One line more than above: a player's name
            // can have them too.
            turkish += 1;
        }
    }
    if kana >= 2 {
        Some("Japanese")
    } else if han >= 2 {
        Some("Chinese")
    } else if turkish >= 3 {
        Some("Turkish")
    } else {
        None
    }
}

// ------------------------------------------------------------------------------------------
// Engine side
// ------------------------------------------------------------------------------------------

/// What the log threads tell the engine.
pub enum LogMsg {
    /// The installs found by the background search.
    Located(Vec<LogLocation>),
    /// Everything that was in the log when its tailer started, or in an old log that turned up
    /// later, and how long ago the file was last written.
    Backlog { game: Game, epoch: u64, events: Vec<LogEvent>, idle: Duration },
    Event { game: Game, epoch: u64, event: LogEvent },
    Error { game: Game, epoch: u64, text: String },
    Rotated { game: Game, epoch: u64 },
    /// The result of looking at the raw tail for a client language that cannot be read.
    Language { game: Game, epoch: u64, language: Option<&'static str> },
}

/// One game's log, as the engine holds it.
#[derive(Default)]
pub struct LogState {
    pub tailer: Option<LogTailer>,
    /// Identifies the tailer; messages of an older one are dropped.
    pub epoch: u64,
    pub location: Option<LogLocation>,
    /// The tail read at start-up has been applied.
    pub caught_up: bool,
    /// The trackers hold state loaded from the state file.
    pub restored: bool,
    /// The log that state belongs to.
    pub restored_path: Option<PathBuf>,
    pub book: Book,
    pub status: Option<TailStatus>,
    /// What the status list last said, so it is only written on a change.
    reported: String,
    pub language: Option<&'static str>,
    language_at: Option<Instant>,
    dirty: bool,
    saved_at: Option<Instant>,
    /// How the trackers were brought up to date, for the session panel.
    pub start: String,
    /// Events applied since start-up.
    pub applied: u64,
    reread: Option<Reread>,
}

/// The newest event applied before the log was replaced, for telling the lines a shortened log
/// still holds from new ones.
struct Reread {
    mark: LogTime,
    /// Events at that second still to be passed over.
    left: u32,
    since: Instant,
}

/// How long after the log was replaced lines older than the last one applied are passed over.
/// The whole file is read at once; later, an older time is the clock going back.
const REREAD_WINDOW: Duration = Duration::from_secs(60);

/// A line is written, read and handled well within this many seconds.
const PROMPT_SECS: i64 = 30;

/// Whether a line is too old to make a noise about, by its own time and the time here (both
/// local, in seconds): the last guard when old lines pass for new ones. The game may live in
/// another time zone (a Wine without one runs on UTC), so a line that is late by whole quarters
/// of an hour, as zones are apart, passes for a new one: a real one must never be held back.
fn is_late(line: LogTime, now: i64) -> bool {
    const ZONES: i64 = 26 * 3600;
    let late = now - line.unix_secs();
    let off = late.rem_euclid(900);
    late > ZONES || late > -ZONES && off.min(900 - off) > PROMPT_SECS
}

impl LogState {
    pub fn touch(&mut self) {
        self.dirty = true;
    }

    /// The log was emptied, shortened or replaced, and is now read from its start.
    fn replaced(&mut self, now: Instant) {
        self.reread = self.book.marker.map(|(mark, left)| Reread { mark, left, since: now });
    }

    /// Whether an event at `time` was applied before the log was replaced: a tool that trims the
    /// log keeps its newest lines, which must not count as news a second time.
    fn read_before(&mut self, time: LogTime, now: Instant) -> bool {
        let Some(r) = &mut self.reread else { return false };
        if now.saturating_duration_since(r.since) > REREAD_WINDOW {
            self.reread = None;
            return false;
        }
        if time == r.mark && r.left > 0 {
            r.left -= 1;
            return true;
        }
        time < r.mark
    }
}

/// Engine-wide log state.
#[derive(Default)]
pub struct Logs {
    pub guides: GuideStore,
    pub guides_dirty: bool,
    /// Guides of the user's own and which one each game shows.
    pub book: super::guide_edit::GuideBook,
    pub book_dirty: bool,
    /// The step the guide editor shows, per game (`GuideStore` key order: poe1, poe2), by step
    /// key; `None` follows the current step. Browsing never moves the character.
    pub browse: [Option<String>; 2],
    locating: bool,
    epoch: u64,
    /// The newest result of the background search.
    pub located: Vec<LogLocation>,
    /// What the panel's Guide, Session and Trades sections were last given.
    pub panel: Option<Box<(crate::ui::model::GuidePanelView, crate::ui::model::SessionPanelView, crate::ui::model::TradesPanelView)>>,
    /// The route settings last applied to the loaded guides.
    pub route: Option<sextant_log::RouteOptions>,
    /// Decoder for the user's own zone layout pictures.
    pub images: Option<rune::ImageCache>,
}

fn source_text(source: LocationSource) -> &'static str {
    match source {
        LocationSource::Override => "the path set in Settings",
        LocationSource::Steam => "a Steam library",
        LocationSource::WinePrefix => "a Wine prefix",
        LocationSource::GamesDir => "a launcher's games folder",
        #[allow(unreachable_patterns)]
        _ => "an install found automatically",
    }
}

/// Local wall-clock time on Windows, through the active time zone.
#[cfg(windows)]
fn wall_clock(t: SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let Some(offset) = crate::os::local_utc_offset_at(secs) else { return String::new() };
    let local = (secs + offset).rem_euclid(86_400);
    format!("{:02}:{:02}", local / 3600, (local % 3600) / 60)
}

#[cfg(unix)]
fn wall_clock(t: SystemTime) -> String {
    let secs = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    // Local time through libc: the status line should read like the clock on the wall.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = secs as libc::time_t;
    // SAFETY: both pointers are valid for the call; `localtime_r` writes only into `tm`.
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return String::new();
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// Hands on what a tailer reports until it stops. What was in the file already goes in one
/// piece, as history: only what is written from then on is news.
fn relay(messages: &Receiver<TailMessage>, game: Game, epoch: u64, path: &Path, post: impl Fn(LogMsg)) {
    // Until the tailer says it has caught up, events are history, not news.
    let mut backlog = Some(Vec::new());
    let mut started = false;
    while let Ok(message) = messages.recv() {
        match message {
            TailMessage::Event(event) => match &mut backlog {
                Some(list) => list.push(event),
                None => post(LogMsg::Event { game, epoch, event }),
            },
            TailMessage::Backlog => backlog = Some(Vec::new()),
            TailMessage::CaughtUp => {
                let events = backlog.take().unwrap_or_default();
                // An old log without a single event says nothing about the session being kept.
                if std::mem::replace(&mut started, true) && events.is_empty() {
                    continue;
                }
                let idle = std::fs::metadata(path).and_then(|m| m.modified()).ok().and_then(|m| SystemTime::now().duration_since(m).ok()).unwrap_or_default();
                post(LogMsg::Backlog { game, epoch, events, idle });
            }
            TailMessage::Error(text) => post(LogMsg::Error { game, epoch, text }),
            TailMessage::Rotated => post(LogMsg::Rotated { game, epoch }),
        }
    }
}

impl Engine {
    pub(super) fn log_key(game: Game) -> String {
        format!("log.{}", game.label())
    }

    /// The character set for `game` in settings.
    pub(super) fn configured_character(&self, game: Game) -> Option<String> {
        let c = match game {
            Game::Poe1 => &self.cfg.general.poe1_character,
            Game::Poe2 => &self.cfg.general.poe2_character,
        };
        c.as_ref().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
    }

    /// "Now" in the log's own clock: the newest line's time plus the wall time since it arrived.
    pub(super) fn log_now(&self, game: Game) -> Option<LogTime> {
        let ctx = self.g(game);
        let (last, at) = (ctx.last_log?, ctx.last_log_at?);
        Some(log_time_plus(last, at.elapsed().as_secs() as i64))
    }

    /// The character being played, as far as known: its name.
    pub(super) fn character_name(&self, game: Game) -> Option<String> {
        self.g(game).session.character().map(|c| c.name.clone()).or_else(|| self.configured_character(game))
    }

    /// Loads what was saved at the last exit. Called once, before any log is opened.
    pub(super) fn restore_logs(&mut self) {
        self.logs.guides = crate::store::load(&guides_path(), "Guide progress");
        self.logs.book = crate::store::load(&guide_book_path(), "Your guides");
        for game in Game::ALL {
            let path = state_path(game);
            if !path.exists() {
                continue;
            }
            let saved: Saved = crate::store::load(&path, "Session state");
            let history = self.g(game).tracker.history().to_vec();
            let trades = saved.trades(&history);
            let ctx = self.g_mut(game);
            let (Some(session), Some(level), Some(splits)) = (saved.session, saved.level, saved.splits) else { continue };
            if session.game() != game || level.game() != game || splits.game() != game {
                crate::status::warn(&format!("state.log-state-{}", game.short()), "Session state", format!("{} holds another game's state and was not used.", path.display()), "");
                continue;
            }
            ctx.session = session;
            ctx.level = level;
            ctx.splits = splits;
            if let Some(t) = trades {
                ctx.tracker = t;
            }
            ctx.log.book = saved.book;
            ctx.log.restored = true;
            ctx.log.restored_path = saved.path;
        }
        for game in Game::ALL {
            self.apply_character(game);
            // The guide of the character last played, exactly where it was left.
            let name = self.g(game).log.book.guide_character.clone();
            if let Some(progress) = self.logs.guides.load(game, &name) {
                self.g_mut(game).campaign = progress;
            } else {
                let options = self.route_options();
                self.g_mut(game).campaign = CampaignProgress::with_options(game, options);
            }
        }
        self.apply_trade_config();
    }

    /// Tells the trackers which character is the player's.
    pub(super) fn apply_character(&mut self, game: Game) {
        let name = self.configured_character(game);
        let ctx = self.g_mut(game);
        if ctx.session.character().filter(|c| c.configured).map(|c| c.name.clone()) != name {
            ctx.session.set_character(name.clone());
            ctx.log.touch();
        }
        if ctx.level.wanted_character().map(str::to_owned) != name {
            ctx.level.set_character(name);
            ctx.log.touch();
        }
    }

    /// Looks for each game's Client.txt in the background; the answer arrives as
    /// [`LogMsg::Located`]. Repeated every 30 seconds for as long as Sextant runs.
    pub(super) fn locate_logs(&mut self) {
        self.next_locate = Instant::now() + LOCATE_EVERY;
        if self.logs.locating {
            return;
        }
        let mut overrides = Vec::new();
        if let Some(p) = &self.cfg.general.poe1_log {
            overrides.push((Game::Poe1, p.clone()));
        }
        if let Some(p) = &self.cfg.general.poe2_log {
            overrides.push((Game::Poe2, p.clone()));
        }
        self.logs.locating = true;
        let bus = self.bus.clone();
        super::price::spawn("log-locate", move || {
            bus.post(Msg::Logs(LogMsg::Located(sextant_log::locate_logs_with(&overrides))));
        });
    }

    /// Stops every tailer and looks again: the log paths or the games in use changed.
    pub(super) fn restart_logs(&mut self) {
        for game in Game::ALL {
            self.stop_tailer(game);
        }
        self.locate_logs();
    }

    fn stop_tailer(&mut self, game: Game) {
        self.save_log_state(game);
        let log = &mut self.g_mut(game).log;
        log.tailer = None;
        log.location = None;
        log.status = None;
        log.caught_up = false;
        log.epoch = 0;
        log.reported.clear();
    }

    pub(super) fn on_log_msg(&mut self, msg: LogMsg) {
        match msg {
            LogMsg::Located(found) => self.on_located(found),
            LogMsg::Backlog { game, epoch, events, idle } => {
                if self.g(game).log.epoch == epoch {
                    self.on_backlog(game, events, idle);
                }
            }
            LogMsg::Event { game, epoch, event } => {
                let log = &mut self.g_mut(game).log;
                if log.epoch == epoch && !log.read_before(event.time, Instant::now()) {
                    self.on_log(event);
                }
            }
            LogMsg::Error { game, epoch, text } => {
                if self.g(game).log.epoch == epoch {
                    self.toast(format!("Cannot read the {} log: {text}", game.label()), Tone::Bad, 6);
                    self.report_log(game);
                }
            }
            LogMsg::Rotated { game, epoch } => {
                if self.g(game).log.epoch == epoch {
                    self.g_mut(game).log.replaced(Instant::now());
                    if let Some(now) = self.g(game).last_log {
                        self.g_mut(game).log.book.say(now, "The log file was replaced; reading it from its start", Tone::Neutral);
                    }
                    self.report_log(game);
                }
            }
            LogMsg::Language { game, epoch, language } => {
                if self.g(game).log.epoch == epoch {
                    self.g_mut(game).log.language = language;
                    self.report_language(game);
                }
            }
        }
    }

    fn on_located(&mut self, found: Vec<LogLocation>) {
        self.logs.locating = false;
        self.logs.located = found;
        self.pick_game_from_logs();
        for game in Game::ALL {
            if !self.plays(game) {
                if self.g(game).log.tailer.is_some() {
                    self.stop_tailer(game);
                }
                crate::status::clear(&Self::log_key(game));
                crate::status::clear(&format!("{}.language", Self::log_key(game)));
                continue;
            }
            let picked = sextant_log::pick_log(&self.logs.located, game).cloned();
            let current = self.g(game).log.location.clone();
            match (picked, current) {
                (Some(new), Some(old)) if new.path == old.path => {
                    // Same file: keep what is known about it fresh (it may exist by now).
                    self.g_mut(game).log.location = Some(new);
                }
                (Some(new), Some(old)) => {
                    // Another install. An explicit path always wins; otherwise only a log that
                    // is being written while ours is not.
                    let ours = std::fs::metadata(&old.path).and_then(|m| m.modified()).ok();
                    let newer = match (new.modified, ours) {
                        (Some(theirs), Some(ours)) => theirs.duration_since(ours).is_ok_and(|d| d > Duration::from_secs(60)),
                        (Some(_), None) => true,
                        _ => false,
                    };
                    if new.source == LocationSource::Override || old.source == LocationSource::Override || newer {
                        self.start_tailer(game, new);
                    }
                }
                (Some(new), None) => self.start_tailer(game, new),
                (None, Some(_)) => {}
                (None, None) => {}
            }
            self.report_log(game);
        }
        self.push_log_facts();
    }

    fn start_tailer(&mut self, game: Game, location: LogLocation) {
        self.stop_tailer(game);
        self.logs.epoch += 1;
        let epoch = self.logs.epoch;
        let options = TailerOptions { start: StartAt::LastBytes(BACKLOG_BYTES), ..TailerOptions::default() };
        match LogTailer::spawn_with(&location.path, game, options) {
            Ok((tailer, messages)) => {
                let (bus, path) = (self.bus.clone(), location.path.clone());
                let spawned = std::thread::Builder::new().name(format!("sextant-tail-{}", game.short())).spawn(move || {
                    relay(&messages, game, epoch, &path, |msg| bus.post(Msg::Logs(msg)));
                });
                if let Err(e) = spawned {
                    crate::status::error(&Self::log_key(game), &format!("{} log", game.label()), format!("Cannot start watching {}: {e}", location.path.display()), "Restart Sextant.");
                    return;
                }
                let log = &mut self.g_mut(game).log;
                log.tailer = Some(tailer);
                log.epoch = epoch;
                log.location = Some(location);
                log.caught_up = false;
                self.scan_language(game);
            }
            Err(e) => {
                self.g_mut(game).log.reported.clear();
                crate::status::error(&Self::log_key(game), &format!("{} log", game.label()), format!("Cannot watch {}: {e}", location.path.display()), "Trade notifications, the guide and session stats need the game log.");
            }
        }
    }

    /// Reads the raw end of the log in the background and reports a client language that
    /// cannot be parsed.
    fn scan_language(&mut self, game: Game) {
        let log = &mut self.g_mut(game).log;
        log.language_at = Some(Instant::now());
        let (Some(path), epoch) = (log.location.as_ref().filter(|l| l.exists).map(|l| l.path.clone()), log.epoch) else { return };
        let bus = self.bus.clone();
        super::price::spawn("log-language", move || {
            let mut reader = TailReader::new(&path, StartAt::LastBytes(512 << 10));
            if let Ok(lines) = reader.read_new() {
                let language = unsupported_language(lines.iter().map(String::as_str), game);
                bus.post(Msg::Logs(LogMsg::Language { game, epoch, language }));
            }
        });
    }

    fn report_language(&mut self, game: Game) {
        let key = format!("{}.language", Self::log_key(game));
        match self.g(game).log.language {
            Some(language) => crate::status::warn(
                &key,
                &format!("{} client language", game.label()),
                format!("The game log is written by a {language} client. Sextant reads English, German, French, Portuguese, Spanish, Russian, Thai and Korean clients; in {language} only area changes are understood."),
                "Trade whisper cards, level-ups, deaths and AFK/DND will not work until the game's language is one of those. The guide, area timer and map history still follow the log.",
            ),
            None => crate::status::clear(&key),
        }
    }

    /// Writes the state of a game's log to the status list, when it changed.
    pub(super) fn report_log(&mut self, game: Game) {
        if !self.plays(game) {
            return;
        }
        let key = Self::log_key(game);
        let label = format!("{} log", game.label());
        let log = &self.g(game).log;
        let status = log.tailer.as_ref().map(|t| t.status());
        let (level, text, remedy) = match (&log.location, &status) {
            (None, _) | (_, None) => {
                let tried: Vec<String> = self.logs.located.iter().filter(|l| l.game == game).map(|l| l.path.display().to_string()).collect();
                let looked = if tried.is_empty() { "No install was found.".to_owned() } else { format!("Looked at: {}.", tried.join(", ")) };
                (
                    crate::status::Level::Warn,
                    format!("Client.txt was not found. {looked}"),
                    format!("Trade notifications, the guide and session stats for {} need it. Set the path under Settings → {}, or start the game once; Sextant checks again every 30 seconds.", game.label(), game.label()),
                )
            }
            (Some(loc), Some(st)) => {
                let place = format!("{} (from {})", loc.path.display(), source_text(loc.source));
                let rotated = match st.rotations {
                    0 => String::new(),
                    1 => " The file was replaced once since Sextant started.".to_owned(),
                    n => format!(" The file was replaced {n} times since Sextant started."),
                };
                if let Some(e) = &st.last_error {
                    (crate::status::Level::Error, format!("Cannot read {place}: {e}"), "Check the file's permissions. Sextant keeps trying; trade notifications, the guide and session stats are paused until the log can be read.".to_owned())
                } else if !st.open {
                    (
                        crate::status::Level::Warn,
                        format!("Waiting for the game to create {place}.{rotated}"),
                        "The install was found, but it has no log yet. Start the game once; Sextant will detect the file automatically.".to_owned(),
                    )
                } else {
                    let how = if st.notify { "using file notifications" } else { "checked twice a second" };
                    let quiet = st.last_new_data.and_then(|t| SystemTime::now().duration_since(t).ok()).is_none_or(|d| d > QUIET_AFTER);
                    let activity = match (quiet, st.last_new_data) {
                        (false, _) => "The game is writing to it.".to_owned(),
                        (true, Some(t)) => match wall_clock(t) {
                            s if s.is_empty() => "Nothing has been written recently (the game is closed or idle).".to_owned(),
                            s => format!("Nothing has been written since {s} (the game is closed or idle)."),
                        },
                        (true, None) => match loc.modified.map(wall_clock).filter(|s| !s.is_empty()) {
                            Some(s) => format!("Nothing has been written since Sextant started; the file was last written at {s}."),
                            None => "Nothing has been written since Sextant started.".to_owned(),
                        },
                    };
                    (crate::status::Level::Ok, format!("Watching {place}, {how}. {activity}{rotated}"), String::new())
                }
            }
        };
        let fingerprint = format!("{level:?}|{text}");
        if self.g(game).log.reported != fingerprint {
            crate::status::set(&key, &label, level, text, remedy);
            self.g_mut(game).log.reported = fingerprint;
        }
        self.g_mut(game).log.status = status;
    }

    /// Once a second: tailer health, the periodic search, saving.
    pub(super) fn tick_logs(&mut self, now: Instant) {
        if now >= self.next_locate {
            self.locate_logs();
        }
        for game in Game::ALL {
            if self.g(game).log.tailer.is_some() {
                self.report_log(game);
                if self.g(game).log.language_at.is_none_or(|t| now.duration_since(t) > LANGUAGE_SCAN_EVERY) {
                    self.scan_language(game);
                }
            }
            let log = &self.g(game).log;
            if log.dirty && log.saved_at.is_none_or(|t| now.duration_since(t) > SAVE_EVERY) {
                self.save_log_state(game);
            }
        }
        if self.logs.guides_dirty {
            self.save_guides();
        }
        if self.logs.book_dirty {
            self.save_guide_book();
        }
        self.refresh_log_panel();
    }

    pub(super) fn save_guide_book(&mut self) {
        self.logs.book_dirty = false;
        crate::store::save_reporting(&guide_book_path(), "Your guides", &self.logs.book, false);
    }

    pub(super) fn save_guides(&mut self) {
        self.logs.guides_dirty = false;
        crate::store::save_reporting(&guides_path(), "Guide progress", &self.logs.guides, false);
    }

    /// Writes one game's trackers to its state file.
    pub(super) fn save_log_state(&mut self, game: Game) {
        let ctx = self.g(game);
        if !ctx.log.dirty {
            return;
        }
        let path = ctx.log.location.as_ref().map(|l| l.path.clone()).or_else(|| ctx.log.restored_path.clone());
        let saved = Saved::of(path.as_deref(), &ctx.session, &ctx.level, &ctx.splits, &ctx.tracker, &ctx.log.book);
        crate::store::save_reporting(&state_path(game), "Session state", &saved, false);
        let log = &mut self.g_mut(game).log;
        log.dirty = false;
        log.saved_at = Some(Instant::now());
    }

    /// Saves everything log-driven; called on exit.
    pub(super) fn save_logs(&mut self) {
        for game in Game::ALL {
            let name = self.g(game).log.book.guide_character.clone();
            let progress = self.g(game).campaign.clone();
            self.logs.guides.save(&name, &progress);
            self.save_log_state(game);
        }
        self.save_guides();
        if self.logs.book_dirty {
            self.save_guide_book();
        }
    }

    /// The tail of the log, read when its tailer started or when an old log turned up later.
    fn on_backlog(&mut self, game: Game, events: Vec<LogEvent>, idle: Duration) {
        let same_log = {
            let log = &self.g(game).log;
            log.restored && log.restored_path.is_some() && log.restored_path.as_ref() == log.location.as_ref().map(|l| &l.path)
        };
        let ctx = self.g_mut(game);
        let mut trackers = Trackers { session: &mut ctx.session, level: &mut ctx.level, splits: &mut ctx.splits, campaign: &mut ctx.campaign, trades: &mut ctx.tracker, book: &mut ctx.log.book };
        let guide_before = trackers.campaign.clone();
        let stale = idle.as_secs() > NEW_SESSION_AFTER_SECS as u64;
        let (how, changes) = start_up(&mut trackers, &events, same_log, stale);
        ctx.log.start = match how {
            StartUp::Continued(0) => "Continued from the saved session; nothing was written to the log while Sextant was closed.".to_owned(),
            StartUp::Continued(1) => "Continued from the saved session and caught up on 1 log event written while Sextant was closed.".to_owned(),
            StartUp::Continued(n) => format!("Continued from the saved session and caught up on {n} log events written while Sextant was closed."),
            StartUp::Replayed(0) => "The log had no recent events to rebuild a session from.".to_owned(),
            StartUp::Replayed(1) => "Rebuilt from the last event of the log: the session since the last login, levels, act splits and open trade requests.".to_owned(),
            StartUp::Replayed(n) => format!("Rebuilt from the last {n} events of the log: the session since the last login, levels, act splits and open trade requests."),
        };
        if let StartUp::Replayed(_) = how {
            // The guide belongs to a character: a saved position is continued (the tail only
            // moves it forward), and only a character without one starts from the log alone.
            let replayed = std::mem::replace(&mut ctx.campaign, guide_before);
            let name = ctx.session.character().map(|c| c.name.clone()).unwrap_or_default();
            match self.logs.guides.load(game, &name) {
                Some(mut saved) => {
                    // Only what this character did: the zones since the last login.
                    for ev in &events[ReplayScope::SinceLastLogin.start_index(&events).min(events.len())..] {
                        saved.feed(ev);
                    }
                    self.g_mut(game).campaign = saved;
                }
                None => {
                    let mut fresh = replayed;
                    fresh.set_options(self.route_options());
                    self.g_mut(game).campaign = fresh;
                }
            }
            let ctx = self.g_mut(game);
            ctx.log.book.guide_character = name;
            ctx.log.book.guide_fresh = false;
        }
        let ctx = self.g_mut(game);
        ctx.log.caught_up = true;
        // The saved marker has already told what is new in it.
        ctx.log.reread = None;
        ctx.log.restored = true;
        ctx.log.restored_path = ctx.log.location.as_ref().map(|l| l.path.clone());
        ctx.log.touch();
        if let Some(last) = events.last() {
            ctx.last_log = Some(last.time);
            ctx.last_log_at = Some(Instant::now().checked_sub(idle).unwrap_or_else(Instant::now));
        } else if let (Some((mark, _)), None) = (ctx.log.book.marker, ctx.last_log) {
            ctx.last_log = Some(mark);
            ctx.last_log_at = Some(Instant::now().checked_sub(idle).unwrap_or_else(Instant::now));
        }
        if changes.iter().any(|c| matches!(c, TradeChange::Completed(..))) {
            self.save_history(game);
        }
        self.apply_trade_config();
        self.apply_character(game);
        self.expire_requests(game);
        if game == self.active || !self.focus_tracked {
            self.sync_guide(game);
        }
        self.store_guide(game);
        self.save_log_state(game);
        self.report_log(game);
        self.push_log_facts();
        if game == self.active {
            self.refresh_trades();
            self.refresh_hud();
            self.refresh_log_panel();
        }
    }

    /// Closes the requests nobody is waiting on any more.
    fn expire_requests(&mut self, game: Game) {
        if let Some(now) = self.log_now(game) {
            let limit = i64::from(self.cfg.trade.auto_dismiss_secs).max(STALE_REQUEST_SECS);
            self.g_mut(game).tracker.expire(now, limit);
        }
    }

    /// One line of the game's Client.txt, as it is written.
    pub(super) fn on_log(&mut self, ev: LogEvent) {
        let game = ev.game;
        if !self.plays(game) {
            return;
        }
        // An old line that passed for a new one is counted, but it is no news.
        let utc = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let now = utc + crate::os::local_utc_offset_at(utc).unwrap_or(0);
        let late = is_late(ev.time, now);
        if !late && !self.focus_tracked && self.cfg.general.game.follows_focus() && game != self.active {
            // Without focus tracking, the game that is writing its log is the one being played.
            self.set_active(game);
        }
        // `{last}` in chat commands (invite, reply) is never a player on the ignore list.
        if let EventKind::WhisperFrom { player, .. } = &ev.kind
            && !late
            && !self.cfg.trade.ignored.iter().any(|p| p.eq_ignore_ascii_case(player))
        {
            self.last_whisper[game as usize] = Some(player.clone());
        }
        if !late && matches!(ev.kind, EventKind::AreaEntered { .. }) && game == Game::Poe1 && self.stash.shown.take().is_some() {
            // The stash was left behind.
            self.refresh_grid();
            self.refresh_stash_view();
        }
        let known_before = self.g(game).log.book.chars.len();
        let ctx = self.g_mut(game);
        ctx.last_log = Some(ev.time);
        let age = if late { Duration::from_secs((now - ev.time.unix_secs()).max(0) as u64) } else { Duration::ZERO };
        ctx.last_log_at = Some(Instant::now().checked_sub(age).unwrap_or_else(Instant::now));
        ctx.log.applied += 1;
        ctx.log.touch();
        let mut trackers = Trackers { session: &mut ctx.session, level: &mut ctx.level, splits: &mut ctx.splits, campaign: &mut ctx.campaign, trades: &mut ctx.tracker, book: &mut ctx.log.book };
        let fed = trackers.feed(&ev);
        self.guide_new_character(game, &ev);
        self.sync_guide(game);
        // After a login, until the log names who is playing, the zones may be another
        // character's: the guide follows them but is kept under its character only once
        // that character is known to be the one playing.
        let ctx = self.g(game);
        let loaded = ctx.log.book.guide_character.as_str();
        if fed.stepped && (loaded.is_empty() || ctx.session.character().is_some_and(|c| c.name == loaded)) {
            self.store_guide(game);
        }
        // The Build tab and the tree viewer follow the character's level.
        if fed.levelled || matches!(ev.kind, EventKind::LevelUp { .. } | EventKind::Whois { .. }) {
            self.build_level_changed(game);
        }
        if late {
            if fed.changes.iter().any(|c| matches!(c, TradeChange::Completed(..))) {
                self.save_history(game);
            }
            self.expire_requests(game);
            if self.g(game).log.book.chars.len() != known_before {
                self.push_log_facts();
            }
            if game == self.active {
                self.refresh_trades();
                self.refresh_hud();
                self.refresh_log_panel();
            }
            return;
        }
        match &ev.kind {
            EventKind::HideoutDiscoverable => self.toast("This map has a hideout to discover", Tone::Accent, 6),
            EventKind::PassivePointsReceived { count, weapon_set } => {
                self.toast(format!("{count} {}passive point{} to spend", if *weapon_set { "weapon set " } else { "" }, if *count == 1 { "" } else { "s" }), Tone::Good, 5)
            }
            EventKind::Whois { character, .. } if self.g(game).session.character().is_none_or(|c| &c.name != character) => {
                // The answer to the card's Whois button: say it where the player is looking.
                if let Some((_, text)) = self.g(game).log.book.extras.last_whois.clone() {
                    self.toast(text, Tone::Info, 8);
                }
            }
            _ => {}
        }
        if fed.split && game == self.active {
            let ctx = self.g(game);
            if ctx.splits.finished().is_some() {
                let total = ctx.splits.total_secs(None).unwrap_or(0);
                self.toast(format!("Campaign finished in {}", super::listing::fmt_clock(total)), Tone::Good, 8);
            } else if let Some(act) = ctx.splits.current_act().filter(|a| *a > 1) {
                let at = ctx.splits.secs_to_act(act).unwrap_or(0);
                self.toast(format!("{} reached at {}", super::guide::act_label(game, act), super::listing::fmt_clock(at)), Tone::Info, 5);
            }
        }
        let had_changes = !fed.changes.is_empty();
        for change in fed.changes {
            self.on_trade_change(game, change);
        }
        if self.g(game).log.book.chars.len() != known_before {
            self.push_log_facts();
        }
        if game != self.active {
            return;
        }
        if had_changes {
            self.refresh_trades();
        }
        // Chat and instance connections change nothing the HUD shows; the log view lists them.
        if !matches!(ev.kind, EventKind::Chat { .. } | EventKind::Connecting { server: ServerKind::Instance, .. }) {
            self.refresh_hud();
        }
        self.refresh_log_panel();
    }

    /// Hands settings what the logs know: characters to pick from, hideouts, where each log is.
    pub(super) fn push_log_facts(&mut self) {
        let mut facts = crate::ui::settings::LogFacts::default();
        for game in Game::ALL {
            let i = game as usize;
            let ctx = self.g(game);
            facts.characters[i] = ctx.log.book.candidates().into_iter().take(12).map(|c| (c.name.clone(), c.detail())).collect();
            let guess = ctx.tracker.home_hideout().map(str::to_owned);
            let mut hideouts: Vec<&(String, String, u32)> = ctx.log.book.hideouts.iter().collect();
            hideouts.sort_by_key(|h| std::cmp::Reverse(h.2));
            facts.hideouts[i] = hideouts.into_iter().take(8).map(|(id, name, _)| (id.clone(), name.clone())).collect();
            facts.hideout_guess[i] = guess.unwrap_or_default();
            facts.log[i] = ctx.log.location.as_ref().map(|l| l.path.display().to_string()).unwrap_or_default();
        }
        self.ui.update_settings(move |s| s.log_facts = facts);
    }

    /// The configuration changed: character, ignore list, guide defaults.
    pub(super) fn apply_log_config(&mut self) {
        for game in Game::ALL {
            self.apply_character(game);
            self.sync_guide(game);
        }
        self.apply_trade_config();
        self.apply_guide_config();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_log::{parse_line, read_events};

    #[test]
    fn a_shortened_log_is_not_news() {
        let at = |minute: u8, second: u8| LogTime::new(2026, 12, 15, 20, minute, second);
        let now = Instant::now();
        let mut log = LogState::default();
        // Nothing was replaced: everything is news.
        log.book.marker = Some((at(10, 5), 2));
        assert!(!log.read_before(at(9, 0), now));
        // Trimmed to its last lines: the older ones and the two at the last second are passed
        // over, what was written since is not.
        log.replaced(now);
        let news = |log: &mut LogState, times: &[LogTime]| times.iter().filter(|t| !log.read_before(**t, now)).count();
        assert_eq!(news(&mut log, &[at(9, 58), at(10, 4), at(10, 5), at(10, 5)]), 0);
        assert_eq!(news(&mut log, &[at(10, 5), at(10, 5), at(10, 6), at(11, 0)]), 4);
        // Emptied: the first lines of the new file are later than any before.
        log.replaced(now);
        assert_eq!(news(&mut log, &[at(10, 6), at(10, 6), at(12, 0)]), 3);
        // Later on an older time is the clock going back, not an old line.
        log.replaced(now);
        assert!(!log.read_before(at(9, 30), now + REREAD_WINDOW + Duration::from_secs(1)));
        assert!(!log.read_before(at(9, 31), now));
        // A log nothing was read from has nothing to pass over.
        let mut fresh = LogState::default();
        fresh.replaced(now);
        assert!(!fresh.read_before(at(9, 30), now));
    }

    #[test]
    fn an_old_line_makes_no_noise_whatever_the_time_zone() {
        let line = LogTime::new(2026, 12, 15, 20, 0, 0);
        let at = |secs: i64| is_late(line, line.unix_secs() + secs);
        // Every zone there is, ahead and behind: a line written now is news.
        for zone in (-14 * 4..=14 * 4).map(|q| q * 900) {
            for delay in [-1, 0, 5, 30] {
                assert!(!at(zone + delay), "{zone} {delay}");
            }
            assert!(at(zone + 60) && at(zone + 450));
        }
        // More than a day old: no zone explains that, whatever the minute.
        for days in 2..400 {
            assert!(at(days * 86_400));
        }
        // A clock that is far ahead says nothing.
        assert!(!at(-400 * 86_400 - 100));
    }

    /// A directory of one test's own, removed with everything in it afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> TempDir {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("sextant-logwatch-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Follows `path` as the engine does while `act` changes the file, and applies what is news
    /// to `set`: the kinds of the live events, and how many events came as history each time.
    fn follow(path: &Path, set: &mut Set, act: impl FnOnce(&dyn Fn())) -> (Vec<EventKind>, Vec<usize>) {
        let options = TailerOptions { start: StartAt::LastBytes(BACKLOG_BYTES), poll_interval: Duration::from_millis(10), use_notify: false };
        let (tailer, messages) = LogTailer::spawn_with(path, Game::Poe1, options).unwrap();
        // Until the tailer has read all there is, or has seen that the file is gone.
        act(&|| {
            let begun = Instant::now();
            let caught_up = || {
                let st = tailer.status();
                st.caught_up && std::fs::metadata(path).map_or(!st.open, |m| st.open && st.position == m.len())
            };
            while !caught_up() {
                assert!(begun.elapsed() < Duration::from_secs(60), "{:?}", tailer.status());
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        drop(tailer);
        let got = std::cell::RefCell::new(Vec::new());
        relay(&messages, Game::Poe1, 1, path, |msg| got.borrow_mut().push(msg));
        let (mut log, mut news, mut history) = (LogState::default(), Vec::new(), Vec::new());
        for msg in got.into_inner() {
            log.book.marker = set.book.marker;
            match msg {
                LogMsg::Backlog { events, .. } => {
                    start_up(&mut set.trackers(), &events, true, false);
                    history.push(events.len());
                }
                LogMsg::Rotated { .. } => log.replaced(Instant::now()),
                LogMsg::Event { event, .. } if !log.read_before(event.time, Instant::now()) => {
                    set.trackers().feed(&event);
                    news.push(event.kind);
                }
                _ => {}
            }
        }
        (news, history)
    }

    /// A log on a drive that is mounted after Sextant started is as old as one that was there
    /// from the start: its whispers make no sound and its trades are not recorded again.
    #[test]
    fn a_log_that_turns_up_late_is_history() {
        let dir = TempDir::new();
        let path = dir.0.join("Client.txt");
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        let mut set = Set::new(Game::Poe1);
        start_up(&mut set.trackers(), &events, false, false);
        let done = set.trades.history().len();
        assert!(done > 0, "the sample completes a trade");
        let (news, history) = follow(&path, &mut set, |wait| {
            wait();
            // As a copy does it when a poll comes in between: empty first.
            std::fs::write(&path, "").unwrap();
            wait();
            std::fs::copy(SAMPLE, &path).unwrap();
            wait();
            let mut log = std::fs::File::options().append(true).open(&path).unwrap();
            std::io::Write::write_all(&mut log, b"2036/12/07 19:05:00 301000 cff945b9 [INFO Client 4242] : Trade accepted.\r\n").unwrap();
            wait();
        });
        assert_eq!((news.len(), history, set.trades.history().len()), (1, vec![0, events.len()], done), "live events, events as history, trades recorded");
        assert_eq!(news, [EventKind::TradeAccepted], "what is written afterwards is news");
    }

    /// A drive that drops out while the log is followed changes nothing, and a copy of the log in
    /// its place (another file, the same lines and one more) is continued from the last event.
    #[test]
    fn a_log_that_comes_back_or_is_copied_is_continued() {
        let dir = TempDir::new();
        let (path, away) = (dir.0.join("Client.txt"), dir.0.join("away"));
        let extra = b"2036/12/07 19:05:00 301000 cff945b9 [INFO Client 4242] : Trade accepted.\r\n";
        std::fs::copy(SAMPLE, &path).unwrap();
        let mut set = Set::new(Game::Poe1);
        let (news, history) = follow(&path, &mut set, |wait| {
            wait();
            for _ in 0..3 {
                std::fs::rename(&path, &away).unwrap();
                wait();
                std::fs::rename(&away, &path).unwrap();
                wait();
            }
            std::fs::copy(&path, &away).unwrap();
            std::io::Write::write_all(&mut std::fs::File::options().append(true).open(&away).unwrap(), extra).unwrap();
            std::fs::rename(&away, &path).unwrap();
            wait();
        });
        let events = read_events(&path, Game::Poe1, StartAt::Beginning).unwrap();
        assert_eq!((news, history), (Vec::new(), vec![events.len() - 1, events.len()]));
        let mut once = Set::new(Game::Poe1);
        start_up(&mut once.trackers(), &events, false, false);
        assert_eq!(set.json(), once.json());
    }

    const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/log/sample_poe1_client.txt");
    const LOCALES: &str = include_str!("../../../../testdata/log/poe1_locales.tsv");
    const MISC: &str = include_str!("../../../../testdata/log/real_misc.tsv");

    struct Set {
        session: SessionTracker,
        level: LevelTracker,
        splits: Splits,
        campaign: CampaignProgress,
        trades: TradeTracker,
        book: Book,
    }

    impl Set {
        fn new(game: Game) -> Set {
            Set { session: SessionTracker::new(game), level: LevelTracker::new(game), splits: Splits::new(game), campaign: CampaignProgress::new(game), trades: TradeTracker::new(), book: Book::default() }
        }

        fn trackers(&mut self) -> Trackers<'_> {
            Trackers { session: &mut self.session, level: &mut self.level, splits: &mut self.splits, campaign: &mut self.campaign, trades: &mut self.trades, book: &mut self.book }
        }

        /// Everything, as JSON, for comparing two sets.
        fn json(&self) -> String {
            let saved = Saved::of(None, &self.session, &self.level, &self.splits, &self.trades, &self.book);
            let mut value = serde_json::to_value(&saved).unwrap();
            unordered(&mut value);
            format!("{value}\n{:?}\n{:?}", self.campaign.state(), self.trades.history())
        }
    }

    /// The trackers keep some sets (instances seen, names) whose order in JSON is arbitrary.
    fn unordered(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, v) in map.iter_mut() {
                    unordered(v);
                    if let (true, serde_json::Value::Array(items)) = (matches!(key.as_str(), "seen" | "mine" | "others"), v) {
                        items.sort_by_key(|i| i.to_string());
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(unordered),
            _ => {}
        }
    }

    /// The real lines of one client language, as events.
    fn locale_events(language: &str) -> Vec<LogEvent> {
        LOCALES
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let mut c = l.splitn(3, '\t');
                (c.next()? == language).then(|| c.nth(1)).flatten()
            })
            .filter_map(|raw| parse_line(raw, Game::Poe1))
            .enumerate()
            // The fixture is a collection of lines from many logs; a log's own lines are in
            // order of time, two or three to a second.
            .map(|(i, ev)| LogEvent { time: log_time_plus(LogTime::new(2026, 12, 7, 10, 0, 0), (i / 3) as i64), ..ev })
            .collect()
    }

    fn languages() -> Vec<&'static str> {
        let mut out: Vec<&str> = Vec::new();
        for l in LOCALES.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
            let lang = l.split('\t').next().unwrap();
            if !out.contains(&lang) {
                out.push(lang);
            }
        }
        out
    }

    #[test]
    fn log_time_arithmetic_crosses_days_and_years() {
        let t = LogTime::new(2026, 12, 31, 23, 59, 50);
        assert_eq!(log_time_plus(t, 15), LogTime::new(2027, 1, 1, 0, 0, 5));
        assert_eq!(log_time_plus(LogTime::new(2024, 2, 28, 12, 0, 0), 86_400), LogTime::new(2024, 2, 29, 12, 0, 0));
        assert_eq!(log_time_plus(t, 0), t);
        assert_eq!(log_time_plus(t, -51), LogTime::new(2026, 12, 31, 23, 58, 59));
        assert_eq!(day_clock(t), "Dec 31 23:59");
    }

    #[test]
    fn the_fixtures_hold_every_supported_language() {
        let langs = languages();
        assert!(langs.len() >= 8, "{langs:?}");
        for lang in langs {
            assert!(locale_events(lang).len() >= 10, "{lang} has too few parsed lines to test with");
        }
    }

    #[test]
    fn continuing_saved_state_equals_having_run_all_along() {
        for lang in languages() {
            let events = locale_events(lang);
            let mut live = Set::new(Game::Poe1);
            for ev in &events {
                live.trackers().feed(ev);
            }
            // Stop at every point of the log, save, restart, and catch up from the file.
            for cut in 0..=events.len() {
                let mut first = Set::new(Game::Poe1);
                for ev in &events[..cut] {
                    first.trackers().feed(ev);
                }
                let saved = Saved::of(None, &first.session, &first.level, &first.splits, &first.trades, &first.book);
                let text = serde_json::to_string(&saved).unwrap();
                let back: Saved = serde_json::from_str(&text).unwrap();
                let mut second = Set::new(Game::Poe1);
                second.session = back.session.clone().unwrap();
                second.level = back.level.clone().unwrap();
                second.splits = back.splits.clone().unwrap();
                second.trades = back.trades(first.trades.history()).unwrap();
                second.book = back.book.clone();
                second.campaign = CampaignProgress::from_state(&first.campaign.state());
                // The file as the tailer hands it over starts before the marker.
                let mut tail = vec![LogEvent { time: LogTime::new(2000, 1, 1, 0, 0, 0), game: Game::Poe1, kind: EventKind::Chat { channel: sextant_log::ChatChannel::Global, player: "x".into(), guild: None, text: String::new() } }];
                tail.extend(events.iter().cloned());
                let restored = cut > 0;
                if restored {
                    let (how, _) = start_up(&mut second.trackers(), &tail, true, false);
                    assert_eq!(how, StartUp::Continued(events.len() - cut), "{lang} cut at {cut}");
                    // The filler line is before the marker and must not have been fed.
                    assert_eq!(second.json(), live.json(), "{lang}: restart after {cut} of {} events", events.len());
                }
            }
        }
    }

    #[test]
    fn continuing_across_the_end_of_summer_time_feeds_each_event_once() {
        // The clock goes back an hour at 03:00: the second 02:xx hour follows the first. Lines
        // a minute apart, the second hour's half a minute off the first's.
        let lang = languages()[0];
        let events: Vec<LogEvent> = locale_events(lang)
            .into_iter()
            .enumerate()
            .map(|(i, ev)| {
                let n = locale_events(lang).len();
                let (hour_start, k) = if i < n / 2 { (LogTime::new(2026, 10, 25, 2, 0, 0), i) } else { (LogTime::new(2026, 10, 25, 2, 0, 30), i - n / 2) };
                LogEvent { time: log_time_plus(hour_start, 60 * k as i64), ..ev }
            })
            .collect();
        let mut live = Set::new(Game::Poe1);
        for ev in &events {
            live.trackers().feed(ev);
        }
        for cut in 1..=events.len() {
            let mut first = Set::new(Game::Poe1);
            for ev in &events[..cut] {
                first.trackers().feed(ev);
            }
            let mut second = Set::new(Game::Poe1);
            second.session = first.session.clone();
            second.level = first.level.clone();
            second.splits = first.splits.clone();
            second.trades = first.trades.clone();
            second.book = first.book.clone();
            second.campaign = CampaignProgress::from_state(&first.campaign.state());
            let mut tail = vec![LogEvent { time: LogTime::new(2000, 1, 1, 0, 0, 0), game: Game::Poe1, kind: EventKind::Chat { channel: sextant_log::ChatChannel::Global, player: "x".into(), guild: None, text: String::new() } }];
            tail.extend(events.iter().cloned());
            let (how, _) = start_up(&mut second.trackers(), &tail, true, false);
            assert_eq!(how, StartUp::Continued(events.len() - cut), "cut at {cut}");
            assert_eq!(second.json(), live.json(), "restart after {cut} of {} events", events.len());
        }
    }

    #[test]
    fn the_resume_point_is_found_by_position() {
        let at = |s: u8| LogEvent { time: LogTime::new(2026, 10, 25, 2, 0, s), game: Game::Poe1, kind: EventKind::ClientExit };
        let events = [at(1), at(5), at(5), at(9), at(2), at(5), at(7)];
        // The last run at :05 is the second hour's; two events in, nothing of it is left.
        assert_eq!(resume_index(&events, events[5].time, 1), Some(6));
        assert_eq!(resume_index(&events, events[1].time, 3), None, "a run shorter than the marker says is not it");
        assert_eq!(resume_index(&events, events[0].time, 1), None, "the tail may start inside the run");
        assert_eq!(resume_index(&events, events[4].time, 1), Some(5));
        assert_eq!(resume_index(&events, LogTime::new(2026, 10, 25, 2, 0, 3), 1), None);
    }

    #[test]
    fn chat_whispers_and_instance_lines_are_kept_beside_the_session_log() {
        // Real whisper lines of every client language, plus an instance connection and public
        // chat as the client writes them.
        let mut whispers = 0;
        for lang in languages() {
            let mut events = locale_events(lang);
            let at = events.last().unwrap().time;
            for (i, raw) in ["2026/12/07 12:00:00 1 a [INFO Client 1] Connecting to instance server at 169.63.67.235:6112", "2026/12/07 12:00:01 1 a [INFO Client 1] #<KEEP> SomeoneLoud: WTS things"].iter().enumerate() {
                let ev = parse_line(raw, Game::Poe1).expect("a line the parser knows");
                events.push(LogEvent { time: log_time_plus(at, 1 + i as i64), ..ev });
            }
            let mut set = Set::new(Game::Poe1);
            for ev in &events {
                set.trackers().feed(ev);
            }
            let quiet = events.iter().filter(|e| matches!(e.kind, EventKind::Chat { .. } | EventKind::WhisperFrom { .. } | EventKind::WhisperTo { .. } | EventKind::Connecting { server: ServerKind::Instance, .. })).count();
            whispers += events.iter().filter(|e| matches!(e.kind, EventKind::WhisperFrom { .. } | EventKind::WhisperTo { .. })).count();
            let book = &set.book;
            assert_eq!(book.chatter.len(), quiet, "{lang}: every chat, whisper and instance line is kept");
            assert!(book.chatter.iter().any(|l| l.text == "Connecting to instance server 169.63.67.235:6112"), "{lang}");
            assert!(book.chatter.iter().any(|l| l.text == "#<KEEP> SomeoneLoud: WTS things"), "{lang}");
            assert!(!book.feed.iter().any(|l| l.text.contains("SomeoneLoud") || l.text.contains("instance server")), "{lang}: the session's own log stays free of them");
            let all = book.feed_with_chatter();
            assert_eq!(all.len(), book.feed.len() + book.chatter.len(), "{lang}");
            assert!(all.windows(2).all(|w| w[0].time <= w[1].time), "{lang}: one list in order of time");
            // A new session starts both lists over.
            let mut book = book.clone();
            book.reset_session();
            assert!(book.feed.is_empty() && book.chatter.is_empty());
        }
        assert!(whispers >= 8, "the fixture has whispers in every language ({whispers})");

        // A busy chat cannot grow without bound, nor push session events away.
        let mut book = Book::default();
        book.push(LogTime::new(2026, 12, 7, 9, 0, 0), "Entered Mesa", 0);
        for i in 0..(FEED_MAX as i64 + 50) {
            book.push_chatter(log_time_plus(LogTime::new(2026, 12, 7, 10, 0, 0), i), format!("#x: {i}"), 0);
        }
        assert_eq!(book.chatter.len(), FEED_MAX);
        assert_eq!(book.feed.len(), 1);
        assert_eq!(book.feed_with_chatter()[0].text, "Entered Mesa");
    }

    #[test]
    fn replay_from_the_log_equals_live_feeding() {
        // The hand-written session starts with a login, so "since the last login" is all of it.
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        assert!(events.len() > 10);
        let mut live = Set::new(Game::Poe1);
        for ev in &events {
            live.trackers().feed(ev);
        }
        let mut replayed = Set::new(Game::Poe1);
        let (how, _) = start_up(&mut replayed.trackers(), &events, false, false);
        assert_eq!(how, StartUp::Replayed(events.len()));
        let summary = |s: &Set| format!("{:?}", s.session.summary(None));
        assert_eq!(summary(&replayed), summary(&live));
        assert_eq!(replayed.session.map_runs(), live.session.map_runs());
        assert_eq!(replayed.session.level_history(), live.session.level_history());
        assert_eq!(replayed.level.character(), live.level.character());
        assert_eq!(replayed.level.history(), live.level.history());
        assert_eq!(replayed.splits, live.splits);
        assert_eq!(replayed.campaign.state(), live.campaign.state());
        assert_eq!(replayed.trades.requests(), live.trades.requests());
        assert_eq!(replayed.trades.history(), live.trades.history());
        assert_eq!(replayed.trades.away(), live.trades.away());
        assert_eq!(replayed.book.chars, live.book.chars);
        assert_eq!(replayed.book.feed, live.book.feed);
        assert_eq!(replayed.book.extras, live.book.extras);
        assert_eq!(replayed.book.marker, live.book.marker);
        // The same holds for the real lines of every language (with the login lines taken out, so
        // the whole list is in scope).
        for lang in languages() {
            let events: Vec<LogEvent> = locale_events(lang).into_iter().filter(|e| !matches!(e.kind, EventKind::Connecting { server: ServerKind::Login, .. })).collect();
            let mut live = Set::new(Game::Poe1);
            for ev in &events {
                live.trackers().feed(ev);
            }
            let mut replayed = Set::new(Game::Poe1);
            start_up(&mut replayed.trackers(), &events, false, false);
            assert_eq!(replayed.json(), live.json(), "{lang}");
        }
    }

    #[test]
    fn a_replay_does_not_record_a_completed_trade_twice() {
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        let mut first = Set::new(Game::Poe1);
        start_up(&mut first.trackers(), &events, false, false);
        let done = first.trades.history().len();
        assert!(done > 0, "the sample completes a trade");
        // Next start: the history file is there, the state file is not.
        let mut second = Set::new(Game::Poe1);
        second.trades = TradeTracker::with_history(first.trades.history().to_vec());
        start_up(&mut second.trackers(), &events, false, false);
        assert_eq!(second.trades.history().len(), done);
    }

    #[test]
    fn an_old_log_is_not_the_current_session() {
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        let mut live = Set::new(Game::Poe1);
        start_up(&mut live.trackers(), &events, false, false);
        assert!(live.session.summary(None).started.is_some());
        // The same log, last written months ago: no session is rebuilt from it, and no stale
        // trade request comes back; the character and the act splits still do.
        let mut old = Set::new(Game::Poe1);
        start_up(&mut old.trackers(), &events, false, true);
        let summary = old.session.summary(None);
        assert!(summary.started.is_none() && summary.duration_secs == 0 && summary.maps_entered == 0, "{summary:?}");
        assert!(old.trades.requests().is_empty());
        assert_eq!(old.session.character().map(|c| c.name.clone()), live.session.character().map(|c| c.name.clone()));
        assert_eq!(old.splits, live.splits);
    }

    #[test]
    fn a_login_after_a_long_break_starts_a_new_session() {
        let line = |date: &str, payload: &str| sextant_log::parse_line(&format!("{date} 1 abc [INFO Client 1] {payload}"), Game::Poe1).unwrap();
        let mut set = Set::new(Game::Poe1);
        let mut t = set.trackers();
        t.feed(&line("2026/11/21 18:00:00", "Async connecting to login.pathofexile.com:20481"));
        t.feed(&line("2026/11/21 18:00:05", "Generating level 83 area \"MapWorldsMesa\" with seed 1"));
        t.feed(&line("2026/11/21 18:00:06", ": You have entered Mesa."));
        t.feed(&line("2026/11/21 18:05:00", "Async connecting to login.pathofexile.com:20481"));
        assert_eq!(t.session.summary(None).maps_entered, 1, "a relog a few minutes later is the same session");
        t.feed(&line("2026/11/21 18:06:00", "Generating level 83 area \"MapWorldsMesa\" with seed 2"));
        t.feed(&line("2026/11/21 18:06:01", ": You have entered Mesa."));
        t.feed(&line("2026/11/21 18:20:00", ": Trade accepted."));
        t.feed(&line("2026/12/08 20:00:00", "Async connecting to login.pathofexile.com:20481"));
        let summary = t.session.summary(None);
        assert_eq!(summary.maps_entered, 0);
        assert_eq!(summary.started, sextant_log::LogTime::parse("2026/12/08 20:00:00"));
        // The session that ended is kept, with the ten minutes its clock held after the last
        // line, as it was shown.
        assert_eq!(t.book.earlier.len(), 1);
        assert_eq!(t.book.earlier[0].started, LogTime::parse("2026/11/21 18:00:00").unwrap());
        let line = &t.book.earlier[0].line;
        assert!(line.starts_with("Session 28m 55s · 2 maps"), "{line}");
    }

    #[test]
    fn a_rebuild_from_the_log_keeps_the_earlier_sessions() {
        let line = |time: &str, payload: &str| sextant_log::parse_line(&format!("{time} 1 abc [INFO Client 1] {payload}"), Game::Poe1).unwrap();
        let mut set = Set::new(Game::Poe1);
        set.book.earlier.push(PastSession { started: LogTime::parse("2026/12/01 10:00:00").unwrap(), line: "Session 1h 0m".into() });
        // The session saved last time, played before the tail read now.
        set.session.feed(&line("2026/12/05 18:00:00", "Async connecting to login.pathofexile.com:20481"));
        set.session.feed(&line("2026/12/05 18:00:05", "Generating level 83 area \"MapWorldsMesa\" with seed 1"));
        set.session.feed(&line("2026/12/05 18:20:00", ": You have entered Mesa."));
        let events = vec![
            line("2026/12/08 20:00:00", "Async connecting to login.pathofexile.com:20481"),
            line("2026/12/08 20:00:05", "Generating level 83 area \"MapWorldsMesa\" with seed 2"),
        ];
        start_up(&mut set.trackers(), &events, false, false);
        let kept: Vec<String> = set.book.earlier.iter().map(|p| format!("{:?}", p.started)).collect();
        assert_eq!(set.book.earlier.len(), 2, "{kept:?}");
        assert_eq!(set.book.earlier[1].started, LogTime::parse("2026/12/05 18:00:00").unwrap());

        // A deleted log rebuilds nothing; the saved session is still kept.
        let mut emptied = Set::new(Game::Poe1);
        emptied.session.feed(&line("2026/12/05 18:00:00", "Async connecting to login.pathofexile.com:20481"));
        emptied.session.feed(&line("2026/12/05 18:00:05", "Generating level 83 area \"MapWorldsMesa\" with seed 1"));
        emptied.session.feed(&line("2026/12/05 18:20:00", ": You have entered Mesa."));
        start_up(&mut emptied.trackers(), &[], false, false);
        assert_eq!(emptied.book.earlier.iter().map(|p| p.started).collect::<Vec<_>>(), [LogTime::parse("2026/12/05 18:00:00").unwrap()]);
    }

    #[test]
    fn the_guide_is_rebuilt_from_the_last_login_only() {
        let line = |time: &str, payload: &str| sextant_log::parse_line(&format!("2026/12/08 {time} 1 abc [INFO Client 1] {payload}"), Game::Poe1).unwrap();
        let login = |time: &str| line(time, "Async connecting to login.pathofexile.com:20481");
        let zone = |time: &str, id: &str| line(time, &format!("Generating level 30 area \"{id}\" with seed 1"));
        // An alt in Act 3, then a fresh character in Act 1.
        let events = vec![
            login("18:00:00"),
            zone("18:00:05", "1_3_1"),
            zone("18:01:00", "1_3_2"),
            zone("18:02:00", "1_3_town"),
            login("18:10:00"),
            zone("18:10:05", "1_1_1"),
            zone("18:12:00", "1_1_town"),
        ];
        let mut set = Set::new(Game::Poe1);
        start_up(&mut set.trackers(), &events, false, false);
        assert_eq!(set.campaign.current().unwrap().act, 1, "{:?}", set.campaign.current().map(|s| s.step.zone));
    }

    #[test]
    fn earlier_sessions_are_kept_once_and_only_when_played() {
        let mut book = Book::default();
        let session = |start: &str, minutes: i64| {
            let mut s = SessionTracker::new(Game::Poe1);
            let at = LogTime::parse(start).unwrap();
            for (secs, payload) in [(0, "Generating level 60 area \"HideoutFelled\" with seed 1"), (1, ": You have entered Felled Hideout."), (minutes * 60, ": Trade accepted.")] {
                let t = log_time_plus(at, secs);
                s.feed(&sextant_log::parse_line(&format!("{:04}/{:02}/{:02} {:02}:{:02}:{:02} 1 abc [INFO Client 1] {payload}", t.year, t.month, t.day, t.hour, t.minute, t.second), Game::Poe1).unwrap());
            }
            s
        };
        // Sextant started and closed again: nothing worth keeping.
        book.keep_session(&session("2026/12/01 10:00:00", 2), None);
        assert!(book.earlier.is_empty());
        book.keep_session(&session("2026/12/02 10:00:00", 30), None);
        // The same session rebuilt from the log after a restart, and longer: listed once.
        book.keep_session(&session("2026/12/02 10:00:00", 40), None);
        assert_eq!(book.earlier.len(), 1);
        assert!(book.earlier[0].line.starts_with("Session 40m"), "{}", book.earlier[0].line);
        // The oldest go first.
        let new_year = LogTime::parse("2027/01/01 10:00:00").unwrap();
        for day in 0..EARLIER_SESSIONS as i64 + 3 {
            let t = log_time_plus(new_year, day * 86_400);
            book.keep_session(&session(&format!("{:04}/{:02}/{:02} 10:00:00", t.year, t.month, t.day), 30 + day), None);
        }
        assert_eq!(book.earlier.len(), EARLIER_SESSIONS);
        assert!(book.earlier.windows(2).all(|w| w[0].started < w[1].started));
        assert!(book.earlier.iter().all(|p| p.started.year == 2027));
        // Shown newest first, with the day.
        let rows = super::super::session::earlier_rows(&book.earlier);
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0].0, "Feb 2 10:00");
        // Forgetting the session's own log keeps them.
        book.reset_session();
        assert_eq!(book.earlier.len(), EARLIER_SESSIONS);
    }

    #[test]
    fn saved_state_older_than_the_tail_is_rebuilt() {
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        let mut set = Set::new(Game::Poe1);
        // A marker from before the part of the log that is still readable.
        set.book.marker = Some((LogTime::new(1999, 1, 1, 0, 0, 0), 1));
        let (how, _) = start_up(&mut set.trackers(), &events, true, false);
        assert_eq!(how, StartUp::Replayed(events.len()));
    }

    #[test]
    fn the_tracker_is_saved_without_its_history_and_gets_it_back() {
        let events = read_events(SAMPLE, Game::Poe1, StartAt::Beginning).unwrap();
        let mut set = Set::new(Game::Poe1);
        for ev in &events {
            set.trackers().feed(ev);
        }
        set.trades.ignore("SomeSpammer");
        let saved = Saved::of(None, &set.session, &set.level, &set.splits, &set.trades, &set.book);
        let text = serde_json::to_string(&saved).unwrap();
        assert!(!set.trades.history().is_empty());
        let bare: Saved = serde_json::from_str(&text).unwrap();
        assert!(bare.trades(&[]).unwrap().history().is_empty(), "the state file carries no history");
        let back = bare.trades(set.trades.history()).unwrap();
        assert_eq!(back.history(), set.trades.history());
        assert_eq!(back.requests(), set.trades.requests());
        assert!(back.is_ignored("somespammer"));
    }

    #[test]
    fn the_character_is_found_in_real_lines_of_both_games() {
        // Path of Exile 2: two characters level up; the one seen leaving the area is not ours.
        let events: Vec<LogEvent> = MISC
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let mut c = l.splitn(3, '\t');
                (c.next()? == "poe2").then(|| c.nth(1)).flatten()
            })
            .filter_map(|raw| parse_line(raw, Game::Poe2))
            .collect();
        assert!(events.iter().any(|e| matches!(e.kind, EventKind::LevelUp { .. })));
        let mut set = Set::new(Game::Poe2);
        for ev in &events {
            set.trackers().feed(ev);
        }
        let first = events.iter().find_map(|e| match &e.kind {
            EventKind::LevelUp { character, .. } => Some(character.clone()),
            _ => None,
        });
        assert_eq!(set.session.character().map(|c| c.name.clone()), first, "the first character seen levelling is followed");
        let names: Vec<&str> = set.book.candidates().iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&first.as_deref().unwrap()));
        // Every language of Path of Exile: the level-up line names class and level.
        for lang in languages() {
            let events = locale_events(lang);
            let Some((name, level)) = events.iter().find_map(|e| match &e.kind {
                EventKind::LevelUp { character, level, .. } => Some((character.clone(), *level)),
                _ => None,
            }) else {
                continue;
            };
            let mut set = Set::new(Game::Poe1);
            set.session.set_character(Some(name.clone()));
            set.level.set_character(Some(name.clone()));
            for ev in &events {
                set.trackers().feed(ev);
            }
            let c = set.book.chars.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("{lang}: {name} not listed"));
            assert!(c.played && c.level.is_some_and(|l| l >= level), "{lang}");
            assert_eq!(set.level.character().map(|c| c.name.as_str()), Some(name.as_str()), "{lang}");
        }
    }

    #[test]
    fn someone_seen_joining_is_not_offered_as_the_player() {
        let line = |payload: &str| parse_line(&format!("2026/12/07 10:00:00 1 abc [INFO Client 1] {payload}"), Game::Poe1).unwrap();
        let mut set = Set::new(Game::Poe1);
        for payload in [": Me (Witch) is now level 12", ": Friend (Ranger) is now level 30", ": Friend has left the area.", ": Stranger is a level 90 Deadeye in the Standard league and is currently playing in The Coast."] {
            set.trackers().feed(&line(payload));
        }
        let names: Vec<&str> = set.book.candidates().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["Me"], "a party member and a /whois target are not candidates");
        assert_eq!(set.book.extras.last_whois.as_ref().map(|w| w.0.as_str()), Some("Stranger"));
        assert_eq!(set.book.chars.iter().find(|c| c.name == "Stranger").unwrap().detail(), "level 90 Deadeye · Standard");
        // A party member who joins before ever levelling or dying is not offered either.
        let mut set = Set::new(Game::Poe1);
        for payload in [": Me (Witch) is now level 12", ": Pal has joined the area.", ": Pal (Ranger) is now level 31", ": Pal has been slain."] {
            set.trackers().feed(&line(payload));
        }
        let names: Vec<&str> = set.book.candidates().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["Me"]);
    }

    #[test]
    fn every_new_event_kind_reaches_the_session_log_or_a_counter() {
        let line = |payload: &str| parse_line(&format!("2026/12/07 10:00:00 1 abc [INFO Client 1] {payload}"), Game::Poe2).unwrap_or_else(|| panic!("unparsed: {payload}"));
        let mut set = Set::new(Game::Poe2);
        let payloads = [
            "Generating level 4 area \"G1_4\" with seed 2913",
            "[SCENE] Set Source [The Grelwood]",
            ": Me (Huntress) is now level 3",
            ": Me has committed suicide.",
            ": Me is a level 3 Huntress in the Standard league and is currently playing in The Grelwood.",
            ": You have played for 1 hour, 11 minutes, and 42 seconds.",
            ": Your character was created 18 days, 22 hours, 5 minutes, and 2 seconds ago.",
            ": You have died 263 times.",
            ": You have killed 1234 monsters.",
            ": More than 50 monsters remain.",
            "Una: The Grelwood is no place for the unwary.",
            "Successfully allocated passive skill id: spells1, name: Spell Damage",
            ": You have received 2 Passive Skill Points.",
            "Spawning discoverable Hideout",
            "Closing game gracefully",
        ];
        for (i, payload) in payloads.iter().enumerate() {
            let before = (set.book.feed.len(), set.book.feed.back().cloned());
            let ev = line(payload);
            set.trackers().feed(&ev);
            let after = (set.book.feed.len(), set.book.feed.back().cloned());
            if matches!(ev.kind, EventKind::SceneSource { .. }) {
                // The area table already knew this name; the scene line confirms the same entry.
                assert!(after.1.as_ref().is_some_and(|l| l.area && l.text.contains("The Grelwood")), "{after:?}");
                continue;
            }
            assert_ne!(before, after, "event {i} ({payload}) left no trace in the session log");
        }
        let text: Vec<&str> = set.book.feed.iter().map(|l| l.text.as_str()).collect();
        assert!(text.iter().any(|t| t.starts_with("Entered The Grelwood")), "{text:?}");
        assert_eq!(set.book.extras.passives_allocated, 1);
        assert_eq!(set.book.extras.points, 2);
        assert!(set.book.extras.character_age.is_some());
        let sum = set.session.summary(None);
        assert_eq!((sum.total_deaths, sum.total_kills, sum.played_secs), (Some(263), Some(1234), Some(4302)));
        assert_eq!(sum.deaths, 1, "a suicide is a death");
        assert!(sum.paused, "the exit line stops the clock");
    }

    #[test]
    fn clients_in_other_languages_are_recognised_and_supported_ones_are_not() {
        // No real Japanese or Chinese line is available (see testdata/log/README.md); these two
        // are written for the test in the shape of the client's system messages.
        let head = "2026/12/07 10:00:00 1 abc [INFO Client 1] ";
        let japanese = [format!("{head}: エリアに入りました。"), format!("{head}: トレードが成立しました。")];
        assert_eq!(unsupported_language(japanese.iter().map(String::as_str), Game::Poe1), Some("Japanese"));
        let chinese = [format!("{head}: 你已進入：獅眼守望。"), format!("{head}: 交易完成。")];
        assert_eq!(unsupported_language(chinese.iter().map(String::as_str), Game::Poe1), Some("Chinese"));
        // Made up as well: the wording of the Turkish client, new in 1.0, is not known here.
        let turkish = [format!("{head}: Foo (Druid) artık 12. seviye."), format!("{head}: Takas kabul edildi. Teşekkürler."), format!("{head}: Bölgeye giriş yaptınız.")];
        assert_eq!(unsupported_language(turkish.iter().map(String::as_str), Game::Poe2), Some("Turkish"));
        // A player chatting in Japanese on an English client is not a Japanese client.
        let chat = [format!("{head}#SomePlayer: こんにちは"), format!("{head}@From Other: ありがとう"), format!("{head}: You have entered The Coast.")];
        assert_eq!(unsupported_language(chat.iter().map(String::as_str), Game::Poe1), None);
        // Nor is an English client a Turkish one because a Turkish player passes by.
        let names = ["Işık has joined the area.", "Işık has been slain.", "Işık has left the area.", "Işık (Witch) is now level 9"].map(|t| format!("{head}: {t}"));
        assert_eq!(unsupported_language(names.iter().map(String::as_str), Game::Poe2), None);
        // Every real line of the eight supported languages, Korean included.
        let real: Vec<&str> = LOCALES.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.splitn(3, '\t').nth(2)).collect();
        assert_eq!(unsupported_language(real.iter().copied(), Game::Poe1), None);
    }

    #[test]
    fn spans_read_like_the_game_writes_them() {
        assert_eq!(long_span(4302), "1 hour 11 minutes");
        assert_eq!(long_span(59), "0 minutes");
        assert_eq!(long_span(86_400 * 18 + 3600 * 22), "18 days 22 hours");
    }
}
