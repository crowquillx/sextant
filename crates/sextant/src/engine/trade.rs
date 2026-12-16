//! Trade notifications (cards, ignore list, away state, history) and the stash highlight.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sextant_core::Game;
use sextant_log::{CompletedTrade, OfferKind, TradeChange, TradeDirection, TradeRequest};
use sextant_net::{LookupHints, PriceIndex};

use super::Engine;
use super::listing::{fmt_age, fmt_span};
use crate::action::Action;
use crate::bus::TradeOp;
use crate::config::Config;
use crate::ui::grid::stash_rect;
use crate::ui::model::*;
use crate::ui::settings::Sound;

/// How long the card of a finished trade stays for the goodbye.
const PARTING: Duration = Duration::from_secs(60);

/// The trade finished last. Its card stays a while for the goodbye: the thanks and the end of
/// the party are a chat line each, with a button each. GGG's rule for macros, as players quote
/// it (forum thread 2077975), is one action for one press, where a chat line or command is one,
/// and no macro that goes through several in turn.
pub(super) struct Parting {
    request: TradeRequest,
    thanked: bool,
    until: Instant,
}

impl Parting {
    fn new(request: TradeRequest, thanked: bool) -> Parting {
        Parting { request, thanked, until: Instant::now() + PARTING }
    }

    /// Whether a trade hotkey means this card rather than the next buyer's: pressed right after
    /// a trade, these three are about the player just dealt with. A second Thanks too: it must
    /// not thank the next buyer for a trade that has not happened.
    fn takes(&self, action: &Action) -> bool {
        match action {
            Action::TradeThanks | Action::TradeDismiss => true,
            Action::TradeKick => self.request.direction == TradeDirection::Incoming,
            _ => false,
        }
    }
}

pub fn history_path(game: Game) -> PathBuf {
    Config::state_dir().join(format!("history-{}.json", game.short()))
}

/// Writes the completed trades of the last `days` days.
pub fn save_history(game: Game, history: &[CompletedTrade], days: u32) {
    if history.is_empty() {
        return;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    // Log timestamps are local time; a day of slack covers every timezone.
    let cutoff = now - (i64::from(days.max(1)) + 1) * 86_400;
    let kept: Vec<&CompletedTrade> = history.iter().filter(|t| t.time.unix_secs() >= cutoff).collect();
    let path = history_path(game);
    crate::store::save_reporting(&path, "Trade history", &kept, false);
}

fn item_text(r: &TradeRequest) -> String {
    match (r.offer.kind, r.offer.item_amount) {
        (OfferKind::Bulk, Some(n)) => format!("{} {}", fmt_amount(n), r.offer.item),
        _ => r.offer.item.clone(),
    }
}

fn price_text(r: &TradeRequest) -> String {
    r.offer.price.as_ref().map(|p| format!("{} {}", fmt_amount(p.amount), p.currency)).unwrap_or_else(|| "your offer".into())
}

/// Fills `{item}`, `{price}`, `{player}` and `{league}` in a message template. What is filled
/// in comes from another player's whisper and is not read for placeholders again.
pub fn fill(template: &str, r: &TradeRequest) -> String {
    let values = [("{item}", item_text(r)), ("{price}", price_text(r)), ("{player}", r.player.clone()), ("{buyer}", r.player.clone()), ("{league}", r.offer.league.clone().unwrap_or_default())];
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (value, read) = values.iter().find(|(name, _)| rest.starts_with(name)).map_or(("{", 1), |(name, value)| (value.as_str(), name.len()));
        out.push_str(value);
        rest = &rest[read..];
    }
    out + rest
}

fn location(r: &TradeRequest) -> String {
    match (&r.offer.stash_tab, r.offer.position) {
        (Some(tab), Some((left, top))) => format!("Stash tab “{tab}” · left {left}, top {top}"),
        (Some(tab), None) => format!("Stash tab “{tab}”"),
        _ => String::new(),
    }
}

/// The name of a whisper's language code, for the card. English is not worth a tag.
pub fn language_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "de" => "German",
        "fr" => "French",
        "pt" => "Portuguese",
        "es" => "Spanish",
        "ru" => "Russian",
        "th" => "Thai",
        "ko" => "Korean",
        _ => return None,
    })
}

/// What a request is waiting on, for the list in Tools → Trades.
fn request_state(r: &TradeRequest) -> String {
    let who = if r.direction == TradeDirection::Incoming { "buyer" } else { "seller" };
    let mut parts = Vec::new();
    if r.partner_in_area {
        parts.push(if r.direction == TradeDirection::Incoming { "buyer is here".to_owned() } else { "you are there".to_owned() });
    } else if r.partner_left {
        parts.push(format!("{who} left"));
    } else {
        parts.push("waiting".to_owned());
    }
    if r.repeats > 1 {
        parts.push(format!("asked {}×", r.repeats));
    }
    if r.cancelled_trades > 0 {
        parts.push(format!("cancelled {}×", r.cancelled_trades));
    }
    if !r.chat.is_empty() {
        parts.push(format!("{} message{}", r.chat.len(), if r.chat.len() == 1 { "" } else { "s" }));
    }
    parts.join(" · ")
}

/// The entry `by` places after `from` in a list that goes round; the first when `from` is not
/// in it.
fn step(list: &[u64], from: Option<u64>, by: i64) -> Option<u64> {
    let len = i64::try_from(list.len()).ok().filter(|n| *n > 0)?;
    let at = from.and_then(|id| list.iter().position(|x| *x == id)).map_or(0, |at| (at as i64 + by).rem_euclid(len));
    list.get(at as usize).copied()
}

/// What an offer comes to in the game's base currency, and for a bulk trade how that compares
/// with poe.ninja's rate. Empty when there is nothing the price does not already say.
pub fn offer_worth(game: Game, index: &PriceIndex, r: &TradeRequest) -> (String, Tone) {
    let base = super::extra::base_currency(game);
    // A whisper names a currency by the site's id ("divine") or by its name ("Divine Orb").
    let unit = |name: &str| index.rates.convert(1.0, name, base).or_else(|| super::extra::entry_worth(game, index, index.lookup(name, None, &LookupHints::default())?));
    let Some((price, unit_price)) = r.offer.price.as_ref().and_then(|p| Some((p, unit(&p.currency)?))) else { return (String::new(), Tone::Neutral) };
    let total = price.amount * unit_price;
    let mut parts = Vec::new();
    if unit_price != 1.0 {
        parts.push(format!("≈ {} {}", fmt_amount(total), currency_short(base)));
    }
    let market = match (r.offer.kind, r.offer.item_amount) {
        (OfferKind::Bulk, Some(n)) if n > 0.0 => unit(&r.offer.item).map(|u| u * n).filter(|m| *m > 0.0),
        _ => None,
    };
    let mut tone = Tone::Neutral;
    if let Some(market) = market {
        let off = (total / market - 1.0) * 100.0;
        parts.push(match off.round() as i64 {
            0 => "poe.ninja's rate".to_owned(),
            n => format!("{}% {} poe.ninja", n.abs(), if n > 0 { "over" } else { "under" }),
        });
        // Being paid less than the rate, or paying more.
        let bad = if r.direction == TradeDirection::Incoming { -off } else { off };
        tone = if bad >= 10.0 { Tone::Warn } else { Tone::Neutral };
    }
    (parts.join(" · "), tone)
}

impl Engine {
    pub(super) fn trade_wanted(&self, r: &TradeRequest) -> bool {
        match r.direction {
            TradeDirection::Incoming => self.cfg.trade.incoming,
            TradeDirection::Outgoing => self.cfg.trade.outgoing,
        }
    }

    /// The banner lines for AFK and Do Not Disturb.
    fn away_lines(&self, game: Game) -> Vec<(String, Tone)> {
        let away = self.g(game).tracker.away();
        let mut out = Vec::new();
        let reply = |r: &Option<String>| r.as_deref().filter(|t| !t.trim().is_empty()).map(|t| format!(" Auto-reply: “{t}”")).unwrap_or_default();
        if away.dnd {
            out.push((format!("Do Not Disturb is on: whispers do not reach you, so no trade request will arrive. Type /dnd in game to turn it off.{}", reply(&away.dnd_reply)), Tone::Bad));
        }
        if away.afk {
            out.push((format!("AFK mode is on: buyers get the auto-reply and may not wait.{}", reply(&away.afk_reply)), Tone::Warn));
        }
        out
    }

    /// Whether the card stack has anything to show.
    pub(super) fn trades_visible(&self, game: Game) -> bool {
        let t = &self.cfg.trade;
        if !t.notifications {
            return false;
        }
        let away = self.g(game).tracker.away();
        let parting = self.g(game).parting.as_ref().map(|p| &p.request);
        self.g(game).tracker.requests().iter().chain(parting).any(|r| self.trade_wanted(r)) || (t.show_away && (away.afk || away.dnd))
    }

    /// Hands the tracker the ignore list, the auto-dismiss switch and the home hideout.
    pub(super) fn apply_trade_config(&mut self) {
        let t = self.cfg.trade.clone();
        for game in Game::ALL {
            let wanted = match game {
                Game::Poe1 => t.poe1_hideout.clone(),
                Game::Poe2 => t.poe2_hideout.clone(),
            }
            .map(|h| h.trim().to_owned())
            .filter(|h| !h.is_empty());
            // The setting may hold the name shown in game; the tracker wants the area id.
            let home = wanted.map(|h| self.g(game).log.book.hideouts.iter().find(|(id, name, _)| id.eq_ignore_ascii_case(&h) || name.eq_ignore_ascii_case(&h)).map(|(id, _, _)| id.clone()).unwrap_or(h));
            let tracker = &mut self.g_mut(game).tracker;
            if tracker.ignored() != t.ignored.as_slice() {
                tracker.set_ignored(t.ignored.clone());
                // Requests of somebody who was just put on the list go with it.
                for name in &t.ignored {
                    tracker.ignore(name);
                }
                tracker.set_ignored(t.ignored.clone());
            }
            tracker.set_auto_dismiss_on_leave(t.auto_dismiss_on_leave);
            tracker.set_home_hideout(home);
        }
    }

    fn note_trade(&mut self, game: Game, text: String, tone: Tone) {
        let ctx = self.g_mut(game);
        if let Some(now) = ctx.last_log {
            ctx.log.book.say(now, text, tone);
        }
    }

    pub(super) fn on_trade_change(&mut self, game: Game, change: TradeChange) {
        let t = self.cfg.trade.clone();
        match change {
            TradeChange::NewRequest(id) => {
                let Some(r) = self.g(game).tracker.get(id).cloned() else { return };
                let incoming = r.direction == TradeDirection::Incoming;
                self.note_trade(game, if incoming { format!("{} wants {} for {}", r.player, item_text(&r), price_text(&r)) } else { format!("Asked {} for {} at {}", r.player, item_text(&r), price_text(&r)) }, Tone::Info);
                if incoming && t.incoming && t.notifications {
                    if t.sound_on_request {
                        self.ui.play(Sound::Request);
                    }
                    self.forward(format!("{} wants {} for {}", r.player, item_text(&r), price_text(&r)));
                }
            }
            // Sounds are for cards that are shown: incoming ones, when those are turned on.
            TradeChange::Repeated(id) => {
                if t.sound_on_request && t.notifications && self.g(game).tracker.get(id).is_some_and(|r| r.direction == TradeDirection::Incoming && self.trade_wanted(r)) {
                    self.ui.play(Sound::Request);
                }
            }
            TradeChange::PartnerJoined(id) => {
                // The buyer arriving: a seller joining the player's own party is no news.
                if t.sound_on_join && t.notifications && self.g(game).tracker.get(id).is_some_and(|r| r.direction == TradeDirection::Incoming && self.trade_wanted(r)) {
                    self.ui.play(Sound::Join);
                }
                let incoming = self.g(game).tracker.get(id).is_some_and(|r| r.direction == TradeDirection::Incoming && r.offer.position.is_some());
                if incoming && t.highlight_stash && self.highlight.is_none() {
                    self.highlight = Some((game, id));
                    self.refresh_grid();
                }
            }
            TradeChange::Completed(done, request) => {
                self.g_mut(game).parting = Some(Parting::new(*request, false));
                self.save_history(game);
                // The finished request's mark goes; another buyer's stays.
                if self.highlight.is_some_and(|(g, id)| g == game && self.g(game).tracker.get(id).is_none()) {
                    self.highlight = None;
                    self.refresh_grid();
                }
                self.note_trade(game, format!("Trade with {} completed: {}", done.player, done.item), Tone::Good);
                self.toast(format!("Trade with {} completed", done.player), Tone::Good, 3);
            }
            TradeChange::Message(id) => {
                // A follow-up ("can you do 4 div?") is as easy to miss as the first whisper.
                let theirs = self.g(game).tracker.get(id).is_some_and(|r| self.trade_wanted(r) && r.chat.last().is_some_and(|m| !m.from_me));
                if theirs && t.sound_on_request && t.notifications {
                    self.ui.play(Sound::Request);
                }
            }
            TradeChange::PartnerLeft(id) => {
                self.clear_highlight(game, id);
            }
            TradeChange::TradeCancelled(id) => {
                // The card counts it; say whose trade it was while the window closes.
                if let Some(player) = self.g(game).tracker.get(id).map(|r| r.player.clone()) {
                    self.toast(format!("Trade with {player} was cancelled"), Tone::Warn, 3);
                }
            }
            TradeChange::AwayChanged => {
                let away = self.g(game).tracker.away().clone();
                if away.dnd {
                    self.toast("Do Not Disturb is on: trade whispers will not reach you", Tone::Bad, 6);
                } else if away.afk {
                    self.toast("AFK mode is on", Tone::Warn, 3);
                } else {
                    self.toast("Back: AFK and Do Not Disturb are off", Tone::Good, 3);
                }
                self.refresh_hud();
            }
            TradeChange::Unattributed { accepted } => {
                if accepted {
                    self.toast("A trade was accepted, but Sextant cannot tell which request it was for. Press Thanks on the matching card.", Tone::Neutral, 6);
                } else {
                    self.note_trade(game, "A trade was cancelled, but it did not match any open request.".to_owned(), Tone::Neutral);
                }
            }
            TradeChange::AutoDismissed(r) => {
                self.clear_highlight(game, r.id);
                self.note_trade(game, format!("{} left without trading; the request was closed", r.player), Tone::Neutral);
                self.toast(format!("{} left without trading", r.player), Tone::Neutral, 3);
            }
            TradeChange::Ignored { player } => {
                crate::status::log(&format!("ignored a trade whisper from {player} (ignore list)"));
                self.note_trade(game, format!("Ignored a trade whisper from {player} (ignore list)"), Tone::Neutral);
            }
        }
        self.g_mut(game).log.touch();
        self.refresh_trades();
        self.refresh_log_panel();
    }

    /// Rebuilds the notification cards of the active game.
    pub(super) fn refresh_trades(&mut self) {
        let game = self.active;
        let max = usize::from(self.cfg.trade.max_visible.max(1));
        let wanted: Vec<TradeRequest> = self.g(game).tracker.requests().iter().filter(|r| self.trade_wanted(r)).cloned().collect();
        let (highlight, expanded, compact) = (self.highlight, self.expanded, self.cfg.trade.compact);
        let league = self.league(game);
        let now = self.log_now(game);
        let prices = self.g(game).prices.clone();
        let target = self.trade_target().filter(|_| wanted.len() > 1);
        // The trade just finished comes first, whatever else is open.
        let parting = self.g(game).parting.as_ref().filter(|p| self.trade_wanted(&p.request)).map(|p| (p.request.clone(), p.thanked || self.cfg.trade.msg_thanks.trim().is_empty()));
        let cards: Vec<TradeCard> = parting
            .iter()
            .map(|(r, thanked)| (None, r, if *thanked { TradeStage::Thanked } else { TradeStage::Done }))
            .chain(wanted.iter().take(max).enumerate().map(|(i, r)| (Some(i), r, TradeStage::Open)))
            .map(|(i, r, stage)| (i, r, stage, prices.as_ref().filter(|_| !r.league_mismatch(&league)).map(|p| offer_worth(game, p, r)).unwrap_or_default()))
            .map(|(i, r, stage, (worth, worth_tone))| TradeCard {
                stage,
                worth,
                worth_tone,
                selected: target == Some(r.id),
                id: r.id,
                incoming: r.direction == TradeDirection::Incoming,
                player: r.player.clone(),
                item: item_text(r),
                price: r.offer.price.as_ref().map(|p| Money { amount: p.amount, currency: p.currency.clone() }),
                league: r.offer.league.clone().unwrap_or_default(),
                location: location(r),
                message: r.offer.trailing.clone().unwrap_or_default(),
                // The age is counted on the log's own clock, so it is right after a restart too.
                age: fmt_age(r.age_secs(now.unwrap_or(r.last_seen))),
                joined: r.partner_in_area,
                repeats: r.repeats,
                highlighted: highlight == Some((game, r.id)),
                expanded: !compact || expanded == Some((game, r.id)) || (expanded.is_none() && i == Some(0)),
                other_league: r.league_mismatch(&league),
                guild: r.guild.clone().unwrap_or_default(),
                left: r.partner_left && !r.partner_in_area,
                cancelled: r.cancelled_trades,
                chat: r.chat.iter().rev().take(4).rev().map(|m| (m.from_me, m.text.clone())).collect(),
                language: r.offer.language.as_deref().and_then(language_name).unwrap_or_default().to_owned(),
                resend: r.resend_command().is_some(),
                joined_at: r.partner_joined_at.filter(|_| r.partner_in_area).map(super::logwatch::clock).unwrap_or_default(),
            })
            .collect();
        let overflow = wanted.len().saturating_sub(max);
        let away = if self.cfg.trade.show_away { self.away_lines(game) } else { Vec::new() };
        self.ui.update_trades(move |s| {
            s.cards = cards;
            s.overflow = overflow;
            s.away = away;
        });
        self.refresh_visibility();
    }

    pub(super) fn tick_trades(&mut self, now: Instant) {
        let game = self.active;
        let said = self.g_mut(game).parting.take_if(|p| now >= p.until).is_some();
        if self.g(game).tracker.requests().is_empty() && self.g(game).parting.is_none() && !said {
            return;
        }
        let limit = i64::from(self.cfg.trade.auto_dismiss_secs);
        if limit > 0
            && let Some(now) = self.log_now(game)
        {
            // A buyer who is already here is never dismissed automatically.
            let gone = self.g_mut(game).tracker.expire(now, limit);
            for r in &gone {
                self.clear_highlight(game, r.id);
            }
            if !gone.is_empty() {
                self.g_mut(game).log.touch();
                self.refresh_log_panel();
            }
        }
        self.refresh_trades();
    }

    /// Takes a player off the ignore list (and out of the setting).
    pub(super) fn unignore(&mut self, player: String) {
        for game in Game::ALL {
            self.g_mut(game).tracker.unignore(&player);
        }
        self.cfg.trade.ignored.retain(|p| !p.eq_ignore_ascii_case(&player));
        self.save_trade_settings();
        self.toast(format!("{player} is no longer ignored"), Tone::Neutral, 3);
        self.refresh_log_panel();
    }

    fn save_trade_settings(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.toast(format!("Cannot save settings: {e}"), Tone::Bad, 5);
        }
        let cfg = self.cfg.clone();
        self.ui.update_settings(move |s| s.set_config(cfg));
    }

    /// Tools → Trades.
    pub(super) fn trades_panel_view(&self, game: Game) -> TradesPanelView {
        let ctx = self.g(game);
        let tracker = &ctx.tracker;
        let history = tracker.history();
        let configured = match game {
            Game::Poe1 => &self.cfg.trade.poe1_hideout,
            Game::Poe2 => &self.cfg.trade.poe2_hideout,
        }
        .as_ref()
        .is_some_and(|h| !h.trim().is_empty());
        let hideout_name = |id: &str| ctx.log.book.hideouts.iter().find(|(known, _, _)| known.eq_ignore_ascii_case(id)).map(|(_, name, _)| name.clone()).unwrap_or_else(|| id.to_owned());
        let hideout = match (tracker.home_hideout(), configured) {
            (Some(id), true) => format!("{} (set in Settings → {})", hideout_name(id), game.label()),
            (Some(id), false) => format!("{} (the hideout you enter most; set it in Settings → {} if that is wrong)", hideout_name(id), game.label()),
            (None, _) => format!("Not known yet. Until you have entered your hideout twice, or set it in Settings → {}, a buyer joining any hideout you are in counts as arrived.", game.label()),
        };
        let money = |amount: Option<f64>, currency: &Option<String>| match (amount, currency) {
            (Some(a), Some(c)) => format!("{} {c}", fmt_amount(a)),
            (None, Some(c)) => c.clone(),
            (Some(a), None) => fmt_amount(a),
            (None, None) => String::new(),
        };
        let sold = history.iter().filter(|h| h.direction == TradeDirection::Incoming).count();
        let mut stats = vec![("Sold".to_owned(), sold.to_string()), ("Bought".to_owned(), (history.len() - sold).to_string())];
        // What the sales brought in, per currency.
        let mut earned: Vec<(String, f64)> = Vec::new();
        for h in history.iter().filter(|h| h.direction == TradeDirection::Incoming) {
            if let (Some(a), Some(c)) = (h.price_amount, &h.price_currency) {
                match earned.iter_mut().find(|(k, _)| k == c) {
                    Some(e) => e.1 += a,
                    None => earned.push((c.clone(), a)),
                }
            }
        }
        earned.sort_by(|a, b| b.1.total_cmp(&a.1));
        if !earned.is_empty() {
            stats.push(("Earned".to_owned(), earned.iter().map(|(c, a)| format!("{} {c}", fmt_amount(*a))).collect::<Vec<_>>().join(", ")));
        }
        if let Some(avg) = (!history.is_empty()).then(|| history.iter().map(|h| h.duration_secs).sum::<i64>() / history.len() as i64) {
            stats.push(("Average time to trade".to_owned(), fmt_span(avg)));
        }
        TradesPanelView {
            away: self.away_lines(game),
            open: tracker
                .requests()
                .iter()
                .map(|r| [if r.direction == TradeDirection::Incoming { "SELL".to_owned() } else { "BUY".to_owned() }, r.player.clone(), item_text(r), price_text(r), request_state(r)])
                .collect(),
            ignored: tracker.ignored().to_vec(),
            ignored_whispers: tracker.ignored_whispers(),
            hideout,
            history: history
                .iter()
                .rev()
                .take(300)
                .map(|h| {
                    let item = match h.item_amount {
                        Some(n) => format!("{} {}", fmt_amount(n), h.item),
                        None => h.item.clone(),
                    };
                    [super::logwatch::day_clock(h.time), if h.direction == TradeDirection::Incoming { "Sold".to_owned() } else { "Bought".to_owned() }, h.player.clone(), item, money(h.price_amount, &h.price_currency), fmt_span(h.duration_secs)]
                })
                .collect(),
            history_total: history.len(),
            history_stats: stats,
            csv: sextant_log::to_csv(history),
        }
    }

    /// The request the trade hotkeys act on.
    fn trade_target(&self) -> Option<u64> {
        let game = self.active;
        let tracker = &self.g(game).tracker;
        // Only a card on screen: with incoming cards turned off, no hidden buyer is acted on.
        self.expanded.filter(|(g, id)| *g == game && tracker.get(*id).is_some_and(|r| self.trade_wanted(r))).map(|(_, id)| id).or_else(|| tracker.incoming().find(|r| self.trade_wanted(r)).map(|r| r.id))
    }

    /// Moves that choice to another of the cards on screen.
    pub(super) fn trade_select(&mut self, by: i64) {
        let game = self.active;
        let shown: Vec<u64> = self.g(game).tracker.requests().iter().filter(|r| self.trade_wanted(r)).take(usize::from(self.cfg.trade.max_visible.max(1))).map(|r| r.id).collect();
        let Some(id) = step(&shown, self.trade_target(), by) else {
            return self.toast("No trade request to select", Tone::Neutral, 2);
        };
        self.expanded = Some((game, id));
        self.refresh_trades();
    }

    /// Hotkey variants of the card buttons act on the expanded card, or else on the oldest
    /// incoming request (the one at the top of the stack).
    pub(super) fn trade_action(&mut self, action: &Action) {
        let game = self.active;
        let parting = self.g(game).parting.as_ref().filter(|p| p.takes(action) && self.trade_wanted(&p.request)).map(|p| p.request.id);
        let Some(id) = parting.or_else(|| self.trade_target()) else {
            return self.toast("No trade request to act on", Tone::Neutral, 2);
        };
        let op = match action {
            Action::TradeInvite => TradeOp::Invite,
            Action::TradeStart => TradeOp::TradeWith,
            Action::TradeThanks => TradeOp::Thanks,
            Action::TradeStillInterested => TradeOp::StillInterested,
            Action::TradeBusy => TradeOp::Busy,
            Action::TradeSold => TradeOp::Sold,
            Action::TradeKick => TradeOp::Kick,
            Action::TradeHideout => TradeOp::Hideout,
            _ => TradeOp::Dismiss,
        };
        self.trade_op(game, id, op);
    }

    pub(super) fn trade_op(&mut self, game: Game, id: u64, op: TradeOp) {
        let open = self.g(game).tracker.get(id).cloned();
        let finished = open.is_none();
        let Some(r) = open.or_else(|| self.g(game).parting.as_ref().map(|p| &p.request).filter(|r| r.id == id).cloned()) else { return };
        let t = self.cfg.trade.clone();
        let incoming = r.direction == TradeDirection::Incoming;
        let say = |template: &str| format!("@{} {}", r.player, fill(template, &r));
        match op {
            TradeOp::Invite => {
                self.chat(&format!("/invite {}", r.player), true);
                if incoming && t.highlight_stash && r.offer.position.is_some() {
                    self.highlight = Some((game, id));
                    self.refresh_grid();
                }
            }
            TradeOp::TradeWith => {
                self.chat(&format!("/tradewith {}", r.player), true);
                // So the window that opens is known to be this request's, whoever else is here.
                self.g_mut(game).tracker.trading_with(id);
                self.g_mut(game).log.touch();
            }
            TradeOp::Thanks if finished && (t.msg_thanks.trim().is_empty() || self.g(game).parting.as_ref().is_some_and(|p| p.thanked)) => {
                self.toast(format!("The trade with {} is already done", r.player), Tone::Neutral, 2);
            }
            // Without a text it only records the trade.
            TradeOp::Thanks => {
                if t.msg_thanks.trim().is_empty() || self.chat(&say(&t.msg_thanks), true) {
                    if !finished {
                        let now = self.g(game).last_log.unwrap_or(r.last_seen);
                        self.g_mut(game).tracker.complete(id, now);
                        self.save_history(game);
                        self.clear_highlight(game, id);
                    }
                    self.g_mut(game).parting = Some(Parting::new(r, true));
                }
            }
            TradeOp::StillInterested => {
                self.chat(&say(&t.msg_still_interested), true);
            }
            TradeOp::Busy => {
                self.chat(&say(&t.msg_busy), true);
            }
            TradeOp::Sold => {
                if self.chat(&say(&t.msg_sold), true) {
                    self.dismiss(game, id);
                }
            }
            TradeOp::Kick | TradeOp::Leave => {
                let line = if op == TradeOp::Kick { format!("/kick {}", r.player) } else { "/leave".to_owned() };
                if self.chat(&line, true) && finished {
                    self.g_mut(game).parting = None;
                }
            }
            TradeOp::Hideout => {
                self.chat(&format!("/hideout {}", r.player), true);
            }
            TradeOp::Whois => {
                self.chat(&format!("/whois {}", r.player), true);
            }
            TradeOp::Repeat => match r.resend_command() {
                Some(command) => {
                    self.chat(&command, true);
                }
                None => self.toast("The original whisper was not recorded for this request", Tone::Warn, 3),
            },
            TradeOp::Ignore => {
                for g in Game::ALL {
                    let gone = self.g_mut(g).tracker.ignore(&r.player);
                    for request in gone {
                        self.clear_highlight(g, request.id);
                    }
                    self.g_mut(g).log.touch();
                }
                if !self.cfg.trade.ignored.iter().any(|p| p.eq_ignore_ascii_case(&r.player)) {
                    self.cfg.trade.ignored.push(r.player.clone());
                    self.save_trade_settings();
                }
                self.toast(format!("Ignoring trade whispers from {}. Undo in Tools → Trades or Settings → Trade.", r.player), Tone::Neutral, 5);
                self.refresh_log_panel();
            }
            TradeOp::Quick(i) => {
                if let Some(q) = t.quick_replies.get(i)
                    && self.chat(&say(&q.text), true)
                    && q.dismiss
                {
                    self.dismiss(game, id);
                }
            }
            TradeOp::Highlight(on) => {
                self.highlight = on.then_some((game, id));
                self.refresh_grid();
            }
            TradeOp::Dismiss if finished => self.g_mut(game).parting = None,
            TradeOp::Dismiss => self.dismiss(game, id),
        }
        if !finished {
            self.expanded = self.g(game).tracker.get(id).is_some().then_some((game, id));
        }
        self.refresh_trades();
    }

    fn dismiss(&mut self, game: Game, id: u64) {
        self.g_mut(game).tracker.dismiss(id);
        self.clear_highlight(game, id);
    }

    fn clear_highlight(&mut self, game: Game, id: u64) {
        if self.highlight == Some((game, id)) {
            self.highlight = None;
            self.refresh_grid();
        }
    }

    /// Draws the frame around the stash cell of the highlighted request.
    pub(super) fn refresh_grid(&mut self) {
        let request = self.highlight.and_then(|(game, id)| self.g(game).tracker.get(id).map(|r| (game, r.clone())));
        let view = match request {
            Some((game, r)) => {
                let tab = r.offer.stash_tab.clone().unwrap_or_default();
                let quad = self.cfg.stash.quad_tabs.iter().any(|t| t.eq_ignore_ascii_case(&tab));
                // What the last stash reading knows about the tab (its type, the item's size, a
                // special tab's slots) beats the list of quad tabs typed into the settings.
                let known = self.stash_cell(game, &tab, r.offer.position);
                let rect = self.game_rect().unwrap_or([0.0; 4]);
                GridView {
                    game: rect,
                    grid: stash_rect(rect[2], rect[3], game == Game::Poe2),
                    poe2: game == Game::Poe2,
                    cells: known.as_ref().map(|k| k.cells).unwrap_or(if quad { 24 } else { 12 }),
                    cell: match &known {
                        Some(k) => k.cell,
                        None => r.offer.position.map(|(left, top)| [left, top, 1, 1]),
                    },
                    slot: known.as_ref().and_then(|k| k.slot),
                    note: known.map(|k| k.note).unwrap_or_default(),
                    label: if tab.is_empty() { item_text(&r) } else { format!("{tab} · {}", item_text(&r)) },
                    show_grid: self.cfg.stash.show_grid,
                    marks: Vec::new(),
                }
            }
            None => {
                self.highlight = None;
                // A request's highlight comes first; without one, what a tab is worth.
                self.stash_marks_view().unwrap_or_default()
            }
        };
        self.ui.update_grid(move |s| s.view = view);
        self.refresh_visibility();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_log::{EventKind, LogEvent, LogTime, TradeChange, TradeTracker};

    fn request() -> TradeRequest {
        let mut t = TradeTracker::new();
        t.feed(&LogEvent {
            time: LogTime::new(2026, 12, 7, 10, 0, 0),
            game: Game::Poe1,
            kind: EventKind::WhisperFrom {
                player: "Buyer".into(),
                guild: None,
                text: "Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard (stash tab \"Sell\"; position: left 3, top 5)".into(),
            },
        });
        t.requests()[0].clone()
    }

    #[test]
    fn templates_and_location() {
        let r = request();
        assert_eq!(fill("Sorry, {item} is sold, {player}.", &r), "Sorry, Tabula Rasa Simple Robe is sold, Buyer.");
        assert_eq!(fill("{price} in {league}", &r), "15 chaos in Standard");
        assert_eq!(fill("{nothing} {item", &r), "{nothing} {item");
        let odd = offer("Hi, I would like to buy your {price} Simple Robe listed for 15 chaos in Standard", false);
        assert_eq!(fill("{item} is sold", &odd), "{price} Simple Robe is sold", "the name is the buyer's text, not ours");
        assert_eq!(location(&r), "Stash tab “Sell” · left 3, top 5");
    }

    fn offer(text: &str, mine: bool) -> TradeRequest {
        let mut t = TradeTracker::new();
        let (player, text) = ("Other".to_owned(), text.to_owned());
        let kind = if mine { EventKind::WhisperTo { player, text } } else { EventKind::WhisperFrom { player, guild: None, text } };
        t.feed(&LogEvent { time: LogTime::new(2026, 12, 7, 10, 0, 0), game: Game::Poe1, kind });
        t.requests()[0].clone()
    }

    #[test]
    fn an_offer_says_what_it_is_worth() {
        let mut index = PriceIndex::new(Game::Poe1, "Standard");
        index.rates = sextant_net::Rates { primary: "chaos".into(), per_primary: [("divine".to_owned(), 1.0 / 200.0)].into() };
        index.entries = vec![sextant_net::PriceEntry { name: "Orb of Annulment".into(), category: "Currency".into(), value: sextant_net::PriceValue { chaos: Some(5.0), ..Default::default() }, ..Default::default() }];
        // Loading it is what makes its names searchable.
        let index = PriceIndex::from_json(&index.to_json().unwrap()).unwrap();
        let worth = |text: &str, mine: bool| offer_worth(Game::Poe1, &index, &offer(text, mine));
        assert_eq!(worth("Hi, I would like to buy your Headhunter Leather Belt listed for 2.5 divine in Standard", false), ("≈ 500 chaos".into(), Tone::Neutral));
        assert_eq!(worth("Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard", false), (String::new(), Tone::Neutral), "nothing to add");
        assert_eq!(worth("Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 mirror in Standard", false), (String::new(), Tone::Neutral), "a currency with no rate");
        // 100 annulments are worth 500 chaos.
        let low = "Hi, I'd like to buy your 100 Orb of Annulment for my 2 divine in Standard.";
        assert_eq!(worth(low, false), ("≈ 400 chaos · 20% under poe.ninja".into(), Tone::Warn), "sold too cheaply");
        assert_eq!(worth(low, true).1, Tone::Neutral, "bought cheaply");
        let high = "Hi, I'd like to buy your 100 Orb of Annulment for my 600 chaos in Standard.";
        assert_eq!(worth(high, false), ("20% over poe.ninja".into(), Tone::Neutral));
        assert_eq!(worth(high, true).1, Tone::Warn);
    }

    #[test]
    fn selecting_goes_round_the_cards() {
        assert_eq!(step(&[], None, 1), None);
        assert_eq!(step(&[7, 8, 9], None, 1), Some(7));
        assert_eq!(step(&[7, 8, 9], Some(9), 1), Some(7));
        assert_eq!(step(&[7, 8, 9], Some(7), -1), Some(9));
        assert_eq!(step(&[7, 8, 9], Some(99), -1), Some(7), "the one chosen has gone");
    }

    #[test]
    fn a_hotkey_after_a_trade_is_about_the_player_just_dealt_with() {
        let buyer = Parting::new(request(), false);
        let seller = Parting::new(offer("Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos in Standard", true), true);
        assert!(buyer.takes(&Action::TradeThanks) && buyer.takes(&Action::TradeKick) && buyer.takes(&Action::TradeDismiss));
        assert!(seller.takes(&Action::TradeThanks), "never the next buyer, even when thanked before");
        assert!(!seller.takes(&Action::TradeKick), "the party is the seller's");
        // Everything else is for a trade still to come.
        for action in [Action::TradeInvite, Action::TradeStart, Action::TradeSold, Action::TradeBusy, Action::TradeStillInterested, Action::TradeHideout] {
            assert!(!buyer.takes(&action), "{action}");
        }
    }

    const LOCALES: &str = include_str!("../../../../testdata/log/poe1_locales.tsv");

    /// Every real trade whisper of the fixtures, per language, as the tracker sees it.
    fn whispers() -> Vec<(String, LogEvent)> {
        LOCALES
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
            .filter_map(|l| {
                let mut c = l.splitn(3, '\t');
                let lang = c.next()?.to_owned();
                let ev = sextant_log::parse_line(c.nth(1)?, Game::Poe1)?;
                matches!(ev.kind, EventKind::WhisperFrom { .. }).then_some((lang, ev))
            })
            .collect()
    }

    #[test]
    fn the_ignore_list_drops_real_whispers_and_lets_them_back_in() {
        let all = whispers();
        let mut open = TradeTracker::new();
        for (_, ev) in &all {
            open.feed_all(ev);
        }
        let requests = open.requests().to_vec();
        assert!(requests.len() >= 4, "the fixtures hold trade whispers in several languages");
        let victim = requests[0].player.clone();
        let theirs = requests.iter().filter(|r| r.player == victim).count();

        // Ignoring by a card's button: their open requests go, new whispers are dropped.
        let gone = open.ignore(&victim.to_uppercase());
        assert_eq!(gone.len(), theirs);
        assert!(open.requests().iter().all(|r| r.player != victim));
        let mut dropped = 0;
        for (_, ev) in &all {
            for change in open.feed_all(ev) {
                if let TradeChange::Ignored { player } = change {
                    assert_eq!(player, victim);
                    dropped += 1;
                }
            }
        }
        assert!(dropped >= 1);
        assert_eq!(open.ignored_whispers(), dropped);
        assert!(open.requests().iter().all(|r| r.player != victim));

        // The list survives the state file, and taking the player off it lets them through.
        let saved = serde_json::to_string(&open).unwrap();
        let mut back: TradeTracker = serde_json::from_str(&saved).unwrap();
        assert!(back.is_ignored(&victim));
        assert!(back.unignore(&victim.to_lowercase()));
        assert!(!back.unignore(&victim), "only once");
        for (_, ev) in &all {
            back.feed_all(ev);
        }
        assert!(back.requests().iter().any(|r| r.player == victim));
    }

    #[test]
    fn cards_name_the_language_and_can_resend_whatever_the_client() {
        let mut seen = Vec::new();
        for (lang, ev) in whispers() {
            let mut t = TradeTracker::new();
            t.feed_all(&ev);
            let Some(r) = t.requests().first() else { continue };
            let code = r.offer.language.clone().unwrap_or_default();
            if code != "en" && !code.is_empty() {
                assert!(language_name(&code).is_some(), "{lang}: no name for language code {code}");
            }
            let command = r.resend_command().expect("the whisper text is kept");
            assert!(command.starts_with(&format!("@{} ", r.player)), "{lang}: {command}");
            // The league is compared as parsed, never by looking for English words.
            if let Some(league) = r.league() {
                assert!(!r.league_mismatch(&league.to_uppercase()), "{lang}");
                assert!(r.league_mismatch("Some Other League"), "{lang}");
            }
            if !seen.contains(&code) {
                seen.push(code);
            }
        }
        assert!(seen.len() >= 4, "whispers in several languages were checked: {seen:?}");
        assert_eq!(language_name("en"), None);
    }

    #[test]
    fn a_request_says_what_it_is_waiting_on() {
        let mut r = request();
        assert_eq!(request_state(&r), "waiting");
        r.partner_in_area = true;
        r.repeats = 3;
        r.cancelled_trades = 1;
        assert_eq!(request_state(&r), "buyer is here · asked 3× · cancelled 1×");
        r.partner_in_area = false;
        r.partner_left = true;
        assert!(request_state(&r).starts_with("buyer left"));
    }
}
