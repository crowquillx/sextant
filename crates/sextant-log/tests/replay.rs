//! Replays a realistic `Client.txt` excerpt through the tailer, the parser and all trackers.

use sextant_log::{
    AreaKind, EventKind, Game, StartAt, TailReader, TradeChange, TradeDirection, TradeTracker, SessionTracker, parse_line, to_csv,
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
        changes.extend(trades.feed(ev));
        session.feed(ev);
    }

    assert!(matches!(changes[0], TradeChange::NewRequest(1)));
    assert!(matches!(changes[1], TradeChange::Repeated(1)));
    assert!(matches!(changes[2], TradeChange::Message(1)));
    assert!(matches!(changes[3], TradeChange::PartnerJoined(1)));
    assert!(matches!(changes[4], TradeChange::Completed(_)));
    assert!(matches!(changes[5], TradeChange::NewRequest(2)));
    assert_eq!(changes.len(), 6);

    let sold = &trades.history()[0];
    assert_eq!((sold.player.as_str(), sold.item.as_str(), sold.price_amount), ("Buyer_One", "Tabula Rasa Simple Robe", Some(15.0)));
    assert_eq!(sold.duration_secs, 175);
    assert!(to_csv(trades.history()).contains("2026/12/07 19:06:05,poe1,sold,Buyer_One,Tabula Rasa Simple Robe,,15,chaos,Standard,175"));
    let buying = trades.outgoing().next().unwrap();
    assert_eq!(buying.direction, TradeDirection::Outgoing);
    assert_eq!((buying.player.as_str(), buying.offer.item_amount), ("SellerGuy", Some(2.0)));

    let s = session.summary(None);
    assert_eq!(s.maps_entered, 1);
    assert_eq!(s.secs_in_maps, 210);
    assert_eq!(s.secs_in_hideout, 105 + 235);
    assert_eq!((s.deaths, s.levels_gained, s.character_level), (1, 1, Some(92)));
    assert_eq!(s.afk_secs, 120);
    assert_eq!(s.current_area.unwrap().kind, AreaKind::Hideout);
}
