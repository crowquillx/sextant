//! Runs the parser and the trackers over real `Client.txt` lines (see `testdata/log/README.md`
//! for where each file comes from).

use sextant_log::{
    AreaKind, CampaignProgress, EventKind, Game, LevelTracker, LogEvent, OfferKind, SessionTracker, TradeChange, TradeDirection, TradeTracker, classify_area, parse_line,
    parse_trade_whisper,
};
use std::collections::BTreeMap;

const LOCALES: &str = include_str!("../../../testdata/log/poe1_locales.tsv");
const MISC: &str = include_str!("../../../testdata/log/real_misc.tsv");

/// `(language, upstream event name, raw line)`.
fn locale_rows() -> Vec<(&'static str, &'static str, &'static str)> {
    LOCALES
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut c = l.splitn(3, '\t');
            (c.next().unwrap(), c.next().unwrap(), c.next().unwrap())
        })
        .collect()
}

/// The two lines upstream edited by hand: `@Кому кого` is not something the client writes.
fn doctored(raw: &str) -> bool {
    raw.contains("@Кому кого ")
}

fn kind_name(kind: &EventKind) -> &'static str {
    match kind {
        EventKind::WhisperFrom { .. } => "WhisperFrom",
        EventKind::WhisperTo { .. } => "WhisperTo",
        EventKind::AreaEntered { .. } => "AreaEntered",
        EventKind::AreaGenerated { .. } => "AreaGenerated",
        EventKind::PlayerJoined { .. } => "PlayerJoined",
        EventKind::PlayerLeft { .. } => "PlayerLeft",
        EventKind::TradeAccepted => "TradeAccepted",
        EventKind::TradeCancelled => "TradeCancelled",
        EventKind::LevelUp { .. } => "LevelUp",
        EventKind::Death { .. } => "Death",
        EventKind::AfkMode { on: true, .. } => "AfkOn",
        EventKind::AfkMode { on: false, .. } => "AfkOff",
        EventKind::DndMode { on: true, .. } => "DndOn",
        EventKind::DndMode { on: false, .. } => "DndOff",
        EventKind::Connecting { .. } => "Connecting",
        EventKind::PlayedTime { .. } => "PlayedTime",
        EventKind::CharacterAge { .. } => "CharacterAge",
        EventKind::DeathCount { .. } => "DeathCount",
        EventKind::MonstersRemaining { .. } => "MonstersRemaining",
        _ => "other",
    }
}

#[test]
fn every_real_line_in_eight_languages_becomes_the_right_event() {
    let rows = locale_rows();
    assert_eq!(rows.len(), 252);
    let mut per_language: BTreeMap<&str, usize> = BTreeMap::new();
    for (lang, upstream, raw) in rows {
        *per_language.entry(lang).or_default() += 1;
        let parsed = parse_line(raw, Game::Poe1);
        let got = parsed.as_ref().map(|e| kind_name(&e.kind));
        let want: &[&str] = match upstream {
            "afk" => &["AfkOn"],
            "afkEnd" => &["AfkOff"],
            "dnd" => &["DndOn"],
            "dndEnd" => &["DndOff"],
            "areaEntered" => &["AreaEntered"],
            "areaGenerated" => &["AreaGenerated"],
            "areaJoinedBy" => &["PlayerJoined"],
            "areaLeftBy" => &["PlayerLeft"],
            "connected" | "login" => &["Connecting"],
            "createdQuery" => &["CharacterAge"],
            "playedQuery" => &["PlayedTime"],
            "deathCount" => &["DeathCount"],
            "remainingMonster" => &["MonstersRemaining"],
            "level" => &["LevelUp"],
            "slain" => &["Death"],
            "tradeAccepted" => &["TradeAccepted"],
            "tradeCancelled" => &["TradeCancelled"],
            "whisperReceived" => &["WhisperFrom"],
            "whisperSent" => &["WhisperTo"],
            // Upstream files two received English whispers under "sent".
            "buyItemWhisperSent" | "buyBulkWhisperSent" => &["WhisperTo", "WhisperFrom"],
            // "You have joined global chat 1": deliberately not an event.
            "chatJoined" => {
                assert!(parsed.is_none(), "{raw}");
                continue;
            }
            other => panic!("unknown upstream event {other}"),
        };
        if doctored(raw) {
            assert!(parsed.is_none(), "{raw}");
            continue;
        }
        assert!(got.is_some_and(|g| want.contains(&g)), "[{lang}] {upstream}: got {got:?} for {raw}");
        // No markup or punctuation of the sentence may leak into names.
        match &parsed.unwrap().kind {
            EventKind::AreaEntered { area } => assert!(!area.contains("<<") && !area.ends_with('.') && !area.starts_with('\''), "{area}"),
            EventKind::PlayerJoined { player } | EventKind::PlayerLeft { player } | EventKind::Death { character: player } => {
                assert!(!player.contains(' ') && !player.is_empty(), "{player}")
            }
            EventKind::LevelUp { character, class, level } => assert!(!character.contains(['(', ' ']) && !class.contains(['(', ')']) && *level >= 2, "{character} {class}"),
            EventKind::AfkMode { on: true, autoreply } | EventKind::DndMode { on: true, autoreply } => {
                let reply = autoreply.as_deref().unwrap_or_else(|| panic!("no autoreply: {raw}"));
                assert!(!reply.starts_with(['"', '\'']) && !reply.ends_with(['"', '\'']), "{reply}");
            }
            EventKind::PlayedTime { secs } | EventKind::CharacterAge { secs } => assert!(*secs > 3600, "{raw}"),
            _ => {}
        }
    }
    assert_eq!(per_language.keys().copied().collect::<Vec<_>>(), ["de", "en", "es", "fr", "ko-KR", "pt-BR", "ru", "th"]);
    assert!(per_language.values().all(|n| *n >= 30));
}

fn parsed(lang: &str, upstream: &str) -> Vec<EventKind> {
    locale_rows().into_iter().filter(|(l, u, _)| *l == lang && *u == upstream).filter_map(|(_, _, raw)| parse_line(raw, Game::Poe1)).map(|e| e.kind).collect()
}

#[test]
fn localised_values_are_extracted_exactly() {
    assert_eq!(parsed("de", "level"), [EventKind::LevelUp { character: "Testitestis".into(), class: "Adelstochter".into(), level: 2 }]);
    assert_eq!(parsed("ru", "level"), [EventKind::LevelUp { character: "asdaok".into(), class: "Жрец".into(), level: 2 }]);
    assert_eq!(parsed("ko-KR", "level"), [EventKind::LevelUp { character: "oooasda".into(), class: "템플러".into(), level: 2 }]);
    assert_eq!(parsed("en", "level"), [EventKind::LevelUp { character: "CratoHeistKb".into(), class: "Assassin".into(), level: 90 }]);
    assert_eq!(parsed("ko-KR", "slain"), [EventKind::Death { character: "oooasda".into() }]);
    assert_eq!(parsed("ru", "slain"), [EventKind::Death { character: "asdaok".into() }]);
    assert_eq!(parsed("de", "deathCount"), [EventKind::DeathCount { deaths: 21 }]);
    assert_eq!(parsed("ru", "deathCount"), [EventKind::DeathCount { deaths: 21 }]);
    assert_eq!(parsed("en", "deathCount"), [EventKind::DeathCount { deaths: 263 }]);
    // 1 h 11 min 42 s; 2 d 13 h 32 min 27 s; 2 d 15 h 20 min 1 s; 2 d 14 h 45 min 4 s.
    assert_eq!(parsed("en", "playedQuery"), [EventKind::PlayedTime { secs: 4302 }]);
    assert_eq!(parsed("de", "playedQuery"), [EventKind::PlayedTime { secs: 2 * 86_400 + 13 * 3600 + 32 * 60 + 27 }]);
    assert_eq!(parsed("ko-KR", "playedQuery"), [EventKind::PlayedTime { secs: 2 * 86_400 + 15 * 3600 + 20 * 60 + 1 }]);
    assert_eq!(parsed("ru", "playedQuery"), [EventKind::PlayedTime { secs: 2 * 86_400 + 14 * 3600 + 45 * 60 + 4 }]);
    assert_eq!(parsed("de", "createdQuery"), [EventKind::CharacterAge { secs: 24 * 86_400 + 22 * 3600 + 60 + 37 }]);
    assert_eq!(parsed("en", "createdQuery"), [EventKind::CharacterAge { secs: 18 * 86_400 + 22 * 3600 + 53 * 60 + 41 }]);
    assert_eq!(parsed("en", "remainingMonster"), [EventKind::MonstersRemaining { count: 1, more_than: false }, EventKind::MonstersRemaining { count: 50, more_than: true }]);
    assert_eq!(parsed("de", "remainingMonster"), [EventKind::MonstersRemaining { count: 0, more_than: false }, EventKind::MonstersRemaining { count: 50, more_than: true }]);
    assert_eq!(parsed("ru", "remainingMonster"), [EventKind::MonstersRemaining { count: 46, more_than: false }, EventKind::MonstersRemaining { count: 50, more_than: true }]);
    assert_eq!(parsed("ko-KR", "remainingMonster"), [EventKind::MonstersRemaining { count: 43, more_than: false }, EventKind::MonstersRemaining { count: 50, more_than: true }]);
    assert_eq!(parsed("de", "afk"), [EventKind::AfkMode { on: true, autoreply: Some("Dieser Spieler ist AFK.".into()) }]);
    assert_eq!(parsed("ru", "afk"), [EventKind::AfkMode { on: true, autoreply: Some("Игрок отошёл.".into()) }]);
    assert_eq!(parsed("ko-KR", "dnd"), [EventKind::DndMode { on: true, autoreply: Some("이 플레이어는 방해금지 모드 상태입니다.".into()) }]);
    assert_eq!(parsed("de", "areaEntered"), [EventKind::AreaEntered { area: "Synthesis-Versteck".into() }]);
    assert_eq!(parsed("de", "areaJoinedBy"), [EventKind::PlayerJoined { player: "KineticBlastTorture".into() }]);
    // Guild tags and names in any script.
    match &parsed("ko-KR", "whisperReceived")[0] {
        EventKind::WhisperFrom { player, guild, .. } => assert_eq!((player.as_str(), guild.as_deref()), ("TH๛ยมทูตตัวน้อย๛TH", Some("~•Lc•~"))),
        other => panic!("{other:?}"),
    }
    assert_eq!(parsed("en", "whisperSent"), [EventKind::WhisperTo { player: "小肌霸".into(), text: "Do you still want Skin of the Lords, Simple Robe for 100 chaos?".into() }]);
}

#[test]
fn trade_whispers_of_every_site_language_are_understood() {
    let mut by_language: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for (lang, upstream, raw) in locale_rows() {
        if !upstream.starts_with("buy") || doctored(raw) {
            continue;
        }
        let text = match parse_line(raw, Game::Poe1).unwrap().kind {
            EventKind::WhisperTo { text, .. } | EventKind::WhisperFrom { text, .. } => text,
            other => panic!("{other:?}"),
        };
        let offer = parse_trade_whisper(&text, Game::Poe1).unwrap_or_else(|| panic!("[{lang}] not a trade whisper: {text}"));
        assert_eq!(offer.kind, if upstream == "buyBulkWhisperSent" { OfferKind::Bulk } else { OfferKind::Item }, "{text}");
        // (German item names may themselves start with a quote: 'Bluttempel'-Karte.)
        assert!(!offer.item.is_empty() && offer.item.trim() == offer.item, "{:?}", offer.item);
        assert!(matches!(offer.league.as_deref(), Some("Kalandra" | "Expedition" | "Archnemesis")), "{:?} in {text}", offer.league);
        match offer.kind {
            OfferKind::Bulk => {
                assert!(offer.item_amount.is_some_and(|n| n >= 1.0), "{text}");
                let price = offer.price.as_ref().unwrap();
                assert!(price.amount >= 1.0 && !price.currency.is_empty() && !price.currency.chars().next().unwrap().is_ascii_digit(), "{price:?}");
            }
            OfferKind::Item => {
                assert!(offer.stash_tab.is_some() && offer.position.is_some(), "{text}");
                if let Some(price) = &offer.price {
                    assert!(matches!(price.currency.as_str(), "chaos" | "divine" | "exalted"), "{price:?}");
                }
            }
        }
        let entry = by_language.entry(offer.language.clone().unwrap()).or_default();
        match offer.kind {
            OfferKind::Item => entry.0 += 1,
            OfferKind::Bulk => entry.1 += 1,
        }
    }
    // Item and bulk templates of every language the fixture has.
    assert_eq!(by_language.keys().map(String::as_str).collect::<Vec<_>>(), ["de", "en", "es", "fr", "ko", "pt", "ru", "th"]);
    assert!(by_language.values().all(|(items, bulk)| *items >= 1 && *bulk >= 1), "{by_language:?}");

    // Exact fields of a few.
    let offer = |lang: &str, needle: &str| {
        let (_, _, raw) = locale_rows().into_iter().find(|(l, _, raw)| *l == lang && raw.contains(needle)).unwrap();
        match parse_line(raw, Game::Poe1).unwrap().kind {
            EventKind::WhisperTo { text, .. } | EventKind::WhisperFrom { text, .. } => parse_trade_whisper(&text, Game::Poe1).unwrap(),
            other => panic!("{other:?}"),
        }
    };
    let o = offer("de", "Katastrophen-Streifen");
    assert_eq!((o.item.as_str(), o.price.as_ref().map(|p| (p.amount, p.currency.as_str())), o.stash_tab.as_deref(), o.position), ("Katastrophen-Streifen, Opalring", Some((75.0, "chaos")), Some("Shop2"), Some((12, 9))));
    let o = offer("de", "Einladung der Seherin");
    assert_eq!((o.item.as_str(), o.price.is_none(), o.position), ("Einladung der Seherin: Der Atlas", true, Some((10, 2))));
    let o = offer("ko-KR", "연결의 오브");
    assert_eq!((o.item.as_str(), o.item_amount, o.price.as_ref().map(|p| (p.amount, p.currency.as_str()))), ("연결의 오브", Some(1200.0), Some((1.0, "신성한 오브"))));
    let o = offer("ru", "Сфера соединения");
    assert_eq!((o.item.as_str(), o.item_amount, o.price.as_ref().map(|p| (p.amount, p.currency.as_str()))), ("Сфера соединения", Some(1200.0), Some((1.0, "Божественная сфера"))));
    let o = offer("pt-BR", "Força Vital");
    assert_eq!((o.item.as_str(), o.item_amount, o.league.as_deref()), ("Força Vital Cristalizada Vívida", Some(2300.0), Some("Kalandra")));
    // The received whispers of the fixture are trade whispers too.
    for lang in ["de", "ru", "ko-KR"] {
        let EventKind::WhisperFrom { text, .. } = &parsed(lang, "whisperReceived")[0] else { panic!() };
        assert!(parse_trade_whisper(text, Game::Poe1).is_some(), "{text}");
    }
}

#[test]
fn area_ids_of_the_fixture_are_classified() {
    let mut kinds: BTreeMap<String, AreaKind> = BTreeMap::new();
    for (_, upstream, raw) in locale_rows() {
        if upstream == "areaGenerated"
            && let EventKind::AreaGenerated { area_id, .. } = parse_line(raw, Game::Poe1).unwrap().kind
        {
            kinds.insert(area_id.clone(), classify_area(&area_id, Game::Poe1));
        }
    }
    let got: Vec<(&str, AreaKind)> = kinds.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(
        got,
        [
            ("1_Labyrinth_OH_straight", AreaKind::Labyrinth),
            ("2_10_town", AreaKind::Town),
            ("HeistHub", AreaKind::Town),
            ("MapWorldsDunes", AreaKind::Map),
            ("MavenBoss", AreaKind::Boss),
        ]
    );
}

fn misc() -> Vec<(Game, &'static str, LogEvent)> {
    MISC.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut c = l.splitn(3, '\t');
            let game = match c.next().unwrap() {
                "poe1" => Game::Poe1,
                "poe2" => Game::Poe2,
                other => panic!("{other}"),
            };
            let source = c.next().unwrap();
            let raw = c.next().unwrap();
            (game, source, parse_line(raw, game).unwrap_or_else(|| panic!("unparsed: {raw}")))
        })
        .collect()
}

#[test]
fn real_poe2_lines_drive_the_trackers_without_a_name_line() {
    let rows = misc();
    let kinds: Vec<&EventKind> = rows.iter().map(|(_, _, e)| &e.kind).collect();
    assert_eq!(*kinds[0], EventKind::AreaGenerated { level: 4, area_id: "G1_4".into(), seed: 2913 });
    assert_eq!(*kinds[1], EventKind::LevelUp { character: "Kiwi".into(), class: "Huntress".into(), level: 3 });
    assert_eq!(*kinds[3], EventKind::AreaGenerated { level: 73, area_id: "MapSinkhole".into(), seed: 348342956 });
    assert_eq!(
        *kinds[4],
        EventKind::Whois { character: "PETE_CAMPAIGN_PRAC".into(), level: 1, class: "Sorceress".into(), league: "Fate of the Vaal".into(), area: Some("The Riverbank".into()) }
    );
    assert_eq!(*kinds[6], EventKind::ClientExit);
    assert_eq!(rows[6].0, Game::Poe1);

    // exile-toolbelt-2's lines: PoE2 writes no "You have entered", the generation line is all there is.
    let toolbelt: Vec<&LogEvent> = rows.iter().filter(|(_, s, _)| *s == "exile-toolbelt-2").map(|(_, _, e)| e).collect();
    let mut session = SessionTracker::new(Game::Poe2);
    let mut levels = LevelTracker::new(Game::Poe2);
    let mut guide = CampaignProgress::new(Game::Poe2);
    for ev in &toolbelt[..3] {
        session.feed(ev);
        levels.feed(ev);
        guide.feed(ev);
    }
    let s = session.summary(None);
    let cur = s.current_area.clone().unwrap();
    assert_eq!((cur.name.as_str(), cur.area_id.as_deref(), cur.kind, cur.level, cur.seed), ("The Grelwood", Some("G1_4"), AreaKind::Campaign, Some(4), Some(2913)));
    assert_eq!((s.secs_by_kind, s.areas_entered), (vec![(AreaKind::Campaign, 7 * 60 + 2)], 1));
    // Two characters level in the same second; the first one seen is followed.
    assert_eq!((s.levels_gained, s.character_level, s.character.as_ref().map(|c| c.name.as_str())), (1, Some(3), Some("Kiwi")));
    assert_eq!(levels.character().map(|c| (c.name.as_str(), c.level)), Some(("Kiwi", 3)));
    assert_eq!(levels.area().map(|a| (a.name.as_str(), a.level, a.kind)), Some(("The Grelwood", Some(4), AreaKind::Campaign)));
    assert!(levels.xp_note().is_some());
    // The guide found its place from the id alone.
    assert_eq!(guide.current().unwrap().step.zone, "The Grelwood");

    // A map, more than a year later: a new sitting, and the map run is recorded. Of the year,
    // only the ten minutes the live clock showed count.
    session.feed(toolbelt[3]);
    let s = session.summary(None);
    assert_eq!((s.maps_entered, s.secs_by_kind), (1, vec![(AreaKind::Campaign, 7 * 60 + 2 + 600)]));
    let run = &session.map_runs()[0];
    assert_eq!((run.area_id.as_str(), run.level, run.tier, run.seed), ("MapSinkhole", 73, Some(9), 348342956));
    assert_eq!(run.name, "Sinkhole");

    // poe2campaigntracker's lines: /whois gives the level before any level-up.
    let tracker: Vec<&LogEvent> = rows.iter().filter(|(_, s, _)| *s == "poe2campaigntracker").map(|(_, _, e)| e).collect();
    let mut levels = LevelTracker::new(Game::Poe2);
    levels.feed(tracker[0]);
    assert!(levels.character().is_none(), "a /whois about an unknown name is not taken for the player");
    levels.set_character(Some("PETE_CAMPAIGN_PRAC".into()));
    levels.feed(tracker[0]);
    assert_eq!((levels.level(), levels.league(), levels.levels_gained()), (Some(1), Some("Fate of the Vaal"), 0));
    assert!(levels.feed(tracker[1]));
    assert_eq!((levels.level(), levels.levels_gained()), (Some(2), 1));
    // 1 h 18 min 18 s is a gap longer than the idle limit: not counted as time at level 1.
    assert_eq!(levels.history()[0].secs_at_previous, None);
}

#[test]
fn a_german_evening_from_real_lines() {
    // The lines one German client (pid 71404) wrote on 2022/10/11, in order.
    let mut rows: Vec<&str> = locale_rows().into_iter().filter(|(l, _, raw)| *l == "de" && raw.contains("Client 71404]") && raw.starts_with("2022/10/11")).map(|(_, _, raw)| raw).collect();
    rows.sort();
    let events: Vec<LogEvent> = rows.iter().filter_map(|raw| parse_line(raw, Game::Poe1)).collect();
    assert_eq!(events.len(), 20);
    let mut session = SessionTracker::new(Game::Poe1);
    let mut trades = TradeTracker::new();
    let mut changes = Vec::new();
    for ev in &events {
        session.feed(ev);
        changes.extend(trades.feed_all(ev));
    }
    let s = session.summary(None);
    let cur = s.current_area.clone().unwrap();
    assert_eq!((cur.name.as_str(), cur.kind), ("Synthesis-Versteck", AreaKind::Unknown));
    assert_eq!((s.deaths, s.levels_gained, s.character_level), (1, 1, Some(2)));
    assert_eq!(s.character.as_ref().map(|c| (c.name.as_str(), c.class.as_deref())), Some(("Testitestis", Some("Adelstochter"))));
    // AFK from 19:13:04 to 19:17:47 is not play time.
    assert_eq!(s.afk_secs, 283);
    assert_eq!(s.duration_secs, (19 * 3600 + 43 * 60 + 55) - (18 * 3600 + 48 * 60 + 8) - 283);
    assert_eq!((s.played_secs, s.total_deaths, s.monsters_remaining), (Some(2 * 86_400 + 13 * 3600 + 32 * 60 + 27), Some(21), Some((50, true))));

    // Wardilla's whisper became a request with everything needed to answer it.
    let incoming: Vec<_> = trades.incoming().collect();
    assert_eq!(incoming.len(), 1);
    let r = incoming[0];
    assert_eq!((r.player.as_str(), r.offer.item.as_str(), r.league(), r.offer.stash_tab.as_deref(), r.offer.position), ("Wardilla", "Drachen-Stern, Kobaltblaues Juwel", Some("Kalandra"), Some("Shop"), Some((12, 10))));
    assert_eq!(r.offer.price.as_ref().map(|p| (p.amount, p.currency.as_str())), Some((4.0, "divine")));
    assert_eq!(r.offer.language.as_deref(), Some("de"));
    assert!(r.league_mismatch("Standard") && !r.league_mismatch("kalandra"));
    // The original text is kept verbatim for a resend.
    assert_eq!(
        r.resend_command().as_deref(),
        Some("@Wardilla Hi, ich möchte ' Drachen-Stern, Kobaltblaues Juwel' zum angebotenen Preis von 4 divine in der Kalandra-Liga kaufen (Truhenfach \"Shop\"; Position: 12 von links, 10 von oben)")
    );
    // Our "still interested?" reply is part of the conversation.
    let last = r.chat.last().unwrap();
    assert!(last.from_me && last.text.starts_with("Do you still want"));
    // Outgoing requests of that evening: two bulk purchases.
    let outgoing: Vec<_> = trades.outgoing().collect();
    assert_eq!(outgoing.iter().map(|r| (r.player.as_str(), r.offer.kind, r.direction)).collect::<Vec<_>>(), [("plasma_heist", OfferKind::Bulk, TradeDirection::Outgoing), ("Fever_Mfer", OfferKind::Bulk, TradeDirection::Outgoing)]);
    // "Handel angenommen." at 18:56 came before any request: nothing to attribute it to.
    assert!(trades.history().is_empty());
    assert!(changes.iter().filter(|c| matches!(c, TradeChange::NewRequest(_))).count() == 3);
    assert!(changes.contains(&TradeChange::AwayChanged));
    assert!(!trades.away().afk && !trades.away().dnd);
}
