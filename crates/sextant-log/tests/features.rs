//! Behaviour of the trackers and of the line kinds for which no raw sample could be obtained
//! (their formats are taken from other tools' parsers, see `testdata/log/README.md`). Lines in
//! this file are composed for the test, not real log excerpts.

use sextant_log::{
    AreaKind, Bandit, CampaignProgress, EventKind, Game, GuideStore, LevelTracker, LogEvent, LogTime, ReplayScope, RouteOptions, SessionTracker, Splits, TradeChange, TradeTracker,
    area_recipes, class_start_gems, gem, kill_waypoints, layout_images, parse_line, quest, quests, route, steps_for,
};

fn ev(game: Game, clock: &str, payload: &str) -> LogEvent {
    let (day, clock) = clock.split_once(' ').unwrap_or(("2026/12/07", clock));
    parse_line(&format!("{day} {clock} 1 cff945b9 [INFO Client 1] {payload}"), game).unwrap_or_else(|| panic!("unparsed: {payload}"))
}

fn p1(clock: &str, payload: &str) -> LogEvent {
    ev(Game::Poe1, clock, payload)
}

fn generated(level: u32, id: &str, seed: u64) -> String {
    format!("Generating level {level} area \"{id}\" with seed {seed}")
}

fn t(clock: &str) -> LogTime {
    p1(clock, ": Trade accepted.").time
}

#[test]
fn line_kinds_known_from_other_tools_parsers() {
    let kind = |game, payload: &str| ev(game, "10:00:00", payload).kind;
    assert_eq!(kind(Game::Poe1, ": Bob has committed suicide."), EventKind::Suicide { character: "Bob".into() });
    assert_eq!(kind(Game::Poe1, ": You have killed 1,234 monsters."), EventKind::KillCount { kills: 1234 });
    // Separators are read the same way in the /deaths reply.
    assert_eq!(kind(Game::Poe1, ": You have died 1,263 times."), EventKind::DeathCount { deaths: 1263 });
    assert_eq!(kind(Game::Poe1, "Spawning discoverable Hideout HideoutBaths_Claim"), EventKind::HideoutDiscoverable);
    assert_eq!(kind(Game::Poe2, "[SCENE] Set Source [클리어펠]"), EventKind::SceneSource { name: "클리어펠".into() });
    assert_eq!(
        kind(Game::Poe2, "Successfully allocated passive skill id: AscendancyMercenary3Small1, name: Remorseless"),
        EventKind::PassiveAllocated { id: "AscendancyMercenary3Small1".into(), name: "Remorseless".into(), allocated: true }
    );
    assert_eq!(kind(Game::Poe2, "Successfully unallocated passive skill id: spells1, name: Spell Damage"), EventKind::PassiveAllocated { id: "spells1".into(), name: "Spell Damage".into(), allocated: false });
    assert_eq!(kind(Game::Poe2, ": You have received 2 Passive Skill Points."), EventKind::PassivePointsReceived { count: 2, weapon_set: false });
    assert_eq!(kind(Game::Poe2, ": You have received a Passive Skill Point."), EventKind::PassivePointsReceived { count: 1, weapon_set: false });
    assert_eq!(kind(Game::Poe2, ": You have received 2 Weapon Set Passive Skill Points."), EventKind::PassivePointsReceived { count: 2, weapon_set: true });
    assert_eq!(kind(Game::Poe2, "Renly: Take a look."), EventKind::NpcDialogue { speaker: "Renly".into(), text: "Take a look.".into() });
    assert_eq!(
        kind(Game::Poe1, "Einhar, Beastmaster: Haha! You are captured, stupid beast."),
        EventKind::NpcDialogue { speaker: "Einhar, Beastmaster".into(), text: "Haha! You are captured, stupid beast.".into() }
    );
    assert_eq!(kind(Game::Poe1, ": Bob has been slain."), EventKind::Death { character: "Bob".into() });
    // Engine diagnostics that look like "Speaker: text" are not dialogue.
    for noise in ["Tile hash: 3141592653", "Abnormal disconnect: An unexpected disconnection occurred.", "Queue file to download: x", "[SCENE] Set Source []", "[SHADER] Delay: OFF"] {
        assert!(parse_line(&format!("2026/12/07 10:00:00 1 abc [INFO Client 1] {noise}"), Game::Poe1).is_none(), "{noise}");
    }
}

const BUY: &str = "Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard (stash tab \"HANDEL\"; position: left 5, top 1)";

#[test]
fn trade_accepted_goes_to_the_partner_who_is_actually_there() {
    let mut tr = TradeTracker::new();
    let first = tr.feed(&p1("12:00:00", &format!("@From Buyer_One: {BUY}")));
    assert_eq!(first, Some(TradeChange::NewRequest(1)));
    tr.feed(&p1("12:00:10", "@From Buyer_Two: Hi, I'd like to buy your 10 Chaos Orb for my 1 Divine Orb in Standard."));
    // A friend trades with us while both whispers are open and neither buyer has come.
    assert_eq!(tr.feed(&p1("12:01:00", ": Trade accepted.")), Some(TradeChange::Unattributed { accepted: true }));
    assert_eq!(tr.feed(&p1("12:01:05", ": Trade cancelled.")), Some(TradeChange::Unattributed { accepted: false }));
    assert_eq!((tr.requests().len(), tr.history().len()), (2, 0));
    // Both arrive: a trade window is with either of them, and guessing would record the wrong
    // item and close the wrong card.
    tr.feed(&p1("12:02:00", ": Buyer_One has joined the area."));
    tr.feed(&p1("12:02:30", ": Buyer_Two has joined the area."));
    assert_eq!(tr.get(1).unwrap().partner_joined_at, Some(t("12:02:00")));
    assert_eq!(tr.feed(&p1("12:02:50", ": Trade accepted.")), Some(TradeChange::Unattributed { accepted: true }));
    // A Trade press names one window: cancelled, the next one is a guess again.
    tr.trading_with(1);
    assert_eq!(tr.feed(&p1("12:02:55", ": Trade cancelled.")), Some(TradeChange::TradeCancelled(1)));
    assert_eq!(tr.feed(&p1("12:02:56", ": Trade accepted.")), Some(TradeChange::Unattributed { accepted: true }));
    // The card's Trade button says whom the window is with, also when that buyer came first.
    tr.trading_with(1);
    match tr.feed(&p1("12:03:00", ": Trade accepted.")) {
        Some(TradeChange::Completed(done, _)) => assert_eq!((done.player.as_str(), done.item.as_str()), ("Buyer_One", "Tabula Rasa Simple Robe")),
        other => panic!("{other:?}"),
    }
    // Then only one buyer is waiting.
    match tr.feed(&p1("12:03:30", ": Trade accepted.")) {
        Some(TradeChange::Completed(done, _)) => assert_eq!(done.player, "Buyer_Two"),
        other => panic!("{other:?}"),
    }
    // Nothing open any more: silence.
    assert_eq!(tr.feed(&p1("12:04:00", ": Trade accepted.")), None);
}

#[test]
fn outgoing_requests_know_when_we_are_with_the_seller() {
    let mut tr = TradeTracker::new();
    tr.set_home_hideout(Some("HideoutCelestial".into()));
    tr.feed(&p1("13:00:00", &generated(60, "HideoutCelestial", 1)));
    tr.feed(&p1("13:00:01", ": You have entered Celestial Hideout."));
    let Some(TradeChange::NewRequest(id)) = tr.feed(&p1("13:01:00", &format!("@To SellerGuy: {BUY}"))) else { panic!() };
    assert_eq!(tr.get(id).unwrap().area_at_whisper.as_deref(), Some("HideoutCelestial"));
    // Running a map in the meantime is not a visit, nor is coming home.
    assert!(tr.feed_all(&p1("13:02:00", &generated(83, "MapWorldsBeach", 5))).is_empty());
    assert!(tr.feed_all(&p1("13:03:00", &generated(60, "HideoutCelestial", 1))).is_empty());
    assert!(!tr.get(id).unwrap().partner_in_area);
    assert_eq!(tr.feed(&p1("13:03:30", ": Trade accepted.")), Some(TradeChange::Unattributed { accepted: true }));
    // The seller's hideout, in any client language: the id decides.
    assert_eq!(tr.feed_all(&p1("13:04:00", &generated(60, "HideoutBackstreet", 1))), [TradeChange::PartnerJoined(id)]);
    assert!(tr.feed_all(&p1("13:04:01", ": Ihr habt 'Gassen-Versteck' betreten.")).is_empty());
    assert!(tr.get(id).unwrap().partner_in_area);
    assert_eq!(tr.feed(&p1("13:04:20", ": Trade cancelled.")), Some(TradeChange::TradeCancelled(id)));
    match tr.feed(&p1("13:04:40", ": Trade accepted.")) {
        Some(TradeChange::Completed(done, _)) => assert_eq!((done.player.as_str(), done.duration_secs), ("SellerGuy", 220)),
        other => panic!("{other:?}"),
    }
    // A later whisper, and we leave the seller's hideout without trading.
    let Some(TradeChange::NewRequest(id)) = tr.feed(&p1("13:05:00", &format!("@To Other: {BUY}"))) else { panic!() };
    assert!(tr.feed_all(&p1("13:05:30", &generated(60, "HideoutCelestial", 1))).is_empty(), "home is not a seller's place");
    assert_eq!(tr.feed_all(&p1("13:06:00", &generated(60, "HideoutLush", 1))), [TradeChange::PartnerJoined(id)]);
    assert_eq!(tr.feed_all(&p1("13:07:00", &generated(60, "HideoutCelestial", 1))), [TradeChange::PartnerLeft(id)]);
    let r = tr.get(id).unwrap();
    assert!(!r.partner_in_area && r.partner_left);
    // A whisper older than the visit window is not tied to a hideout entered much later.
    assert!(tr.feed_all(&p1("13:30:00", &generated(60, "HideoutLush", 2))).is_empty());
    // Without a configured home, the hideout entered most often is taken to be ours.
    tr.set_home_hideout(None);
    assert_eq!(tr.home_hideout(), Some("HideoutCelestial"));
}

#[test]
fn of_hideouts_entered_equally_often_the_first_one_is_home() {
    // Each tracker's map has an order of its own: one alone could be right by chance.
    for _ in 0..20 {
        let mut tr = TradeTracker::new();
        for (minute, id) in ["HideoutLush", "HideoutBackstreet", "HideoutCelestial"].into_iter().cycle().take(6).enumerate() {
            tr.feed(&p1(&format!("13:{minute:02}:00"), &generated(60, id, 1)));
        }
        assert_eq!(tr.home_hideout(), Some("HideoutLush"));
        let back: TradeTracker = serde_json::from_str(&serde_json::to_string(&tr).unwrap()).unwrap();
        assert_eq!(back.home_hideout(), Some("HideoutLush"));
    }
}

#[test]
fn ignore_list_auto_dismiss_away_state_and_follow_ups() {
    let mut tr = TradeTracker::new();
    tr.feed(&p1("12:00:00", &format!("@From <TAG> Spammer: {BUY}")));
    tr.feed(&p1("12:00:05", &format!("@From Honest: {BUY}")));
    let gone = tr.ignore("spammer");
    assert_eq!(gone.iter().map(|r| (r.player.as_str(), r.guild.as_deref())).collect::<Vec<_>>(), [("Spammer", Some("TAG"))]);
    assert_eq!(tr.feed(&p1("12:00:10", &format!("@From Spammer: {BUY}"))), Some(TradeChange::Ignored { player: "Spammer".into() }));
    assert_eq!((tr.requests().len(), tr.ignored_whispers(), tr.ignored()), (1, 1, &["spammer".to_string()][..]));
    assert!(tr.is_ignored("SPAMMER") && tr.unignore("Spammer") && !tr.unignore("Spammer"));
    assert!(matches!(tr.feed(&p1("12:00:20", &format!("@From Spammer: {BUY}"))), Some(TradeChange::NewRequest(_))));

    // Follow-up messages in both directions, with their times.
    let id = tr.requests().iter().find(|r| r.player == "Honest").unwrap().id;
    assert_eq!(tr.feed(&p1("12:01:00", "@To Honest: one sec, in map")), Some(TradeChange::Message(id)));
    assert_eq!(tr.feed(&p1("12:01:30", "@From Honest: np")), Some(TradeChange::Message(id)));
    let r = tr.get(id).unwrap();
    assert_eq!(r.chat.iter().map(|m| (m.from_me, m.text.as_str(), m.time)).collect::<Vec<_>>(), [(true, "one sec, in map", t("12:01:00")), (false, "np", t("12:01:30"))]);
    assert_eq!(r.messages, ["me: one sec, in map", "Honest: np"]);
    assert_eq!(r.resend_command().unwrap(), format!("@Honest {BUY}"));

    // The buyer comes, waits, and leaves: with auto-dismiss the request goes with them.
    tr.set_auto_dismiss_on_leave(true);
    assert_eq!(tr.feed_all(&p1("12:02:00", ": Honest has joined the area.")), [TradeChange::PartnerJoined(id)]);
    match tr.feed(&p1("12:03:00", ": Honest has left the area.")) {
        Some(TradeChange::AutoDismissed(r)) => assert!(r.id == id && r.partner_left),
        other => panic!("{other:?}"),
    }
    assert!(tr.get(id).is_none());

    // AFK and DND state, with the autoreply texts; a relog clears both.
    assert_eq!(tr.feed(&p1("12:10:00", ": AFK mode is now ON. Autoreply \"brb\"")), Some(TradeChange::AwayChanged));
    assert_eq!(tr.feed(&p1("12:10:05", ": DND mode is now ON. Autoreply \"busy\"")), Some(TradeChange::AwayChanged));
    assert_eq!((tr.away().afk, tr.away().afk_reply.as_deref(), tr.away().dnd, tr.away().dnd_reply.as_deref()), (true, Some("brb"), true, Some("busy")));
    assert_eq!(tr.feed(&p1("12:20:00", "Connected to fra01.login.pathofexile.com in 16ms.")), Some(TradeChange::AwayChanged));
    assert!(!tr.away().afk && !tr.away().dnd && tr.away().afk_reply.is_none());
}

#[test]
fn kills_of_a_map_visited_twice_add_up() {
    let mut s = SessionTracker::new(Game::Poe1);
    let killed = |n: u32| format!(": You have killed {n} monsters.");
    let mut feed = |clock: &str, payload: &str| {
        s.feed(&p1(clock, payload));
        s.map_runs().iter().map(|r| r.kills).collect::<Vec<_>>()
    };
    feed("10:00:00", &generated(83, "MapWorldsBeach", 111));
    feed("10:00:10", &killed(1000));
    feed("10:05:00", &generated(60, "HideoutCelestial", 1));
    assert_eq!(feed("10:05:10", &killed(1100)), [Some(100)]);
    // Back through the portal, with another pair of replies around the rest of the map.
    feed("10:06:00", &generated(83, "MapWorldsBeach", 111));
    assert_eq!(feed("10:06:10", &killed(1100)), [Some(100)]);
    assert_eq!(feed("10:07:00", &killed(1150)), [Some(150)]);
    // Kills made in another map in between are not this one's.
    feed("10:08:00", &generated(83, "MapWorldsDunes", 222));
    feed("10:09:00", &generated(83, "MapWorldsBeach", 111));
    feed("10:09:10", &killed(1400));
    feed("10:10:00", &generated(60, "HideoutCelestial", 1));
    assert_eq!(feed("10:10:10", &killed(1425)), [Some(175), None]);
}

#[test]
fn session_time_is_play_time() {
    let lines = [
        ("10:00:00", generated(60, "HideoutCelestial", 1)),
        ("10:01:00", generated(83, "MapWorldsBeach", 111)),
        ("10:01:20", ": Friend has joined the area.".to_string()),
        ("10:02:00", ": Friend has been slain.".to_string()),
        // A Vaal side area is part of the map run, not a map of its own.
        ("10:03:00", generated(83, "MapSideArea1_1", 5)),
        ("10:04:00", generated(83, "MapWorldsBeach", 111)),
        ("10:05:00", "Einhar, Beastmaster: Haha! You are captured, stupid beast.".to_string()),
        ("10:05:10", "Einhar, Beastmaster: Good hunting, exile.".to_string()),
        ("10:05:30", ": You have killed 1000 monsters.".to_string()),
        ("10:05:40", ": More than 50 monsters remain.".to_string()),
        ("10:06:00", generated(60, "HideoutCelestial", 1)),
        ("10:06:10", ": You have killed 1250 monsters.".to_string()),
        ("10:07:00", "Closing game gracefully".to_string()),
    ];
    let mut events: Vec<LogEvent> = lines.iter().map(|(c, p)| p1(c, p)).collect();
    let mut s = SessionTracker::new(Game::Poe1);
    for e in &events {
        s.feed(e);
    }
    // Asked 23 minutes after the game was closed: the clock stopped at the exit line.
    let sum = s.summary(Some(t("10:30:00")));
    assert!(sum.paused);
    assert_eq!(sum.secs_since_last_event, Some(23 * 60));
    assert_eq!((sum.secs_in_hideout, sum.secs_in_maps, sum.secs_in_side_areas), (120, 240, 60));
    assert_eq!((sum.maps_entered, sum.areas_entered, sum.avg_map_secs), (1, 2, Some(300.0)));
    assert_eq!(sum.secs_by_kind, [(AreaKind::Map, 240), (AreaKind::Hideout, 120), (AreaKind::SideArea, 60)]);
    // The friend's death is not ours (they were seen joining), and no level is invented.
    assert_eq!((sum.deaths, sum.party_deaths, sum.character.clone()), (0, 1, None));
    assert_eq!((sum.total_kills, sum.monsters_remaining), (Some(1250), None));
    let run = &s.map_runs()[0];
    assert_eq!((run.secs, run.side_secs, run.side_areas, run.entries, run.tier, run.deaths), (300, 60, 1, 2, Some(16), 0));
    assert_eq!((run.kills, run.speakers.as_slice(), run.last_seen), (Some(250), &["Einhar, Beastmaster".to_string()][..], Some(t("10:06:00"))));

    // Next start of the client: the three hours in between are nothing.
    events.push(p1("13:00:00", "Connected to fra01.login.pathofexile.com in 16ms."));
    events.push(p1("13:00:30", &generated(60, "HideoutCelestial", 1)));
    s.feed(&events[13]);
    s.feed(&events[14]);
    assert_eq!(s.summary(None).secs_in_hideout, 120);
    // Live: the open area runs up to "now"…
    let live = s.summary(Some(t("13:05:30")));
    assert_eq!((live.secs_in_hideout, live.paused, live.current_area.as_ref().unwrap().secs), (420, false, 300));
    // …unless the log has been silent for longer than the stale limit (game crashed, PC asleep):
    // then it holds at the limit, and never goes back.
    let stale = s.summary(Some(t("13:40:30")));
    assert_eq!((stale.secs_in_hideout, stale.paused, stale.secs_since_last_event), (120 + 600, true, Some(2400)));
    assert_eq!(s.summary(Some(t("14:40:30"))).secs_in_hideout, 120 + 600);
    s.set_stale_secs(3600);
    assert_eq!(s.summary(Some(t("13:40:30"))).secs_in_hideout, 120 + 2400);
    s.set_stale_secs(600);
    // A silent gap longer than the idle limit between two lines is not play either: a new
    // sitting starts. The line that ends it keeps what the live clock showed, no more.
    events.push(p1("15:00:30", ": Trade accepted."));
    events.push(p1("15:01:30", ": Trade cancelled."));
    s.feed(&events[15]);
    assert_eq!(s.summary(None).secs_in_hideout, 120 + 600);
    s.feed(&events[16]);
    assert_eq!(s.summary(None).secs_in_hideout, 120 + 600 + 60);
    // The application can stop the clock itself (window gone).
    s.pause(t("15:02:00"));
    assert_eq!((s.summary(Some(t("15:03:00"))).secs_in_hideout, s.summary(None).paused), (120 + 600 + 90, true));

    // Rebuilding from the log at start-up, by scope.
    assert_eq!(ReplayScope::All.start_index(&events), 0);
    assert_eq!(ReplayScope::SinceLastLogin.start_index(&events), 13);
    assert_eq!(ReplayScope::AfterGap(3600).start_index(&events), 15);
    assert_eq!(ReplayScope::Day(t("10:00:00")).start_index(&events), 0);
    assert_eq!(ReplayScope::Day(p1("2026/12/08 10:00:00", ": Trade accepted.").time).start_index(&events), events.len());
    let mut again = SessionTracker::new(Game::Poe1);
    again.replay(&events, ReplayScope::All);
    assert_eq!(again.summary(None).secs_in_hideout, 120 + 600 + 60);
    assert_eq!(again.map_runs(), s.map_runs());
    again.replay(&events, ReplayScope::SinceLastLogin);
    assert_eq!((again.summary(None).secs_in_hideout, again.summary(None).maps_entered, again.summary(None).started), (600 + 60, 0, Some(t("13:00:00"))));
}

#[test]
fn party_members_do_not_pollute_levels_and_state_survives_a_restart() {
    let g = Game::Poe1;
    let mut tr = LevelTracker::new(g);
    // The friend was in the area first and levels first: taken for us…
    assert!(tr.feed(&p1("10:00:00", ": Friend (Duelist) is now level 9")));
    assert!(!tr.feed(&p1("10:01:00", ": MyWitch (Witch) is now level 2")));
    // …until the log shows them leaving, which is only written about other players.
    tr.feed(&p1("10:02:00", ": Friend has left the area."));
    assert!(tr.character().is_none() && tr.history().is_empty());
    assert!(tr.feed(&p1("10:03:00", ": MyWitch (Witch) is now level 3")));
    assert!(!tr.feed(&p1("10:03:30", ": Friend (Duelist) is now level 10")));
    tr.feed(&p1("10:04:00", ": Friend has been slain."));
    tr.feed(&p1("10:04:30", ": MyWitch has been slain."));
    assert_eq!((tr.character().unwrap().name.as_str(), tr.level(), tr.levels_gained(), tr.deaths()), ("MyWitch", Some(3), 1, 1));
    // AFK time is not time at the level.
    tr.feed(&p1("10:05:00", ": AFK mode is now ON. Autoreply \"x\""));
    assert!(tr.afk());
    tr.feed(&p1("10:15:00", ": AFK mode is now OFF."));
    assert!(tr.feed(&p1("10:16:00", ": MyWitch (Witch) is now level 4")));
    assert_eq!(tr.secs_at_level(3), Some(13 * 60 - 600));
    // Neither is the time after the game was closed, nor more of a long silent gap than the
    // live clock showed.
    tr.feed(&p1("10:17:00", "Closing game gracefully"));
    assert_eq!(tr.secs_at_current_level(Some(t("10:50:00"))), Some(60));
    tr.set_character(Some("MyWitch".into()));
    tr.feed(&p1("11:00:00", "Connected to fra01.login.pathofexile.com in 16ms."));
    tr.feed(&p1("11:00:30", &generated(4, "1_1_3", 9)));
    tr.feed(&p1("14:00:30", ": Trade accepted."));
    assert_eq!(tr.secs_at_current_level(None), Some(60 + 30 + 600));
    assert_eq!(tr.area().map(|a| (a.name.as_str(), a.kind, a.level)), Some(("The Mud Flats", AreaKind::Campaign, Some(4))));

    let json = serde_json::to_string(&tr).unwrap();
    let back: LevelTracker = serde_json::from_str(&json).unwrap();
    assert_eq!((back.level(), back.history(), back.area(), back.secs_at_current_level(None)), (tr.level(), tr.history(), tr.area(), tr.secs_at_current_level(None)));
    assert_eq!(back.wanted_character(), Some("MyWitch"));
}

#[test]
fn trackers_rebuild_from_the_log_tail() {
    let events: Vec<LogEvent> = [
        ("10:00:00", generated(1, "1_1_1", 1)),
        ("10:05:00", generated(13, "1_1_town", 1)),
        ("10:06:00", ": MyWitch (Witch) is now level 2".to_string()),
        ("11:00:00", generated(13, "1_2_1", 3)),
        ("11:30:00", ": MyWitch (Witch) is now level 3".to_string()),
        ("12:00:00", generated(24, "1_3_1", 4)),
        ("12:00:05", ": You have entered The City of Sarn.".to_string()),
        ("12:10:00", generated(24, "1_3_2", 4)),
    ]
    .iter()
    .map(|(c, p)| p1(c, p))
    .collect();
    let mut levels = LevelTracker::new(Game::Poe1);
    levels.set_idle_gap_secs(7200);
    levels.replay(&events);
    assert_eq!((levels.level(), levels.levels_gained(), levels.secs_at_level(2)), (Some(3), 2, Some(84 * 60)));
    assert_eq!(levels.area().unwrap().name, "The Slums");

    let mut splits = Splits::new(Game::Poe1);
    splits.replay(&events);
    assert_eq!(splits.splits().iter().map(|s| (s.act, s.reached)).collect::<Vec<_>>(), [(1, t("10:00:00")), (2, t("11:00:00")), (3, t("12:00:00"))]);
    assert_eq!((splits.act_secs(1, None), splits.act_secs(2, None), splits.current_act()), (Some(3600), Some(3600), Some(3)));

    // The guide skipped most of Acts 1 and 2 in this log, and still ends up in the Slums.
    let mut guide = CampaignProgress::new(Game::Poe1);
    guide.replay(&events);
    let cur = guide.current().unwrap();
    assert_eq!((cur.act, cur.step.zone, cur.step.area_id), (3, "The Slums", "1_3_2"));
    // Without auto-resync it would have stayed where the route lost the player.
    let mut strict = CampaignProgress::new(Game::Poe1);
    strict.set_auto_resync(false);
    strict.replay(&events);
    assert_eq!(strict.current().unwrap().act, 1);
    // "I am here": nearest step of an area, in either direction.
    assert!(strict.resync_to_area("1_3_2") && strict.current().unwrap().step.zone == "The Slums");
    assert!(strict.resync_to_area("1_1_2") && strict.current().unwrap().act == 1);
    assert!(!strict.resync_to_area("MapWorldsBeach"));
    // Going back to an old zone is not progress, and a town far ahead is no evidence.
    let before = guide.position();
    assert!(!guide.feed(&p1("12:20:00", &generated(2, "1_1_2", 9))));
    assert!(!guide.feed(&p1("12:21:00", &generated(60, "2_10_town", 1))));
    assert_eq!(guide.position(), before);
    guide.reset();
    assert_eq!((guide.position(), guide.current().unwrap().step.zone), (0, "The Twilight Strand"));
}

#[test]
fn route_variants_are_run_time_choices() {
    let default = RouteOptions::default();
    assert_eq!((default.bandit, default.league_start, default.variant(), default.mask()), (Bandit::KillAll, true, 0, 1));
    assert_eq!(RouteOptions { bandit: Bandit::Oak, league_start: false }.variant(), 7);
    let zones = |o: RouteOptions| steps_for(Game::Poe1, o);
    let league = zones(default);
    let twink = zones(RouteOptions { league_start: false, ..default });
    // A twinked rerun leaves out the league-start detours.
    assert!(twink.len() < league.len());
    assert!(league.iter().any(|s| s.step.zone == "The Tidal Island") && !twink.iter().any(|s| s.step.zone == "The Tidal Island"));
    // Each bandit choice has its own instructions.
    let text = |o: RouteOptions| zones(o).iter().flat_map(|s| s.step.tasks).map(|t| t.text).collect::<Vec<_>>();
    let helps = |o: RouteOptions| text(o).into_iter().filter(|t| t.contains("take The Apex") && !t.starts_with("Hand in")).collect::<Vec<_>>();
    assert!(text(default).contains(&"Kill Alira Darktongue, take Alira's Amulet") && helps(default).is_empty());
    for (bandit, line) in [(Bandit::Alira, "Help Alira Darktongue, take The Apex"), (Bandit::Kraityn, "Help Kraityn, Scarbearer, take The Apex"), (Bandit::Oak, "Find and help Oak, Skullbreaker, take The Apex")] {
        for league_start in [true, false] {
            assert_eq!(helps(RouteOptions { bandit, league_start }), [line], "{bandit:?}");
        }
    }
    // Every step of the data belongs to at least one variant, and `route` has them all.
    for game in Game::ALL {
        let all: usize = route(game).iter().map(|a| a.steps.len()).sum();
        assert!(route(game).iter().flat_map(|a| a.steps).all(|s| s.variants != 0));
        assert!(steps_for(game, default).len() < all);
    }
    // PoE2: league start and twink run differ, bandits do not matter.
    let two = |o: RouteOptions| steps_for(Game::Poe2, o).iter().map(|s| (s.act, s.index)).collect::<Vec<_>>();
    assert_ne!(two(default), two(RouteOptions { league_start: false, ..default }));
    assert_eq!(two(default), two(RouteOptions { bandit: Bandit::Oak, league_start: true }));

    // Switching variant mid-run keeps the place.
    let mut p = CampaignProgress::new(Game::Poe1);
    assert!(p.set_act(3));
    for id in ["1_3_town", "1_3_2", "1_3_3_1"] {
        p.feed(&p1("10:00:00", &generated(24, id, 1)));
    }
    let here = p.current().unwrap();
    p.set_options(RouteOptions { bandit: Bandit::Alira, league_start: false });
    assert_eq!(p.options().bandit, Bandit::Alira);
    assert_eq!((p.current().unwrap().act, p.current().unwrap().step.area_id), (here.act, here.step.area_id));

    // Saved per character, restored after a restart.
    let mut store = GuideStore::default();
    store.save("MyWitch", &p);
    let mut other = CampaignProgress::new(Game::Poe2);
    other.advance();
    store.save("MyWitch", &other); // same name in the other game is another character
    let json = serde_json::to_string(&store).unwrap();
    let store: GuideStore = serde_json::from_str(&json).unwrap();
    let loaded = store.load(Game::Poe1, "MyWitch").unwrap();
    assert_eq!((loaded.position(), loaded.options(), loaded.state()), (p.position(), p.options(), p.state()));
    assert_eq!(store.load(Game::Poe2, "MyWitch").unwrap(), other);
    assert!(store.load(Game::Poe1, "Nobody").is_none());
    let state = store.get(Game::Poe1, "MyWitch").unwrap();
    assert_eq!((state.act, state.area_id.as_str(), state.finished), (3, here.step.area_id, false));
    // A finished run stays finished.
    p.set_position(usize::MAX);
    assert!(CampaignProgress::from_state(&p.state()).finished());
}

#[test]
fn guide_reference_data() {
    // Quest rewards per class.
    let caged = quest("a1q2").unwrap();
    assert_eq!((caged.name, caged.act, caged.offers.len()), ("The Caged Brute", 1, 2));
    let nessa = caged.offers.iter().find(|o| o.id == "a1q2b").unwrap();
    let witch: Vec<&str> = nessa.quest.iter().filter(|r| r.for_class("Witch")).filter_map(|r| r.name).collect();
    assert!(witch.contains(&"Minion Damage Support") && witch.contains(&"Added Lightning Damage Support") && !witch.contains(&"Melee Splash Support"));
    assert!(nessa.quest.iter().find(|r| r.name == Some("Melee Splash Support")).unwrap().for_class("Juggernaut"));
    assert!(quests().len() > 80 && quests().iter().any(|q| q.offers.iter().any(|o| !o.vendor.is_empty())));
    // Rewards that are not gems keep their item id; the source has no name for them.
    let dirty = quest("a1q8").unwrap().offers[0].quest[0];
    assert_eq!((dirty.item, dirty.name, dirty.classes, dirty.npc), ("QuestItems/SkillBooks/Book-a1q8", None, 0x7F, "Tarkleigh"));
    // The steps say which quests are handed in, and with which offer.
    let steps = steps_for(Game::Poe1, RouteOptions::default());
    let hand_ins: Vec<_> = steps.iter().filter(|s| s.step.quests.iter().any(|(q, _)| *q == "a1q2")).map(|s| s.step.quests.iter().find(|(q, _)| *q == "a1q2").unwrap().1).collect();
    assert_eq!(hand_ins, ["a1q2b", "a1q2"]);
    let (q, offer) = steps.iter().find(|s| s.step.quests.contains(&("a1q2", "a1q2b"))).unwrap().step.quest_rewards().into_iter().find(|(q, _)| q.id == "a1q2").unwrap();
    assert_eq!((q.name, offer.npc), ("The Caged Brute", "Nessa"));
    assert!(steps.iter().all(|s| s.step.quest_reward || s.step.quests.is_empty()));

    // Gems.
    let fireball = gem("Metadata/Items/Gems/SkillGemFireball").unwrap();
    assert_eq!((fireball.name, fireball.required_level, fireball.support), ("Fireball", 1, false));
    assert_eq!(class_start_gems("Witch").map(|(a, b)| (a.name, b.name)), Some(("Fireball", "Arcane Surge Support")));
    assert_eq!(class_start_gems("Elementalist").map(|(a, _)| a.name), Some("Fireball"));
    assert!(class_start_gems("Sorceress").is_none());

    // Crafting recipes, in the steps and by area.
    assert_eq!(area_recipes("1_Labyrinth_boss_3"), ["All Resistances - Rank 1"]);
    let with_recipes = steps.iter().filter(|s| !s.step.recipes.is_empty()).count();
    assert!(with_recipes >= 40, "{with_recipes}");
    assert!(steps.iter().filter(|s| !s.step.recipes.is_empty()).all(|s| s.step.tasks.iter().any(|t| t.text.contains("crafting recipe"))));
    assert_eq!(kill_waypoints()[0], ("Brutus, Lord Incarcerator", &["1_1_8"][..]));

    // Levels, waypoints and layout pictures.
    assert!(steps.iter().all(|s| s.step.level.is_some()));
    let coast = steps.iter().find(|s| s.step.area_id == "1_1_2").unwrap().step;
    assert!(coast.has_waypoint && layout_images(Game::Poe1, coast.area_id).contains(&"1_1_2 1.jpg"));
    assert_eq!(layout_images(Game::Poe2, "G1_4"), ["g1_4 1.jpg", "g1_4 2.jpg", "g1_4 3.jpg"]);
    assert!(layout_images(Game::Poe1, "MapWorldsBeach").is_empty());
    let two = steps_for(Game::Poe2, RouteOptions::default());
    let clearfell = two.iter().find(|s| s.step.area_id == "g1_2").unwrap().step;
    assert_eq!((clearfell.level, clearfell.recommended, clearfell.recommended_levels()), (Some(2), Some(("2", "2")), Some((2.0, 2.0))));
    assert!(two.iter().filter(|s| s.step.level.is_some()).count() * 10 >= two.len() * 9);
    assert!(two.iter().any(|s| s.step.recommended_levels().is_some_and(|(lo, _)| lo.fract() != 0.0)));
    let pictures: Vec<&str> = two.iter().flat_map(|s| s.step.tasks).flat_map(|t| t.images).copied().collect();
    assert!(pictures.len() >= 10 && pictures.iter().all(|p| p.starts_with("hints 2/") && p.ends_with(".jpg")), "{pictures:?}");
}
