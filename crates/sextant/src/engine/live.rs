//! Live search: saved searches the trade site watches, telling us about new listings as they
//! are put up.
//!
//! A search is watched only once the player asks for it, with their own pathofexile.com session,
//! and for as long as they stay in that game and league. Nothing is ever bought, whispered or
//! travelled to by itself: a find makes a sound, and the player opens it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use sextant_core::Game;
use sextant_net::trade::SearchResult;
use sextant_net::{FETCH_BATCH, Listing, LiveEnd, LiveEvent, NetError, TradeClient};

use super::price::{Body, Done, Results, spawn};
use super::{Engine, Msg};
use crate::ui::model::*;
use crate::ui::panel::Tab;
use crate::ui::settings::Sound;

/// Searches watched at once. The site allows more; the player's attention does not.
const MAX_WATCHES: usize = 5;
/// Finds kept per search, newest first.
const MAX_HITS: usize = 30;
/// Time between two fetches of one search, so a broad one leaves the rate limit to price checks.
const FETCH_SPACING: Duration = Duration::from_secs(3);
/// Connections that fail this many times in a row end the search…
const MAX_FAILURES: u32 = 6;
/// …and one that lasted this long starts the count again.
const STEADY: Duration = Duration::from_secs(5 * 60);
/// A connection the site accepted and that lasted this long ends the run of failures too.
const HELD: Duration = Duration::from_secs(30);
const STOP_POLL: Duration = Duration::from_millis(250);

/// How one watched search is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveState {
    Connecting,
    Live,
    /// The connection was lost; it is tried again by itself.
    Waiting(String),
    /// It ended, and says why.
    Ended(String),
}

/// News from the thread watching a search.
pub struct LiveNews {
    /// Which run of which search: an answer from one that was stopped is dropped.
    run: u64,
    what: What,
}

enum What {
    State(LiveState),
    /// The search id the site gave, needed to act on what is found.
    Id(String),
    Found(Vec<Listing>),
    SessionRefused,
}

pub(super) struct Watch {
    saved: u64,
    run: u64,
    game: Game,
    league: String,
    name: String,
    body: Value,
    stop: Arc<AtomicBool>,
    state: LiveState,
    id: String,
    /// Newest first.
    hits: Vec<Listing>,
    unseen: usize,
    last_hit: Option<Instant>,
}

impl Watch {
    fn running(&self) -> bool {
        !matches!(self.state, LiveState::Ended(_))
    }

    /// Starts this watch's thread as run `run`, stopping the one before (whose news is then
    /// dropped, its run being gone).
    fn connect(&mut self, run_id: u64, client: Arc<TradeClient>, bus: &crate::bus::Bus) {
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::new(AtomicBool::new(false));
        self.run = run_id;
        self.state = LiveState::Connecting;
        let (league, body, stop, bus) = (self.league.clone(), self.body.clone(), self.stop.clone(), bus.clone());
        spawn("live", move || run(&client, &league, &body, &stop, |what| bus.post(Msg::Done(Done::Live(LiveNews { run: run_id, what })))));
    }
}

#[derive(Default)]
pub(super) struct LiveWatches {
    watches: Vec<Watch>,
    runs: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// How long to wait before the `failures`th attempt to connect again.
fn backoff(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 | 1 => 5,
        2 => 10,
        3 => 20,
        4 => 40,
        _ => 60,
    })
}

/// Sleeps, unless told to stop. `false` when it was.
fn nap(stop: &AtomicBool, time: Duration) -> bool {
    let until = Instant::now() + time;
    while Instant::now() < until {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(STOP_POLL.min(until.saturating_duration_since(Instant::now())));
    }
    !stop.load(Ordering::Relaxed)
}

/// Adds what was found to what is already known, newest first. Returns how many are news, and
/// the newest of them: a listing seen before is only news when its price changed.
fn add_hits(hits: &mut Vec<Listing>, found: Vec<Listing>) -> (usize, Option<Listing>) {
    let (mut news, mut newest) = (0, None);
    for listing in found.into_iter().filter(|l| !l.gone) {
        let known = hits.iter().position(|h| h.id == listing.id).map(|at| hits.remove(at));
        if known.is_none_or(|k| k.price != listing.price) {
            news += 1;
            newest = Some(listing.clone());
        }
        hits.insert(0, listing);
    }
    hits.truncate(MAX_HITS);
    (news, newest)
}

/// Runs on its own thread until stopped or beyond help.
fn run(client: &TradeClient, league: &str, body: &Value, stop: &AtomicBool, tell: impl Fn(What)) {
    let mut id: Option<String> = None;
    // `failures` sets how long to wait; `strikes` count the ones an outage does not explain,
    // and end the watch.
    let (mut failures, mut strikes) = (0, 0);
    let end = |why: String| tell(What::State(LiveState::Ended(why)));
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        tell(What::State(LiveState::Connecting));
        let wait;
        let why;
        match &id {
            // The site watches a search it has run before.
            None => match client.search(league, body) {
                Ok(found) => {
                    tell(What::Id(found.id.clone()));
                    id = Some(found.id);
                    continue;
                }
                Err(NetError::SessionExpired) => return tell(What::SessionRefused),
                Err(NetError::RateLimited { retry_after, .. }) => {
                    wait = retry_after.max(Duration::from_secs(5));
                    why = "Rate limited by the trade site".to_owned();
                }
                // Being offline is waited out however long it lasts: the watch is still wanted.
                Err(NetError::Offline(_)) => {
                    failures = (failures + 1).min(MAX_FAILURES - 1);
                    wait = backoff(failures);
                    why = "The trade site is unreachable".to_owned();
                }
                // Maintenance or an overloaded site is waited out the same way.
                Err(NetError::Http { status: status @ 500..=599, .. }) => {
                    failures = (failures + 1).min(MAX_FAILURES - 1);
                    wait = backoff(failures);
                    why = format!("The trade site returned an error ({status})");
                }
                // A page in place of an answer may pass; one that stays means the site changed.
                Err(NetError::Decode(_)) => {
                    failures = (failures + 1).min(MAX_FAILURES - 1);
                    strikes += 1;
                    wait = backoff(failures);
                    why = "The trade site's response could not be read".to_owned();
                }
                Err(e) => return end(e.to_string()),
            },
            Some(query) => {
                let target = match client.live_target(league, query) {
                    Ok(target) => target,
                    Err(NetError::SessionRequired) => return tell(What::SessionRefused),
                    Err(NetError::InvalidInput(why)) => return end(format!("{}.", why.trim_end_matches('.'))),
                    Err(e) => return end(e.to_string()),
                };
                let since = Instant::now();
                let mut fetched: Option<Instant> = None;
                let mut ready = false;
                let over = sextant_net::live::watch(&target, stop, |event| match event {
                    LiveEvent::Ready => {
                        ready = true;
                        tell(What::State(LiveState::Live));
                    }
                    // A message can name up to a hundred listings; they are loaded ten at a time.
                    LiveEvent::New(ids) => {
                        for batch in ids.chunks(FETCH_BATCH) {
                            if let Some(at) = fetched
                                && !nap(stop, FETCH_SPACING.saturating_sub(at.elapsed()))
                            {
                                return;
                            }
                            let mut got = client.fetch(batch, query);
                            if let Err(NetError::RateLimited { retry_after, .. }) = &got
                                && *retry_after <= Duration::from_secs(60)
                                && nap(stop, *retry_after)
                            {
                                got = client.fetch(batch, query);
                            }
                            fetched = Some(Instant::now());
                            match got {
                                Ok(listings) => {
                                    tell(What::State(LiveState::Live));
                                    tell(What::Found(listings));
                                }
                                Err(NetError::SessionExpired) => return tell(What::SessionRefused),
                                // The next one may work; until then the player knows one was missed.
                                Err(e) => tell(What::State(LiveState::Waiting(format!("A new listing could not be loaded ({e})")))),
                            }
                        }
                    }
                });
                // A connection that was accepted and held for a while is a good one, however it
                // ended: the next attempt starts the count again.
                if since.elapsed() >= STEADY || (ready && since.elapsed() >= HELD) {
                    (failures, strikes) = (0, 0);
                }
                failures += 1;
                if !matches!(over, LiveEnd::Unreachable(_)) {
                    strikes += 1;
                }
                match over {
                    LiveEnd::Stopped => return,
                    LiveEnd::SessionRefused => return tell(What::SessionRefused),
                    LiveEnd::SearchGone => {
                        id = None;
                        wait = backoff(failures);
                        why = "The search expired on the trade site".to_owned();
                    }
                    LiveEnd::RateLimited(time) => {
                        wait = time.unwrap_or(Duration::from_secs(60)).max(backoff(failures));
                        why = "Rate limited by the trade site".to_owned();
                    }
                    LiveEnd::Dropped(text) => {
                        wait = backoff(failures);
                        why = text;
                    }
                    // Waited out however long it lasts, as an unreachable search is.
                    LiveEnd::Unreachable(text) => {
                        failures = failures.min(MAX_FAILURES - 1);
                        wait = backoff(failures);
                        why = text;
                    }
                }
            }
        }
        if strikes >= MAX_FAILURES {
            return end(format!("Stopped after {strikes} attempts ({why})."));
        }
        tell(What::State(LiveState::Waiting(format!("{why}; trying again in {}", super::listing::fmt_span(wait.as_secs().max(1) as i64)))));
        if !nap(stop, wait) {
            return;
        }
    }
}

fn price_text(l: &Listing) -> String {
    l.price.as_ref().map_or_else(|| "no price".to_owned(), |p| format!("{} {}", fmt_amount(p.amount), currency_short(&p.currency)))
}

impl Engine {
    /// The state of a saved search being watched, for its row.
    pub(super) fn live_row(&self, saved: u64) -> Option<LiveRow> {
        let w = self.live.watches.iter().find(|w| w.saved == saved)?;
        let (status, tone) = match &w.state {
            LiveState::Connecting => ("Connecting…".to_owned(), Tone::Neutral),
            LiveState::Live if w.hits.is_empty() => ("Watching for new listings".to_owned(), Tone::Good),
            LiveState::Live => (match w.last_hit {
                Some(t) => format!("Watching · newest {} ago", super::listing::fmt_age(t.elapsed().as_secs() as i64)),
                None => "Watching for new listings".to_owned(),
            }, Tone::Good),
            LiveState::Waiting(why) => (why.clone(), Tone::Warn),
            LiveState::Ended(why) => (why.clone(), Tone::Bad),
        };
        Some(LiveRow { status, tone, running: w.running(), hits: w.hits.len(), unseen: w.unseen })
    }

    pub(super) fn live_start(&mut self, saved: u64) {
        let Some(s) = self.saved.iter().find(|s| s.id == saved && s.game == self.active.short()).cloned() else { return };
        self.live.watches.retain(|w| w.saved != saved || w.running());
        if self.live.watches.iter().any(|w| w.saved == saved) {
            return;
        }
        if s.exchange {
            return self.toast("Only item searches can be watched: the trade site has no live bulk exchange.", Tone::Warn, 4);
        }
        if self.live.watches.iter().filter(|w| w.running()).count() >= MAX_WATCHES {
            return self.toast(format!("Already watching {MAX_WATCHES} searches; stop one first."), Tone::Warn, 4);
        }
        self.sync_trade_session();
        let game = self.active;
        let client = self.g(game).client.clone();
        if !client.has_session() {
            return self.toast("The trade site's live search needs your session. Sign in under Settings → General.", Tone::Warn, 5);
        }
        let mut watch = Watch {
            saved,
            run: 0,
            game,
            league: self.league(game),
            name: s.name,
            body: s.body,
            stop: Arc::new(AtomicBool::new(false)),
            state: LiveState::Connecting,
            id: String::new(),
            hits: Vec::new(),
            unseen: 0,
            last_hit: None,
        };
        self.live.runs += 1;
        watch.connect(self.live.runs, client, &self.bus);
        self.live.watches.push(watch);
        self.push_saved();
    }

    /// The trade clients carry another session now: the watches connect again with it (what
    /// they found is kept), or stop without one. A watch left on the old session would go on
    /// with a cookie the site may since have replaced, and report its refusal as the new one's.
    pub(super) fn live_follow_session(&mut self) {
        if !self.live.watches.iter().any(Watch::running) {
            return;
        }
        let client = self.g(self.active).client.clone();
        if !client.has_session() {
            return self.live_stop_all("your session ended");
        }
        let bus = self.bus.clone();
        let live = &mut self.live;
        for w in live.watches.iter_mut().filter(|w| w.running()) {
            live.runs += 1;
            w.connect(live.runs, client.clone(), &bus);
        }
        self.push_saved_rows();
    }

    pub(super) fn live_stop(&mut self, saved: u64) {
        self.live.watches.retain(|w| w.saved != saved);
        self.push_saved();
    }

    /// Ends every watch, when what they are watching is no longer what is being played.
    pub(super) fn live_stop_all(&mut self, why: &str) {
        let running = self.live.watches.iter().filter(|w| w.running()).count();
        if self.live.watches.is_empty() {
            return;
        }
        self.live.watches.clear();
        if running > 0 {
            self.toast(format!("Live search stopped: {why}"), Tone::Neutral, 4);
        }
        self.push_saved();
    }

    /// Called every second: watches end with the league or game they were started in.
    pub(super) fn tick_live(&mut self) {
        if self.live.watches.is_empty() {
            return;
        }
        if self.live.watches.iter().any(|w| w.game != self.active) {
            return self.live_stop_all("you switched games");
        }
        let league = self.league(self.active);
        if self.live.watches.iter().any(|w| w.league != league) {
            return self.live_stop_all("the league changed");
        }
        // Renamed, or the age of the last find moved on.
        for w in &mut self.live.watches {
            if let Some(s) = self.saved.iter().find(|s| s.id == w.saved) {
                w.name.clone_from(&s.name);
            }
        }
        if self.ui.panel_shown() {
            self.push_saved_rows();
        }
    }

    pub(super) fn on_live(&mut self, news: LiveNews) {
        let Some(at) = self.live.watches.iter().position(|w| w.run == news.run) else { return };
        match news.what {
            What::State(state) => {
                let w = &mut self.live.watches[at];
                w.state = state;
                if let LiveState::Ended(why) = &w.state {
                    let text = format!("Live search “{}” ended: {why}", w.name);
                    self.toast(text, Tone::Bad, 6);
                }
            }
            What::Id(id) => self.live.watches[at].id = id,
            What::SessionRefused => {
                // The other watches go on; they stop when the session turns out to be over.
                let w = &mut self.live.watches[at];
                w.state = LiveState::Ended("the trade site refused your session; start it again once you are signed in".into());
                let text = format!("Live search “{}” stopped: the trade site refused your session", w.name);
                self.toast(text, Tone::Bad, 6);
                self.session_refused();
            }
            What::Found(listings) => {
                let w = &mut self.live.watches[at];
                let (news, newest) = add_hits(&mut w.hits, listings);
                if let Some(l) = newest {
                    w.unseen = (w.unseen + news).min(w.hits.len());
                    w.last_hit = Some(Instant::now());
                    let more = if news > 1 { format!(" and {} more", news - 1) } else { String::new() };
                    let price = if l.price.is_some() { format!(" for {}", price_text(&l)) } else { " (no listed price)".to_owned() };
                    let text = format!("{}: {}{price}{more}", w.name, l.item.full_name());
                    self.forward(format!("Live search · {text}"));
                    self.toast(text, Tone::Good, 8);
                    if self.cfg.trade.sound_on_live {
                        self.ui.play(Sound::Live);
                    }
                }
            }
        }
        self.push_saved_rows();
    }

    /// Puts what a watched search found into the Market tab, where it can be acted on. Without
    /// a search named, the one with the newest find.
    pub(super) fn live_show(&mut self, saved: Option<u64>) {
        let found = self.live.watches.iter_mut().filter(|w| saved.is_none_or(|s| w.saved == s) && !w.hits.is_empty()).max_by_key(|w| w.last_hit);
        let Some(w) = found else {
            let text = if self.live.watches.is_empty() { "No search is being watched. Save a search, then press Watch beside it on the Market tab." } else { "Nothing new has been listed yet." };
            return self.toast(text, Tone::Neutral, 4);
        };
        w.unseen = 0;
        let total = w.hits.len();
        let results = Results {
            game: w.game,
            league: w.league.clone(),
            id: w.id.clone(),
            total: total as u64,
            search: SearchResult { id: w.id.clone(), total: total as u64, result: w.hits.iter().map(|l| l.id.clone()).collect(), ..SearchResult::default() },
            fetched: total,
            listings: w.hits.clone(),
            row_index: Vec::new(),
            exchange: Vec::new(),
            bulk: false,
            wanted: None,
            confirm: None,
            fetch_note: None,
            body: Some(w.body.clone()),
            summary: None,
            more_pending: false,
        };
        let title = format!("{} · newest first", w.name);
        self.market_last = Some((w.name.clone(), Body::Search(w.body.clone())));
        self.market_show(title, results);
        self.push_saved_rows();
        self.ui.update_panel(|s| s.tab = Tab::Market);
        if !self.ui.panel_shown() {
            self.show_panel(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn listing(id: &str, price: f64) -> Listing {
        let json = serde_json::json!({"result": [{"id": id, "listing": {"account": {"name": "seller#1"}, "price": {"type": "~price", "amount": price, "currency": "divine"}}, "item": {"name": "Headhunter", "typeLine": "Leather Belt", "baseType": "Leather Belt"}}]});
        sextant_net::parse_fetch(&json.to_string()).unwrap().remove(0)
    }

    #[test]
    fn finds_are_newest_first_and_counted_once() {
        let mut hits = Vec::new();
        assert_eq!(add_hits(&mut hits, vec![listing("a", 1.0), listing("b", 2.0)]).0, 2);
        assert_eq!(hits.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(add_hits(&mut hits, vec![listing("a", 1.0)]), (0, None), "the same listing again");
        assert_eq!(add_hits(&mut hits, vec![listing("a", 0.5)]).0, 1, "cheaper now");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].price.as_ref().unwrap().amount, 0.5);
        let gone = Listing { gone: true, ..listing("c", 1.0) };
        assert_eq!(add_hits(&mut hits, vec![gone]).0, 0);
        // The notice names the newest listing that is news, not one seen before.
        let (news, newest) = add_hits(&mut hits, vec![listing("x", 3.0), listing("a", 0.5)]);
        assert_eq!((news, newest.map(|l| l.id)), (1, Some("x".to_owned())));
        assert_eq!(hits[0].id, "a", "the listing seen again still moves to the top");
        add_hits(&mut hits, (0..100).map(|i| listing(&i.to_string(), 1.0)).collect());
        assert_eq!(hits.len(), MAX_HITS);
        assert_eq!(hits[0].id, "99");
        assert_eq!(price_text(&hits[0]), "1 div");
    }

    #[test]
    fn attempts_to_reconnect_grow_apart() {
        let waits: Vec<u64> = (0..8).map(|n| backoff(n).as_secs()).collect();
        assert!(waits.is_sorted() && waits[0] >= 5 && waits[7] == 60, "{waits:?}");
        let stop = AtomicBool::new(true);
        let start = Instant::now();
        assert!(!nap(&stop, Duration::from_secs(30)));
        assert!(start.elapsed() < Duration::from_secs(1), "stopping does not wait out the pause");
    }

    #[test]
    fn a_stopped_search_never_reaches_the_network() {
        let client = TradeClient::new(Game::Poe1, sextant_net::ClientConfig { base_url: "http://127.0.0.1:1".into(), ..Default::default() }).unwrap();
        let told = Mutex::new(0);
        run(&client, "Standard", &serde_json::json!({}), &AtomicBool::new(true), |_| *told.lock().unwrap() += 1);
        assert_eq!(*told.lock().unwrap(), 0);
    }
}
