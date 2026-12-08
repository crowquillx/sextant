//! Replays a realistic `Client.txt` excerpt through the tailer, the parser and all trackers.

use sextant_log::{
    AreaKind, EventKind, Game, ReplayScope, SessionTracker, StartAt, TailReader, TradeChange, TradeDirection, TradeTracker, parse_line, read_events, to_csv,
};

#[test]
fn replay_sample_log() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/log/sample_poe1_client.txt");
    let lines = TailReader::new(path, StartAt::Beginning).read_new().unwrap();
    assert_eq!(lines.len(), 23);
    let events: Vec<_> = lines.iter().filter_map(|l| parse_line(l, Game::Poe1)).collect();
    // Two engine lines carry no event.
    assert_eq!(events.len(), 21);
    assert!(matches!(events[0].kind, EventKind::Connecting { .. }));

    let mut trades = TradeTracker::new();
    let mut session = SessionTracker::new(Game::Poe1);
    session.set_character(Some("MyWitch".into()));
    let mut changes = Vec::new();
    for ev in &events {
        changes.extend(trades.feed_all(ev));
        session.feed(ev);
    }

    let names: Vec<String> = changes.iter().map(|c| format!("{c:?}").split(['(', ' ']).next().unwrap().to_string()).collect();
    assert_eq!(names, ["NewRequest", "Repeated", "Message", "PartnerJoined", "Completed", "NewRequest", "AwayChanged", "AwayChanged"]);
    assert!(matches!(changes[0], TradeChange::NewRequest(1)));
    assert!(matches!(changes[5], TradeChange::NewRequest(2)));

    let sold = &trades.history()[0];
    assert_eq!((sold.player.as_str(), sold.item.as_str(), sold.price_amount), ("Buyer_One", "Tabula Rasa Simple Robe", Some(15.0)));
    assert_eq!(sold.duration_secs, 175);
    assert!(to_csv(trades.history()).contains("2026/12/07 19:06:05,poe1,sold,Buyer_One,Tabula Rasa Simple Robe,,15,chaos,Standard,175"));
    let buying = trades.outgoing().next().unwrap();
    assert_eq!(buying.direction, TradeDirection::Outgoing);
    assert_eq!((buying.player.as_str(), buying.offer.item_amount), ("SellerGuy", Some(2.0)));
    assert_eq!(buying.resend_command().as_deref(), Some("@SellerGuy Hi, I'd like to buy your 2 Divine Orb for my 1798 Chaos Orb in Standard"));

    // Areas are committed on the `Generating` line; the two AFK minutes are not play time.
    let s = session.summary(None);
    assert_eq!(s.maps_entered, 1);
    assert_eq!(s.secs_in_maps, 210);
    assert_eq!(s.secs_in_hideout, 107 + 120);
    assert_eq!((s.deaths, s.levels_gained, s.character_level), (1, 1, Some(92)));
    assert_eq!(s.afk_secs, 120);
    assert_eq!((s.duration_secs, s.wall_secs), (210 + 227, 210 + 227 + 120));
    assert_eq!(s.current_area.unwrap().kind, AreaKind::Hideout);

    // The same session rebuilt from the file at start-up, and through serialisation.
    let from_file = read_events(path, Game::Poe1, StartAt::LastBytes(1 << 20)).unwrap();
    assert_eq!(from_file, events);
    let mut replayed = SessionTracker::new(Game::Poe1);
    replayed.set_character(Some("MyWitch".into()));
    replayed.replay(&from_file, ReplayScope::SinceLastLogin);
    assert_eq!(replayed.summary(None), session.summary(None));
    assert_eq!(replayed.map_runs(), session.map_runs());
    let restored: SessionTracker = serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(restored.summary(None), session.summary(None));
    let restored: TradeTracker = serde_json::from_str(&serde_json::to_string(&trades).unwrap()).unwrap();
    assert_eq!(restored.requests(), trades.requests());
    assert_eq!(restored.history(), trades.history());
}
