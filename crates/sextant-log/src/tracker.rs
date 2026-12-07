//! [`TradeTracker`]: turns whisper/area/trade log events into a list of active
//! trade requests plus a history of completed trades.

use crate::event::{EventKind, LogEvent, LogTime};
use crate::whisper::{OfferKind, TradeOffer, parse_trade_whisper};
use serde::{Deserialize, Serialize};
use sextant_core::game::Game;

/// Who started the trade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TradeDirection {
    /// Someone wants to buy from us (we received the whisper).
    Incoming,
    /// We want to buy from someone (we sent the whisper).
    Outgoing,
}

/// One active trade request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TradeRequest {
    /// Tracker-unique id, stable for the lifetime of the request.
    pub id: u64,
    /// Incoming (we sell) or outgoing (we buy).
    pub direction: TradeDirection,
    /// The other player's character name.
    pub player: String,
    /// Their guild tag, for incoming whispers.
    pub guild: Option<String>,
    /// What is being traded.
    pub offer: TradeOffer,
    /// When the first whisper was seen.
    pub received: LogTime,
    /// When the most recent duplicate whisper was seen.
    pub last_seen: LogTime,
    /// How many times the same whisper arrived (1 = no repeats).
    pub repeats: u32,
    /// The other player is currently in our area.
    pub partner_in_area: bool,
    /// The other player was in our area at some point and left.
    pub partner_left: bool,
    /// Number of cancelled trade windows attributed to this request.
    pub cancelled_trades: u32,
    /// Other whispers exchanged with this player after the request (most recent last).
    pub messages: Vec<String>,
}

impl TradeRequest {
    /// Seconds since the request was first received.
    pub fn age_secs(&self, now: LogTime) -> i64 {
        now.secs_since(self.received).max(0)
    }
}

/// A finished trade, for history and CSV export.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompletedTrade {
    /// When the trade window was accepted.
    pub time: LogTime,
    /// Game.
    pub game: Game,
    /// Whether we sold (incoming) or bought (outgoing).
    pub direction: TradeDirection,
    /// The other player.
    pub player: String,
    /// Item name.
    pub item: String,
    /// Item quantity for bulk trades.
    pub item_amount: Option<f64>,
    /// Price amount.
    pub price_amount: Option<f64>,
    /// Price currency.
    pub price_currency: Option<String>,
    /// League.
    pub league: Option<String>,
    /// Seconds between the first whisper and the completed trade.
    pub duration_secs: i64,
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn csv_num(n: Option<f64>) -> String {
    n.map(|v| v.to_string()).unwrap_or_default()
}

/// Renders trades as CSV (RFC 4180 quoting) with a header row.
pub fn to_csv(trades: &[CompletedTrade]) -> String {
    let mut out = String::from("time,game,direction,player,item,item_amount,price_amount,price_currency,league,duration_secs\n");
    for t in trades {
        let fields = [
            t.time.to_string(),
            t.game.short().to_string(),
            match t.direction {
                TradeDirection::Incoming => "sold".to_string(),
                TradeDirection::Outgoing => "bought".to_string(),
            },
            csv_field(&t.player),
            csv_field(&t.item),
            csv_num(t.item_amount),
            csv_num(t.price_amount),
            csv_field(t.price_currency.as_deref().unwrap_or("")),
            csv_field(t.league.as_deref().unwrap_or("")),
            t.duration_secs.to_string(),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

/// What changed after feeding an event, so a UI knows when to notify.
#[derive(Clone, Debug, PartialEq)]
pub enum TradeChange {
    /// A new request appeared (play a sound, show a card).
    NewRequest(u64),
    /// The same whisper arrived again.
    Repeated(u64),
    /// The other player joined our area.
    PartnerJoined(u64),
    /// The other player left our area.
    PartnerLeft(u64),
    /// A trade window was cancelled.
    TradeCancelled(u64),
    /// The trade completed; the request moved to the history.
    Completed(CompletedTrade),
    /// A non-trade whisper from/to a player with an active request.
    Message(u64),
}

/// Pure state machine tracking trade requests. Feed it every [`LogEvent`].
#[derive(Clone, Debug, Default)]
pub struct TradeTracker {
    next_id: u64,
    requests: Vec<TradeRequest>,
    history: Vec<CompletedTrade>,
    /// Players currently in our area.
    present: Vec<String>,
}

fn same_offer(a: &TradeOffer, b: &TradeOffer) -> bool {
    a.kind == b.kind && a.item.eq_ignore_ascii_case(&b.item) && a.position == b.position && a.stash_tab == b.stash_tab && a.league == b.league
}

impl TradeTracker {
    /// Empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Restores a previously persisted history.
    pub fn with_history(history: Vec<CompletedTrade>) -> Self {
        Self { history, ..Self::default() }
    }

    /// Active requests, oldest first.
    pub fn requests(&self) -> &[TradeRequest] {
        &self.requests
    }

    /// Active incoming requests (people buying from us).
    pub fn incoming(&self) -> impl Iterator<Item = &TradeRequest> {
        self.requests.iter().filter(|r| r.direction == TradeDirection::Incoming)
    }

    /// Active outgoing requests (we are buying).
    pub fn outgoing(&self) -> impl Iterator<Item = &TradeRequest> {
        self.requests.iter().filter(|r| r.direction == TradeDirection::Outgoing)
    }

    /// Looks up an active request.
    pub fn get(&self, id: u64) -> Option<&TradeRequest> {
        self.requests.iter().find(|r| r.id == id)
    }

    /// Completed trades, oldest first.
    pub fn history(&self) -> &[CompletedTrade] {
        &self.history
    }

    /// Removes a request (user dismissed it).
    pub fn dismiss(&mut self, id: u64) -> Option<TradeRequest> {
        let i = self.requests.iter().position(|r| r.id == id)?;
        Some(self.requests.remove(i))
    }

    /// Manually marks a request as completed (e.g. the user clicked "done").
    pub fn complete(&mut self, id: u64, now: LogTime) -> Option<CompletedTrade> {
        let i = self.requests.iter().position(|r| r.id == id)?;
        Some(self.finish(i, now))
    }

    /// Drops requests older than `max_age_secs` whose partner is not in the area.
    /// Returns the removed requests.
    pub fn expire(&mut self, now: LogTime, max_age_secs: i64) -> Vec<TradeRequest> {
        let (old, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition(|r| !r.partner_in_area && now.secs_since(r.last_seen) > max_age_secs);
        self.requests = keep;
        old
    }

    fn finish(&mut self, index: usize, now: LogTime) -> CompletedTrade {
        let r = self.requests.remove(index);
        let done = CompletedTrade {
            time: now,
            game: r.offer.game,
            direction: r.direction,
            player: r.player,
            item: r.offer.item,
            item_amount: r.offer.item_amount,
            price_amount: r.offer.price.as_ref().map(|p| p.amount),
            price_currency: r.offer.price.map(|p| p.currency),
            league: r.offer.league,
            duration_secs: now.secs_since(r.received).max(0),
        };
        self.history.push(done.clone());
        done
    }

    /// The request a trade-window event most likely belongs to: the most recent
    /// incoming request whose buyer is in our area, else the most recent outgoing one
    /// (we are in the seller's hideout and cannot see their name in the log).
    fn trade_partner_index(&self) -> Option<usize> {
        self.requests
            .iter()
            .rposition(|r| r.direction == TradeDirection::Incoming && r.partner_in_area)
            .or_else(|| self.requests.iter().rposition(|r| r.direction == TradeDirection::Outgoing))
    }

    fn on_whisper(&mut self, ev: &LogEvent, direction: TradeDirection, player: &str, guild: Option<&String>, text: &str) -> Option<TradeChange> {
        let Some(offer) = parse_trade_whisper(text, ev.game) else {
            // Plain chat with someone we are trading with.
            let r = self.requests.iter_mut().rev().find(|r| r.player == player)?;
            let who = if direction == TradeDirection::Incoming { player } else { "me" };
            r.messages.push(format!("{who}: {text}"));
            return Some(TradeChange::Message(r.id));
        };
        if let Some(r) = self.requests.iter_mut().find(|r| r.direction == direction && r.player == player && same_offer(&r.offer, &offer)) {
            r.repeats += 1;
            r.last_seen = ev.time;
            r.offer = offer; // keep the latest price / trailing text
            return Some(TradeChange::Repeated(r.id));
        }
        self.next_id += 1;
        let id = self.next_id;
        let in_area = direction == TradeDirection::Incoming && self.present.iter().any(|p| p == player);
        self.requests.push(TradeRequest {
            id,
            direction,
            player: player.to_string(),
            guild: guild.cloned(),
            offer,
            received: ev.time,
            last_seen: ev.time,
            repeats: 1,
            partner_in_area: in_area,
            partner_left: false,
            cancelled_trades: 0,
            messages: Vec::new(),
        });
        Some(TradeChange::NewRequest(id))
    }

    /// Feeds one event. Returns what changed, if anything trade-related did.
    pub fn feed(&mut self, ev: &LogEvent) -> Option<TradeChange> {
        match &ev.kind {
            EventKind::WhisperFrom { player, guild, text } => self.on_whisper(ev, TradeDirection::Incoming, player, guild.as_ref(), text),
            EventKind::WhisperTo { player, text } => self.on_whisper(ev, TradeDirection::Outgoing, player, None, text),
            EventKind::PlayerJoined { player } => {
                if !self.present.contains(player) {
                    self.present.push(player.clone());
                }
                let mut hit = None;
                for r in self.requests.iter_mut().filter(|r| r.direction == TradeDirection::Incoming && &r.player == player) {
                    r.partner_in_area = true;
                    r.partner_left = false;
                    hit.get_or_insert(r.id);
                }
                hit.map(TradeChange::PartnerJoined)
            }
            EventKind::PlayerLeft { player } => {
                self.present.retain(|p| p != player);
                let mut hit = None;
                for r in self.requests.iter_mut().filter(|r| r.direction == TradeDirection::Incoming && &r.player == player) {
                    if r.partner_in_area {
                        r.partner_in_area = false;
                        r.partner_left = true;
                        hit.get_or_insert(r.id);
                    }
                }
                hit.map(TradeChange::PartnerLeft)
            }
            EventKind::AreaEntered { .. } => {
                // We changed area: nobody we knew is "here" any more.
                self.present.clear();
                for r in &mut self.requests {
                    r.partner_in_area = false;
                }
                None
            }
            EventKind::TradeAccepted => {
                let i = self.trade_partner_index()?;
                Some(TradeChange::Completed(self.finish(i, ev.time)))
            }
            EventKind::TradeCancelled => {
                let i = self.trade_partner_index()?;
                let r = &mut self.requests[i];
                r.cancelled_trades += 1;
                Some(TradeChange::TradeCancelled(r.id))
            }
            _ => None,
        }
    }

    /// `true` when the offer is a bulk exchange (helper for UI icons).
    pub fn is_bulk(request: &TradeRequest) -> bool {
        request.offer.kind == OfferKind::Bulk
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::parse_line;

    fn ev(clock: &str, payload: &str) -> LogEvent {
        parse_line(&format!("2024/12/07 {clock} 1 cff945b9 [INFO Client 1] {payload}"), Game::Poe1)
            .unwrap_or_else(|| panic!("line did not parse: {payload}"))
    }

    const BUY_TABULA: &str = "@From <TAG> Buyer_One: Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard (stash tab \"HANDEL\"; position: left 5, top 1)";

    #[test]
    fn incoming_trade_full_lifecycle() {
        let mut t = TradeTracker::new();
        let id = match t.feed(&ev("12:00:00", BUY_TABULA)) {
            Some(TradeChange::NewRequest(id)) => id,
            other => panic!("{other:?}"),
        };
        // The buyer spams the same whisper: deduplicated.
        assert_eq!(t.feed(&ev("12:00:20", BUY_TABULA)), Some(TradeChange::Repeated(id)));
        assert_eq!(t.requests().len(), 1);
        let r = t.get(id).unwrap();
        assert_eq!(r.repeats, 2);
        assert_eq!(r.guild.as_deref(), Some("TAG"));
        assert_eq!(r.offer.item, "Tabula Rasa Simple Robe");
        assert_eq!(r.age_secs(LogTime::new(2024, 12, 7, 12, 1, 0)), 60);
        assert!(!r.partner_in_area);

        // Unrelated players do not matter.
        assert_eq!(t.feed(&ev("12:00:30", ": Somebody has joined the area.")), None);
        assert_eq!(t.feed(&ev("12:00:40", ": Buyer_One has joined the area.")), Some(TradeChange::PartnerJoined(id)));
        assert!(t.get(id).unwrap().partner_in_area);
        assert_eq!(t.feed(&ev("12:00:50", ": Trade cancelled.")), Some(TradeChange::TradeCancelled(id)));
        assert_eq!(t.get(id).unwrap().cancelled_trades, 1);
        assert_eq!(t.feed(&ev("12:00:55", "@From Buyer_One: oops misclick")), Some(TradeChange::Message(id)));
        assert_eq!(t.get(id).unwrap().messages, vec!["Buyer_One: oops misclick"]);

        match t.feed(&ev("12:01:05", ": Trade accepted.")) {
            Some(TradeChange::Completed(done)) => {
                assert_eq!(done.player, "Buyer_One");
                assert_eq!(done.direction, TradeDirection::Incoming);
                assert_eq!(done.price_amount, Some(15.0));
                assert_eq!(done.price_currency.as_deref(), Some("chaos"));
                assert_eq!(done.duration_secs, 65);
            }
            other => panic!("{other:?}"),
        }
        assert!(t.requests().is_empty());
        assert_eq!(t.history().len(), 1);
        // A later accept with nothing pending is ignored.
        assert_eq!(t.feed(&ev("12:02:00", ": Trade accepted.")), None);
    }

    #[test]
    fn different_items_from_same_buyer_are_separate_requests() {
        let mut t = TradeTracker::new();
        t.feed(&ev("12:00:00", BUY_TABULA));
        t.feed(&ev(
            "12:00:05",
            "@From Buyer_One: Hi, I would like to buy your Goldrim Leather Cap listed for 1 chaos in Standard (stash tab \"HANDEL\"; position: left 1, top 1)",
        ));
        assert_eq!(t.incoming().count(), 2);
        assert_eq!(t.outgoing().count(), 0);
    }

    #[test]
    fn trade_accept_prefers_buyer_who_is_present() {
        let mut t = TradeTracker::new();
        t.feed(&ev("12:00:00", BUY_TABULA));
        t.feed(&ev(
            "12:00:10",
            "@From Second_Buyer: Hi, I'd like to buy your 10 Chaos Orb for my 1 Divine Orb in Standard.",
        ));
        t.feed(&ev("12:00:20", ": Buyer_One has joined the area."));
        match t.feed(&ev("12:00:30", ": Trade accepted.")) {
            Some(TradeChange::Completed(done)) => assert_eq!(done.player, "Buyer_One"),
            other => panic!("{other:?}"),
        }
        assert_eq!(t.requests().len(), 1);
        assert!(TradeTracker::is_bulk(&t.requests()[0]));
        // Nobody present and no outgoing request: an accept cannot be attributed.
        assert_eq!(t.feed(&ev("12:00:40", ": Trade accepted.")), None);
    }

    #[test]
    fn partner_leaving_and_area_change_clear_presence() {
        let mut t = TradeTracker::new();
        t.feed(&ev("12:00:00", ": Buyer_One has joined the area."));
        // Whisper arrives while the buyer already stands in our hideout.
        let Some(TradeChange::NewRequest(id)) = t.feed(&ev("12:00:05", BUY_TABULA)) else { panic!() };
        assert!(t.get(id).unwrap().partner_in_area);
        assert_eq!(t.feed(&ev("12:00:10", ": Buyer_One has left the area.")), Some(TradeChange::PartnerLeft(id)));
        let r = t.get(id).unwrap();
        assert!(!r.partner_in_area && r.partner_left);
        t.feed(&ev("12:00:20", ": Buyer_One has joined the area."));
        assert!(t.get(id).unwrap().partner_in_area);
        t.feed(&ev("12:00:30", ": You have entered The Coast."));
        assert!(!t.get(id).unwrap().partner_in_area);
    }

    #[test]
    fn outgoing_trade_completes_in_sellers_hideout() {
        let mut t = TradeTracker::new();
        let Some(TradeChange::NewRequest(id)) = t.feed(&ev(
            "13:00:00",
            "@To SellerGuy: Hi, I would like to buy your Rift Grip Sapphire Ring listed for 3 exalted in Standard (stash tab \"Q1\"; position: left 7, top 12)",
        )) else {
            panic!()
        };
        assert_eq!(t.outgoing().count(), 1);
        assert_eq!(t.feed(&ev("13:00:10", "@From SellerGuy: inv sent")), Some(TradeChange::Message(id)));
        t.feed(&ev("13:00:20", ": You have entered Celestial Hideout."));
        match t.feed(&ev("13:00:40", ": Trade accepted.")) {
            Some(TradeChange::Completed(done)) => {
                assert_eq!(done.direction, TradeDirection::Outgoing);
                assert_eq!(done.player, "SellerGuy");
                assert_eq!(done.item, "Rift Grip Sapphire Ring");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn dismiss_expire_and_manual_complete() {
        let mut t = TradeTracker::new();
        let Some(TradeChange::NewRequest(a)) = t.feed(&ev("12:00:00", BUY_TABULA)) else { panic!() };
        let Some(TradeChange::NewRequest(b)) = t.feed(&ev("12:10:00", "@From Late_Buyer: wtb Exalted Orb listed for 1/2 divine in Standard")) else {
            panic!()
        };
        let expired = t.expire(LogTime::new(2024, 12, 7, 12, 11, 0), 300);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].id, a);
        assert!(t.dismiss(a).is_none());
        let done = t.complete(b, LogTime::new(2024, 12, 7, 12, 12, 0)).unwrap();
        assert_eq!(done.price_amount, Some(0.5));
        assert!(t.requests().is_empty());
    }

    #[test]
    fn history_exports_csv_and_roundtrips_through_serde() {
        let trades = vec![
            CompletedTrade {
                time: LogTime::new(2024, 12, 7, 12, 1, 5),
                game: Game::Poe1,
                direction: TradeDirection::Incoming,
                player: "Buyer_One".into(),
                item: "Tabula Rasa, \"the\" Robe".into(),
                item_amount: None,
                price_amount: Some(15.0),
                price_currency: Some("chaos".into()),
                league: Some("Standard".into()),
                duration_secs: 65,
            },
            CompletedTrade {
                time: LogTime::new(2024, 12, 7, 13, 0, 0),
                game: Game::Poe2,
                direction: TradeDirection::Outgoing,
                player: "Seller".into(),
                item: "Exalted Orb".into(),
                item_amount: Some(120.0),
                price_amount: Some(1.5),
                price_currency: Some("Divine Orb".into()),
                league: None,
                duration_secs: 30,
            },
        ];
        let csv = to_csv(&trades);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "time,game,direction,player,item,item_amount,price_amount,price_currency,league,duration_secs");
        assert_eq!(lines[1], "2024/12/07 12:01:05,poe1,sold,Buyer_One,\"Tabula Rasa, \"\"the\"\" Robe\",,15,chaos,Standard,65");
        assert_eq!(lines[2], "2024/12/07 13:00:00,poe2,bought,Seller,Exalted Orb,120,1.5,Divine Orb,,30");
        let json = serde_json::to_string(&trades).unwrap();
        let back: Vec<CompletedTrade> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, trades);
        assert_eq!(TradeTracker::with_history(back).history().len(), 2);
    }
}
