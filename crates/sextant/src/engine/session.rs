//! The session: the HUD's session card, Tools → Session, and the commands that pause, restart
//! and re-target it. Everything here reads the trackers that [`super::logwatch`] keeps fed.

use std::time::SystemTime;

use sextant_core::Game;
use sextant_log::{AreaKind, EventKind, LogEvent, LogTime, MapRun, SessionTracker, Splits};

use super::Engine;
use super::guide::act_label;
use super::listing::{fmt_clock, fmt_span};
use super::logwatch::{clock, day_clock, long_span};
use crate::ui::model::*;
use crate::ui::panel::Tab;

/// The Tools sections this module and the trade module fill.
pub const SECTION_GUIDE: usize = 3;
pub const SECTION_SESSION: usize = 4;
pub const SECTION_TRADES: usize = 5;

pub fn monsters_text(count: u32, more_than: bool) -> String {
    match (more_than, count) {
        (true, _) => format!("More than {count} monsters remain"),
        (false, 1) => "1 monster remains".to_owned(),
        (false, _) => format!("{count} monsters remain"),
    }
}

/// `T16 Mesa`, or `Mesa (level 70)` when the level is below the first tier.
fn map_label(run: &MapRun) -> String {
    match run.tier {
        Some(t) => format!("T{t} {}", run.name),
        None if run.level > 0 => format!("{} (level {})", run.name, run.level),
        None => run.name.clone(),
    }
}

pub(super) fn map_row(run: &MapRun, live: i64) -> MapRow {
    let mut notes = Vec::new();
    if run.deaths > 0 {
        notes.push(Tag::new(if run.deaths == 1 { "1 death".to_owned() } else { format!("{} deaths", run.deaths) }, Tone::Bad));
    }
    if let Some(k) = run.kills {
        notes.push(Tag::new(if k == 1 { "1 kill".to_owned() } else { format!("{k} kills") }, Tone::Neutral));
    }
    if run.entries > 1 {
        notes.push(Tag::new(format!("entered {}×", run.entries), Tone::Neutral));
    }
    if run.side_areas > 0 {
        notes.push(Tag::new(format!("{} side area{} · {}", run.side_areas, if run.side_areas == 1 { "" } else { "s" }, fmt_span(run.side_secs)), Tone::Info));
    }
    if run.hideout_discoverable {
        notes.push(Tag::new("Hideout to discover", Tone::Accent));
    }
    let mut detail = format!("level {} · seed {}", run.level, run.seed);
    if !run.speakers.is_empty() {
        detail.push_str(&format!(" · heard: {}", run.speakers.join(", ")));
    }
    MapRow {
        name: run.name.clone(),
        tier: run.tier.map(|t| format!("T{t}")).unwrap_or_else(|| format!("L{}", run.level)),
        started: clock(run.started),
        duration: fmt_clock(run.secs + live),
        notes,
        detail,
    }
}

/// The session's maps as CSV, oldest first.
pub fn maps_csv(runs: &[MapRun]) -> String {
    let mut out = String::from("started,map,area_id,tier,level,seconds,side_areas,side_seconds,entries,deaths,kills,hideout,seed,speakers\n");
    let quote = |s: &str| if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_owned() };
    for r in runs {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            r.started,
            quote(&r.name),
            quote(&r.area_id),
            r.tier.map(|t| t.to_string()).unwrap_or_default(),
            r.level,
            r.secs,
            r.side_areas,
            r.side_secs,
            r.entries,
            r.deaths,
            r.kills.map(|k| k.to_string()).unwrap_or_default(),
            r.hideout_discoverable,
            r.seed,
            quote(&r.speakers.join("; ")),
        ));
    }
    out
}

/// Campaign act rows: label, when reached on the run clock, time spent.
fn split_rows(game: Game, splits: &Splits, now: Option<LogTime>) -> Vec<(String, String, String)> {
    splits
        .act_durations(now)
        .into_iter()
        .map(|(act, secs)| {
            let at = splits.secs_to_act(act).map(fmt_clock).unwrap_or_default();
            (act_label(game, act), at, fmt_clock(secs))
        })
        .collect()
}

fn ago(t: SystemTime) -> String {
    match SystemTime::now().duration_since(t) {
        Ok(d) if d.as_secs() < 2 => "just now".to_owned(),
        Ok(d) => format!("{} ago", fmt_span(d.as_secs() as i64)),
        Err(_) => "just now".to_owned(),
    }
}

impl Engine {
    /// Rebuilds the campaign guide and session widget.
    pub(super) fn refresh_hud(&mut self) {
        let hud = self.cfg.hud.clone();
        if self.hud_hidden || !(hud.guide || hud.session) {
            self.ui.set_hud_visible(false);
            return;
        }
        let game = self.active;
        let show_game = self.cfg.general.game == crate::config::GameChoice::Both;
        let show_guide = hud.guide && self.guide_in_area(game);
        let mut view = HudView { poe2: self.g(game).game == Game::Poe2, show_game, show_guide, show_session: hud.session, ..HudView::default() };
        if show_guide {
            self.hud_guide(&mut view);
        }
        if hud.session {
            self.hud_session(&mut view);
        }
        self.ui.update_hud(move |s| s.view = view);
        self.refresh_visibility();
    }

    /// The session card: every line has its own switch in settings; what is switched off (and
    /// everything that does not fit a small card) is in Tools → Session.
    fn hud_session(&self, view: &mut HudView) {
        let game = self.active;
        let hud = &self.cfg.hud;
        let ctx = self.g(game);
        let now = self.log_now(game);
        let sum = ctx.session.summary(now);
        // Time since the clock last moved that the totals count (held at the stale limit).
        let live = sum.live_secs;
        view.timer = self.stopwatch.view();
        view.paused = sum.paused && sum.started.is_some();
        if hud.area
            && let Some(area) = &sum.current_area
        {
            view.area = match area.level {
                Some(l) if l > 0 => format!("{} · level {l}", area.name),
                _ => area.name.clone(),
            };
            if area.kind != AreaKind::Unknown {
                view.area_kind = area.kind.label().to_owned();
            }
            view.area_time = fmt_clock(area.secs);
        }
        if hud.away {
            let away = ctx.tracker.away();
            if away.afk || sum.afk {
                view.away.push(Tag::new("AFK", Tone::Warn));
            }
            if away.dnd {
                view.away.push(Tag::new("Do Not Disturb", Tone::Bad));
            }
        }
        if hud.map_timer && sum.current_area.as_ref().is_some_and(|a| matches!(a.kind, AreaKind::Map | AreaKind::SideArea)) {
            // The run the clock counts for: a map entered again or a side area is not
            // necessarily the newest run.
            if let Some(run) = ctx.session.current_run_index().map(|i| &ctx.session.map_runs()[i]) {
                view.map = Some((map_label(run), fmt_clock(run.secs + live)));
            }
        }
        if hud.monsters
            && let Some((count, more)) = sum.monsters_remaining
        {
            view.monsters = monsters_text(count, more);
        }
        if hud.level {
            if let Some(c) = ctx.level.character() {
                let mut line = if c.class.is_empty() { format!("Level {}", c.level) } else { format!("Level {} {}", c.level, c.class) };
                if let Some(league) = ctx.level.league() {
                    line.push_str(&format!(" · {league}"));
                }
                if let Some(secs) = ctx.level.secs_at_current_level(now.or(ctx.last_log)).filter(|s| *s >= 60) {
                    line.push_str(&format!(" · {} at this level", fmt_span(secs)));
                }
                view.level = line;
            } else if let Some(l) = sum.character_level {
                view.level = format!("Level {l}");
            }
        }
        if hud.xp {
            // Towns and hideouts have a monster level too, but nothing to kill.
            let fighting = sum.current_area.as_ref().is_some_and(|a| !matches!(a.kind, AreaKind::Town | AreaKind::Hideout));
            if let (true, Some(m), Some(note)) = (fighting, ctx.level.xp_multiplier(), ctx.level.xp_note())
                && m < 0.995
            {
                view.xp_note = note;
                view.xp_penalty = m < 0.75;
            }
        }
        if hud.splits && ctx.splits.started().is_some() {
            let campaign = sum.current_area.as_ref().is_some_and(|a| matches!(a.kind, AreaKind::Campaign | AreaKind::Town | AreaKind::Boss));
            if let Some(total) = ctx.splits.total_secs(now).filter(|_| campaign || ctx.splits.finished().is_none() && !ctx.campaign.finished() && ctx.campaign.position() > 0) {
                if let Some((act, secs)) = ctx.splits.act_durations(now).last().copied().filter(|_| ctx.splits.finished().is_none()) {
                    view.splits.push((format!("Act {act}"), fmt_clock(secs)));
                }
                view.splits.push((if ctx.splits.finished().is_some() { "Campaign complete".to_owned() } else { "Campaign".to_owned() }, fmt_clock(total)));
            }
        }
        if hud.stats {
            if sum.started.is_some() {
                view.stats.push(("Session".into(), fmt_span(sum.duration_secs)));
            }
            if sum.maps_entered > 0 {
                view.stats.push(("Maps".into(), sum.maps_entered.to_string()));
                if let Some(v) = sum.maps_per_hour {
                    view.stats.push(("Maps / hour".into(), format!("{v:.1}")));
                }
                if let Some(v) = sum.avg_map_secs {
                    view.stats.push(("Average map".into(), fmt_span(v as i64)));
                }
            }
            view.stats.push(("Deaths".into(), if sum.party_deaths > 0 { format!("{} (+{} party)", sum.deaths, sum.party_deaths) } else { sum.deaths.to_string() }));
            if sum.levels_gained > 0 {
                view.stats.push(("Levels".into(), format!("+{}", sum.levels_gained)));
            }
        }
    }

    /// Tools → Session.
    pub(super) fn session_panel_view(&self, game: Game) -> SessionPanelView {
        let ctx = self.g(game);
        let now = self.log_now(game);
        let sum = ctx.session.summary(now);
        let book = &ctx.log.book;
        let live = sum.live_secs;
        let pinned = self.configured_character(game);
        let followed = ctx.session.character().map(|c| c.name.clone());
        let mut view = SessionPanelView { pinned: pinned.is_some(), paused: sum.paused, summary: summary_line(&sum), earlier: earlier_rows(&book.earlier), ..SessionPanelView::default() };
        view.character = match &sum.character {
            Some(c) => {
                let mut text = c.name.clone();
                match (c.level, &c.class) {
                    (Some(l), Some(class)) => text.push_str(&format!(" · level {l} {class}")),
                    (Some(l), None) => text.push_str(&format!(" · level {l}")),
                    (None, Some(class)) => text.push_str(&format!(" · {class}")),
                    (None, None) => {}
                }
                if let Some(league) = c.league.as_deref().or(ctx.level.league()) {
                    text.push_str(&format!(" · {league}"));
                }
                text
            }
            None => "No character yet".to_owned(),
        };
        view.character_note = match (&pinned, &sum.character) {
            (Some(name), Some(c)) if c.level.is_none() && c.class.is_none() => format!("Set to {name}; the log has not shown this character levelling up or dying yet."),
            (Some(_), _) => "Set by you. Deaths, level-ups and the guide follow this character only.".to_owned(),
            (None, Some(_)) => "Picked up from the log (the first character seen levelling up or dying since the last login). Pin it if a party member was picked instead.".to_owned(),
            (None, None) => "The log names a character when it levels up, dies or is asked about with /whois. Until then deaths and levels cannot be told apart from a party member's.".to_owned(),
        };
        view.candidates = book.candidates().into_iter().take(10).map(|c| (c.name.clone(), c.detail(), Some(&c.name) == followed.as_ref())).collect();
        if let Some(area) = &sum.current_area {
            view.area = format!("{}{} · {} · {}", area.name, area.level.filter(|l| *l > 0).map(|l| format!(" (level {l})")).unwrap_or_default(), area.kind.label(), fmt_clock(area.secs));
            if area.afk_secs > 0 {
                view.area.push_str(&format!(" · {} AFK", fmt_span(area.afk_secs)));
            }
        }
        let mut totals: Vec<(String, String)> = Vec::new();
        let mut put = |k: &str, v: String| totals.push((k.to_owned(), v));
        if let Some(t) = sum.started {
            put("Started", day_clock(t));
        }
        put("Active time", fmt_span(sum.duration_secs));
        if sum.afk_secs > 0 {
            put("AFK time", fmt_span(sum.afk_secs));
            put("Active + AFK", fmt_span(sum.wall_secs));
        }
        put("Areas entered", sum.areas_entered.to_string());
        if let Some(v) = sum.areas_per_hour {
            put("Areas / hour", format!("{v:.1}"));
        }
        put("Maps", sum.maps_entered.to_string());
        if let Some(v) = sum.maps_per_hour {
            put("Maps / hour", format!("{v:.1}"));
        }
        if let Some(v) = sum.avg_map_secs {
            put("Average map", fmt_span(v as i64));
        }
        if sum.secs_in_side_areas > 0 {
            put("In side areas", fmt_span(sum.secs_in_side_areas));
        }
        if sum.secs_in_endgame_content > 0 {
            put("Lab, Heist, Delve, bosses", fmt_span(sum.secs_in_endgame_content));
        }
        put("Deaths", sum.deaths.to_string());
        if sum.party_deaths > 0 {
            put("Party deaths", sum.party_deaths.to_string());
        }
        put("Levels gained", sum.levels_gained.to_string());
        if let Some((count, more)) = sum.monsters_remaining {
            put("Monsters remaining", monsters_text(count, more));
        }
        if let Some(v) = sum.played_secs {
            put("/played", long_span(v));
        }
        if let Some(v) = book.extras.character_age {
            put("/age", long_span(v));
        }
        if let Some(v) = sum.total_deaths {
            put("/deaths", grouped(u64::from(v)));
        }
        if let Some(v) = sum.total_kills {
            put("/kills", grouped(v));
        }
        let x = &book.extras;
        if x.passives_allocated + x.passives_refunded > 0 {
            put("Passives", if x.passives_refunded > 0 { format!("{} allocated, {} refunded", x.passives_allocated, x.passives_refunded) } else { format!("{} allocated", x.passives_allocated) });
        }
        if x.points + x.weapon_points > 0 {
            put("Points received", if x.weapon_points > 0 { format!("{} passive, {} weapon set", x.points, x.weapon_points) } else { x.points.to_string() });
        }
        if x.trades_cancelled > 0 {
            put("Trades cancelled", x.trades_cancelled.to_string());
        }
        if x.logins > 1 {
            put("Logins", x.logins.to_string());
        }
        if let Some((who, text)) = &x.last_whois {
            put("Last /whois", format!("{who}: {}", text.split_once(": ").map(|(_, t)| t).unwrap_or(text)));
        }
        view.totals = totals;
        let total = sum.duration_secs.max(1) as f32;
        view.by_kind = sum.secs_by_kind.iter().map(|(kind, secs)| (kind.label().to_owned(), fmt_span(*secs), *secs as f32 / total)).collect();

        // Level.
        let mut level: Vec<(String, String)> = Vec::new();
        if let Some(c) = ctx.level.character() {
            level.push(("Level".into(), if c.class.is_empty() { c.level.to_string() } else { format!("{} {}", c.level, c.class) }));
            if let Some(league) = ctx.level.league() {
                level.push(("League".into(), league.to_owned()));
            }
            if let Some(secs) = ctx.level.secs_at_current_level(now.or(ctx.last_log)) {
                level.push(("At this level".into(), fmt_span(secs)));
            }
            if let Some(avg) = ctx.level.avg_secs_per_level(5) {
                level.push(("Last levels, each".into(), fmt_span(avg as i64)));
            }
            level.push(("Levels since tracking".into(), ctx.level.levels_gained().to_string()));
            level.push(("Deaths since tracking".into(), ctx.level.deaths().to_string()));
            if let (Some(area), Some(m)) = (ctx.level.area_level(), ctx.level.xp_multiplier()) {
                // Nobody has measured Path of Exile 2's penalty again since 1.0.
                let about = if game == Game::Poe2 && m < 0.995 { "≈ " } else { "" };
                level.push(("Experience here".into(), format!("{about}{:.0}% at area level {area}", m * 100.0)));
                let best = sextant_log::progress::best_areas(game, c.level);
                level.push((if best.percent >= 100 { "Full experience" } else { "Most experience" }.into(), best.to_string()));
            }
            if let Some(note) = ctx.level.xp_note() {
                view.xp_note = note;
                view.xp_penalty = ctx.level.xp_multiplier().is_some_and(|m| m < 0.75);
            }
        }
        view.level = level;
        let records = ctx.level.history();
        view.levels = ctx
            .session
            .level_history()
            .iter()
            .rev()
            .map(|l| {
                let took = records.iter().find(|r| r.level == l.level && r.reached == l.time).and_then(|r| r.secs_at_previous).map(|s| format!("{} at level {}", fmt_span(s), l.level.saturating_sub(1))).unwrap_or_default();
                let place = l.area_id.as_deref().map(|id| sextant_log::area_name(game, id).0).unwrap_or_default();
                (format!("{} · {}", l.level, l.class), format!("{}{}", clock(l.time), if place.is_empty() { String::new() } else { format!(" · {place}") }), took)
            })
            .collect();

        // Maps, newest first; the running one keeps counting.
        let runs = ctx.session.map_runs();
        let running = ctx.session.current_run_index();
        view.maps = runs.iter().enumerate().rev().map(|(i, r)| map_row(r, if running == Some(i) { live } else { 0 })).collect();
        view.maps_csv = maps_csv(runs);

        view.splits = split_rows(game, &ctx.splits, now);
        view.splits_total = match (ctx.splits.total_secs(now), ctx.splits.finished()) {
            (Some(t), Some(_)) => format!("Campaign finished in {}", fmt_clock(t)),
            (Some(t), None) => format!("{} since the first area", fmt_clock(t)),
            _ => String::new(),
        };

        view.feed = book.feed.iter().rev().take(200).map(|l| (clock(l.time), l.text.clone(), l.tone())).collect();
        view.feed_all = book.feed_with_chatter().into_iter().rev().take(400).map(|l| (clock(l.time), l.text.clone(), l.tone())).collect();
        view.chatter = book.chatter.len();

        // The file itself.
        let log = &ctx.log;
        let mut facts: Vec<(String, String)> = Vec::new();
        match (&log.location, &log.status) {
            (Some(loc), Some(st)) => {
                facts.push(("File".into(), loc.path.display().to_string()));
                view.log_path = loc.path.display().to_string();
                facts.push(("State".into(), if st.last_error.is_some() { "cannot be read".into() } else if !st.open { "not created yet".into() } else if st.caught_up { "following".into() } else { "reading the backlog".into() }));
                if let Some(e) = &st.last_error {
                    facts.push(("Error".into(), e.clone()));
                }
                if let Some(t) = st.last_line_time.or(ctx.last_log) {
                    facts.push(("Last line".into(), match st.last_new_data {
                        Some(at) => format!("{} · {}", day_clock(t), ago(at)),
                        None => day_clock(t),
                    }));
                }
                facts.push(("Read".into(), format!("{} {}, {} understood · {:.1} MB read", st.lines, if st.lines == 1 { "line" } else { "lines" }, st.events, st.position as f64 / 1_048_576.0)));
                facts.push(("Watching via".into(), if st.notify { "file notifications".into() } else { "checking twice a second".into() }));
                if st.rotations > 0 {
                    facts.push(("Replaced".into(), format!("{}× since Sextant started", st.rotations)));
                }
            }
            _ => facts.push(("File".into(), "Client.txt has not been found; Settings → System says where Sextant looked.".into())),
        }
        if !log.start.is_empty() {
            facts.push(("At start-up".into(), log.start.clone()));
        }
        view.log = facts;
        if let Some(language) = log.language {
            view.log_warning = format!("This log is written by a {language} client, which Sextant cannot read beyond area changes: no trade cards, level-ups, deaths or AFK/DND.");
        }
        view
    }

    /// Pushes the Guide, Session and Trades sections of the panel, while one of them is open.
    ///
    /// The panel shows the active game; while it is hidden nothing is built, and views that
    /// did not change are not sent again.
    pub(super) fn refresh_log_panel(&mut self) {
        if !self.ui.panel_shown() {
            return;
        }
        let game = self.active;
        let views = Box::new((self.guide_panel_view(game), self.session_panel_view(game), self.trades_panel_view(game)));
        if self.logs.panel.as_ref() == Some(&views) {
            return;
        }
        self.logs.panel = Some(views.clone());
        self.ui.update_panel(move |s| {
            let (guide, session, trades) = *views;
            s.logs.set_guide(guide);
            s.logs.session = session;
            s.logs.trades = trades;
        });
    }

    /// The panel opened one of the three sections: fill it now rather than at the next tick.
    pub(super) fn log_panel(&mut self, _open: bool) {
        self.logs.panel = None;
        self.refresh_log_panel();
    }

    /// `sextant show guide|session|trades`, the HUD's buttons and the actions.
    pub(super) fn show_log_section(&mut self, section: usize) {
        self.ui.update_panel(move |s| {
            s.tab = Tab::Tools;
            s.tools_section = section;
        });
        self.show_panel(false);
        self.logs.panel = None;
        self.refresh_log_panel();
    }

    pub(super) fn session_pause(&mut self, pause: bool) {
        let game = self.active;
        let now = self.log_now(game);
        let ctx = self.g_mut(game);
        let Some(now) = now.or(ctx.session.last_event()) else {
            return self.toast("There is no session yet: the game log has not been read.", Tone::Warn, 4);
        };
        ctx.log.book.paused = pause;
        if pause {
            ctx.session.pause(now);
            ctx.log.book.say(now, "Session paused", Tone::Neutral);
        } else {
            // The clock starts again with the next event; this one changes nothing else.
            resume(&mut ctx.session, now);
            ctx.last_log = Some(now);
            ctx.last_log_at = Some(std::time::Instant::now());
            ctx.log.book.say(now, "Session resumed", Tone::Neutral);
        }
        ctx.log.touch();
        self.refresh_hud();
        self.refresh_log_panel();
        // The HUD's session card shows the pause; without it the hotkey still answers.
        if !(self.ui.hud_shown() && self.cfg.hud.session) {
            self.toast(if pause { "Session paused" } else { "Session resumed" }, Tone::Neutral, 3);
        }
    }

    /// A new session from now on: totals, map history and the log view start over. The
    /// character's level history and the guide are not part of a session and stay.
    pub(super) fn session_reset(&mut self) {
        let game = self.active;
        let now = self.log_now(game);
        let character = self.configured_character(game);
        let ctx = self.g_mut(game);
        let here = ctx.session.current_area().cloned();
        let afk = ctx.session.summary(None).afk;
        // What is known about the character carries over; a guess stays a guess, so a new
        // character after the reset is still followed.
        ctx.log.book.keep_session(&ctx.session, now);
        let mut fresh = ctx.session.clone();
        fresh.new_session();
        fresh.set_character(character);
        // The character is still standing where it was.
        if let (Some(now), Some(area)) = (now.or(ctx.last_log), here) {
            if let (Some(id), Some(seed)) = (area.area_id.clone(), area.seed) {
                fresh.feed(&LogEvent { time: now, game, kind: EventKind::AreaGenerated { level: area.level.unwrap_or(0), area_id: id, seed } });
            }
            fresh.feed(&LogEvent { time: now, game, kind: EventKind::AreaEntered { area: area.name } });
            if afk {
                fresh.feed(&LogEvent { time: now, game, kind: EventKind::AfkMode { on: true, autoreply: None } });
            }
            ctx.last_log = Some(now);
            ctx.last_log_at = Some(std::time::Instant::now());
        }
        ctx.session = fresh;
        ctx.log.book.reset_session();
        ctx.log.book.paused = false;
        if let Some(now) = ctx.last_log {
            ctx.log.book.say(now, "New session started", Tone::Accent);
        }
        ctx.log.touch();
        self.toast("New session started", Tone::Neutral, 3);
        self.refresh_hud();
        self.refresh_log_panel();
    }

    /// Forgets the earlier sessions of the active game.
    pub(super) fn earlier_sessions_clear(&mut self) {
        let game = self.active;
        let ctx = self.g_mut(game);
        ctx.log.book.earlier.clear();
        ctx.log.touch();
        self.refresh_log_panel();
    }

    pub(super) fn splits_reset(&mut self) {
        let game = self.active;
        let ctx = self.g_mut(game);
        ctx.splits.reset();
        ctx.log.touch();
        self.toast("Act splits cleared; they start again with the next campaign area", Tone::Neutral, 4);
        self.refresh_hud();
        self.refresh_log_panel();
    }

    /// Pins the character of the active game (or goes back to following the log).
    pub(super) fn set_character(&mut self, name: Option<String>) {
        let game = self.active;
        let name = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        match game {
            Game::Poe1 => self.cfg.general.poe1_character = name,
            Game::Poe2 => self.cfg.general.poe2_character = name,
        }
        if let Err(e) = self.cfg.save() {
            self.toast(format!("Cannot save settings: {e}"), Tone::Bad, 5);
        }
        let cfg = self.cfg.clone();
        self.ui.update_settings(move |s| s.set_config(cfg));
        self.apply_character(game);
        self.sync_guide(game);
        self.build_level_changed(game);
        self.refresh_hud();
        self.refresh_log_panel();
    }
}

/// `n` with a comma between each three digits: 1,204,311.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The session on one line, to paste into a chat: time played, maps and their pace, deaths,
/// levels and who played. Empty before the session has any time.
pub fn summary_line(sum: &sextant_log::SessionSummary) -> String {
    if sum.duration_secs <= 0 {
        return String::new();
    }
    let plural = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = vec![format!("Session {}", fmt_span(sum.duration_secs))];
    if sum.maps_entered > 0 {
        let mut maps = plural(sum.maps_entered, "map", "maps");
        let pace: Vec<String> = [sum.maps_per_hour.map(|v| format!("{v:.1} an hour")), sum.avg_map_secs.map(|v| format!("{} each", fmt_span(v as i64)))].into_iter().flatten().collect();
        if !pace.is_empty() {
            maps.push_str(&format!(" ({})", pace.join(", ")));
        }
        parts.push(maps);
    } else if sum.areas_entered > 0 {
        parts.push(plural(sum.areas_entered, "area", "areas"));
    }
    parts.push(plural(sum.deaths, "death", "deaths"));
    if sum.levels_gained > 0 {
        parts.push(format!("+{}", plural(sum.levels_gained, "level", "levels")));
    }
    if let Some(c) = &sum.character {
        parts.push(match (c.level, &c.class) {
            (Some(l), Some(class)) => format!("{}, level {l} {class}", c.name),
            (Some(l), None) => format!("{}, level {l}", c.name),
            _ => c.name.clone(),
        });
    }
    parts.join(" · ")
}

/// Earlier sessions shown in the Session tab.
const EARLIER_ROWS: usize = 10;

/// The newest earlier sessions: when each started, and the session on one line.
pub fn earlier_rows(earlier: &[super::logwatch::PastSession]) -> Vec<(String, String)> {
    earlier
        .iter()
        .rev()
        .take(EARLIER_ROWS)
        .map(|p| (day_clock(p.started), p.line.clone()))
        .collect()
}

/// Starts a paused session clock at `now`, counting nothing of the pause.
pub fn resume(session: &mut SessionTracker, now: LogTime) {
    session.resume(now);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_log::parse_line;

    fn line(clock: &str, payload: &str) -> LogEvent {
        parse_line(&format!("2026/12/07 {clock} 1 abc [INFO Client 1] {payload}"), Game::Poe1).unwrap_or_else(|| panic!("unparsed: {payload}"))
    }

    fn mapping() -> SessionTracker {
        let mut s = SessionTracker::new(Game::Poe1);
        s.set_character(Some("Me".into()));
        for (clock, payload) in [
            ("10:00:00", "Generating level 60 area \"HideoutCelestial\" with seed 1"),
            ("10:00:00", ": You have entered Celestial Hideout."),
            ("10:01:00", "Generating level 83 area \"MapWorldsMesa\" with seed 77"),
            ("10:01:00", ": You have entered Mesa."),
            ("10:03:00", ": Me has been slain."),
        ] {
            s.feed(&line(clock, payload));
        }
        s
    }

    #[test]
    fn a_pause_stops_the_clock_and_a_resume_counts_from_there() {
        let mut s = mapping();
        let t = |h, m, sec| LogTime::new(2026, 12, 7, h, m, sec);
        assert_eq!(s.summary(Some(t(10, 4, 0))).secs_in_maps, 180);
        s.pause(t(10, 4, 0));
        let paused = s.summary(Some(t(10, 30, 0)));
        assert!(paused.paused);
        assert_eq!(paused.secs_in_maps, 180, "nothing is counted while paused");
        resume(&mut s, t(10, 30, 0));
        let after = s.summary(Some(t(10, 31, 0)));
        assert!(!after.paused);
        assert_eq!(after.secs_in_maps, 240, "the break is not counted, the minute after it is");
        assert_eq!(after.deaths, 1);
        assert_eq!(after.maps_entered, 1);
        assert_eq!(after.current_area.as_ref().map(|a| a.name.as_str()), Some("Mesa"), "resuming does not move the character");
    }

    #[test]
    fn a_resume_after_a_quiet_spell_keeps_what_the_clock_showed() {
        let mut s = mapping();
        let t = |h, m, sec| LogTime::new(2026, 12, 7, h, m, sec);
        // Quiet since 10:03; the live clock stopped at the stale limit (10:13).
        let shown = s.summary(Some(t(10, 40, 0))).secs_in_maps;
        assert_eq!(shown, 120 + 600);
        resume(&mut s, t(10, 40, 0));
        assert_eq!(s.summary(Some(t(10, 40, 0))).secs_in_maps, shown, "resuming neither adds the break nor takes back what was shown");
        assert_eq!(s.summary(Some(t(10, 41, 0))).secs_in_maps, shown + 60);
    }

    #[test]
    fn the_map_list_keeps_every_field_of_a_run() {
        let s = mapping();
        let runs = s.map_runs();
        assert_eq!(runs.len(), 1);
        let row = map_row(&runs[0], 30);
        assert_eq!((row.name.as_str(), row.tier.as_str(), row.started.as_str()), ("Mesa", "T16", "10:01"));
        assert_eq!(row.duration, "02:30", "the running map counts the time since the last line");
        assert!(row.notes.iter().any(|t| t.text == "1 death"));
        assert!(row.detail.contains("level 83") && row.detail.contains("seed 77"));
        assert_eq!(map_label(&runs[0]), "T16 Mesa");
        let csv = maps_csv(runs);
        let mut lines = csv.lines();
        assert_eq!(lines.next().unwrap().split(',').count(), 14);
        let data: Vec<&str> = lines.next().unwrap().split(',').collect();
        assert_eq!(data.len(), 14);
        assert_eq!((data[1], data[2], data[3], data[4], data[5], data[9]), ("Mesa", "MapWorldsMesa", "16", "83", "120", "1"));
    }

    #[test]
    fn the_session_reads_as_one_line_to_share() {
        let s = mapping();
        let sum = s.summary(Some(LogTime::new(2026, 12, 7, 10, 4, 0)));
        assert_eq!(summary_line(&sum), "Session 4m 0s · 1 map (15.0 an hour, 3m 0s each) · 1 death · Me");
        assert_eq!(summary_line(&SessionTracker::new(Game::Poe1).summary(None)), "", "nothing played, nothing to share");
        assert_eq!((grouped(0), grouped(999), grouped(1000), grouped(1_204_311)), ("0".into(), "999".into(), "1,000".into(), "1,204,311".into()));
    }

    #[test]
    fn monsters_remaining_reads_like_the_game() {
        assert_eq!(monsters_text(50, true), "More than 50 monsters remain");
        assert_eq!(monsters_text(1, false), "1 monster remains");
        assert_eq!(monsters_text(12, false), "12 monsters remain");
    }
}
