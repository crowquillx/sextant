//! Trade notifications, the stash highlight, and the guide / session widget.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sextant_core::Game;
use sextant_log::{CompletedTrade, OfferKind, TradeChange, TradeDirection, TradeRequest};
use sextant_net::{HttpRequest, Transport, UreqTransport};

use super::Engine;
use super::listing::{fmt_age, fmt_clock, fmt_span};
use crate::action::Action;
use crate::bus::TradeOp;
use crate::config::Config;
use crate::ui::grid::stash_rect;
use crate::ui::model::*;
use crate::ui::settings::Sound;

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
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&kept).unwrap_or_default())?;
        std::fs::rename(&tmp, &path)
    };
    if let Err(e) = write() {
        eprintln!("sextant: cannot save the trade history to {}: {e}", path.display());
    }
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

/// Fills `{item}`, `{price}`, `{player}` and `{league}` in a message template.
pub fn fill(template: &str, r: &TradeRequest) -> String {
    template
        .replace("{item}", &item_text(r))
        .replace("{price}", &price_text(r))
        .replace("{player}", &r.player)
        .replace("{league}", r.offer.league.as_deref().unwrap_or(""))
}

fn location(r: &TradeRequest) -> String {
    match (&r.offer.stash_tab, r.offer.position) {
        (Some(tab), Some((left, top))) => format!("Stash tab “{tab}” · left {left}, top {top}"),
        (Some(tab), None) => format!("Stash tab “{tab}”"),
        _ => String::new(),
    }
}

impl Engine {
    pub(super) fn trade_wanted(&self, r: &TradeRequest) -> bool {
        match r.direction {
            TradeDirection::Incoming => self.cfg.trade.incoming,
            TradeDirection::Outgoing => self.cfg.trade.outgoing,
        }
    }

    pub(super) fn on_trade_change(&mut self, game: Game, change: TradeChange) {
        let t = self.cfg.trade.clone();
        match change {
            TradeChange::NewRequest(id) => {
                self.g_mut(game).seen.insert(id, Instant::now());
                let Some(r) = self.g(game).tracker.get(id).cloned() else { return };
                if r.direction == TradeDirection::Incoming && t.incoming && t.notifications {
                    if t.sound_on_request {
                        self.ui.play(Sound::Request);
                    }
                    self.telegram(format!("{} wants {} for {}", r.player, item_text(&r), price_text(&r)));
                }
            }
            TradeChange::Repeated(id) => {
                if t.sound_on_request && self.g(game).tracker.get(id).is_some_and(|r| r.direction == TradeDirection::Incoming) {
                    self.ui.play(Sound::Request);
                }
            }
            TradeChange::PartnerJoined(id) => {
                if t.sound_on_join && t.notifications {
                    self.ui.play(Sound::Join);
                }
                let incoming = self.g(game).tracker.get(id).is_some_and(|r| r.direction == TradeDirection::Incoming && r.offer.position.is_some());
                if incoming && t.highlight_stash && self.highlight.is_none() {
                    self.highlight = Some((game, id));
                    self.refresh_grid();
                }
            }
            TradeChange::Completed(done) => {
                self.save_history(game);
                if self.highlight.is_some_and(|(g, _)| g == game) {
                    self.highlight = None;
                    self.refresh_grid();
                }
                self.toast(format!("Trade with {} completed", done.player), Tone::Good, 3);
                if t.auto_thanks && done.direction == TradeDirection::Incoming && !t.msg_thanks.trim().is_empty() {
                    self.chat(&format!("@{} {}", done.player, t.msg_thanks), true);
                }
            }
            TradeChange::PartnerLeft(_) | TradeChange::TradeCancelled(_) | TradeChange::Message(_) => {}
        }
        self.refresh_trades();
    }

    /// Rebuilds the notification cards of the active game.
    pub(super) fn refresh_trades(&mut self) {
        let game = self.active;
        let now = Instant::now();
        let max = usize::from(self.cfg.trade.max_visible.max(1));
        let wanted: Vec<TradeRequest> = self.g(game).tracker.requests().iter().filter(|r| self.trade_wanted(r)).cloned().collect();
        let (highlight, expanded, compact) = (self.highlight, self.expanded, self.cfg.trade.compact);
        let ctx = self.g_mut(game);
        let cards: Vec<TradeCard> = wanted
            .iter()
            .take(max)
            .enumerate()
            .map(|(i, r)| {
                let seen = *ctx.seen.entry(r.id).or_insert(now);
                TradeCard {
                    id: r.id,
                    incoming: r.direction == TradeDirection::Incoming,
                    player: r.player.clone(),
                    item: item_text(r),
                    price: r.offer.price.as_ref().map(|p| Money { amount: p.amount, currency: p.currency.clone() }),
                    league: r.offer.league.clone().unwrap_or_default(),
                    location: location(r),
                    message: r.offer.trailing.clone().unwrap_or_default(),
                    age: fmt_age(now.duration_since(seen).as_secs() as i64),
                    joined: r.partner_in_area,
                    repeats: r.repeats,
                    highlighted: highlight == Some((game, r.id)),
                    expanded: !compact || expanded == Some((game, r.id)) || (expanded.is_none() && i == 0),
                }
            })
            .collect();
        let overflow = wanted.len().saturating_sub(max);
        ctx.seen.retain(|id, _| wanted.iter().any(|r| r.id == *id));
        self.ui.update_trades(move |s| {
            s.cards = cards;
            s.overflow = overflow;
        });
        self.refresh_visibility();
    }

    pub(super) fn tick_trades(&mut self, now: Instant) {
        let game = self.active;
        if self.g(game).tracker.requests().is_empty() {
            return;
        }
        let limit = u64::from(self.cfg.trade.auto_dismiss_secs);
        if limit > 0 {
            let old: Vec<u64> = self.g(game).seen.iter().filter(|(_, t)| now.duration_since(**t) > Duration::from_secs(limit)).map(|(id, _)| *id).collect();
            for id in old {
                // A buyer who is already here is never dismissed automatically.
                if self.g(game).tracker.get(id).is_some_and(|r| !r.partner_in_area) {
                    self.g_mut(game).tracker.dismiss(id);
                }
            }
        }
        self.refresh_trades();
    }

    /// Hotkey variants of the card buttons act on the oldest incoming request.
    pub(super) fn trade_action(&mut self, action: &Action) {
        let game = self.active;
        let Some(id) = self.g(game).tracker.incoming().next().map(|r| r.id) else {
            return self.toast("No trade request to act on", Tone::Neutral, 2);
        };
        let op = match action {
            Action::TradeInvite => TradeOp::Invite,
            Action::TradeStart => TradeOp::TradeWith,
            Action::TradeThanks => TradeOp::Thanks,
            Action::TradeStillInterested => TradeOp::StillInterested,
            _ => TradeOp::Dismiss,
        };
        self.trade_op(game, id, op);
    }

    pub(super) fn trade_op(&mut self, game: Game, id: u64, op: TradeOp) {
        let Some(r) = self.g(game).tracker.get(id).cloned() else { return };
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
            }
            TradeOp::Thanks => {
                if !t.msg_thanks.trim().is_empty() {
                    self.chat(&say(&t.msg_thanks), true);
                }
                self.chat(&if incoming { format!("/kick {}", r.player) } else { "/leave".to_owned() }, true);
                let now = self.g(game).last_log.unwrap_or(r.last_seen);
                self.g_mut(game).tracker.complete(id, now);
                self.save_history(game);
                self.clear_highlight(game, id);
            }
            TradeOp::StillInterested => {
                self.chat(&say(&t.msg_still_interested), true);
            }
            TradeOp::Busy => {
                self.chat(&say(&t.msg_busy), true);
            }
            TradeOp::Sold => {
                self.chat(&say(&t.msg_sold), true);
                self.dismiss(game, id);
            }
            TradeOp::Kick => {
                self.chat(&format!("/kick {}", r.player), true);
            }
            TradeOp::Hideout => {
                self.chat(&format!("/hideout {}", r.player), true);
            }
            TradeOp::Whois => {
                self.chat(&format!("/whois {}", r.player), true);
            }
            TradeOp::Repeat => match r.messages.first() {
                Some(text) => {
                    self.chat(&format!("@{} {text}", r.player), true);
                }
                None => self.toast("The original whisper is not in the log any more", Tone::Warn, 3),
            },
            TradeOp::Quick(i) => {
                if let Some(q) = t.quick_replies.get(i) {
                    self.chat(&say(&q.text), true);
                    if q.dismiss {
                        self.dismiss(game, id);
                    }
                }
            }
            TradeOp::Highlight(on) => {
                self.highlight = on.then_some((game, id));
                self.refresh_grid();
            }
            TradeOp::Dismiss => self.dismiss(game, id),
        }
        self.expanded = self.g(game).tracker.get(id).is_some().then_some((game, id));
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
                let rect = self.game_rect().unwrap_or([0.0; 4]);
                GridView {
                    game: rect,
                    grid: stash_rect(rect[2], rect[3], game == Game::Poe2),
                    poe2: game == Game::Poe2,
                    cells: if quad { 24 } else { 12 },
                    cell: r.offer.position.map(|(left, top)| [left, top, 1, 1]),
                    label: if tab.is_empty() { item_text(&r) } else { format!("{tab} · {}", item_text(&r)) },
                    show_grid: self.cfg.stash.show_grid,
                }
            }
            None => {
                self.highlight = None;
                GridView::default()
            }
        };
        self.ui.update_grid(move |s| s.view = view);
        self.refresh_visibility();
    }

    /// Rebuilds the campaign guide and session statistics.
    pub(super) fn refresh_hud(&mut self) {
        let hud = self.cfg.hud.clone();
        if !(hud.guide || hud.session) {
            self.ui.set_hud_visible(false);
            return;
        }
        let ctx = self.g(self.active);
        let mut view = HudView { poe2: ctx.game == Game::Poe2, show_guide: hud.guide, show_session: hud.session, ..HudView::default() };
        if hud.guide {
            let current = ctx.campaign.current();
            if let Some(cur) = current {
                let title = sextant_log::route(ctx.game).iter().find(|a| a.number == cur.act).map(|a| a.title).unwrap_or("");
                view.act = if title.is_empty() { format!("Act {}", cur.act) } else { format!("Act {} · {title}", cur.act) };
            } else if ctx.campaign.finished() {
                view.act = "Campaign complete".into();
            }
            let steps = current.into_iter().chain(ctx.campaign.upcoming(6).iter().copied());
            for (i, s) in steps.enumerate() {
                if i > 0 && s.step.optional && !hud.optional_steps {
                    continue;
                }
                if view.steps.len() >= 4 {
                    break;
                }
                let mut tags = Vec::new();
                for (on, label, tone) in [
                    (s.step.waypoint, "Waypoint", Tone::Info),
                    (s.step.trial, "Trial", Tone::Accent),
                    (s.step.lab, "Lab", Tone::Accent),
                    (s.step.quest_reward, "Reward", Tone::Good),
                    (s.step.boss, "Boss", Tone::Bad),
                    (s.step.town, "Town", Tone::Neutral),
                    (s.step.uncertain, "Unverified", Tone::Warn),
                ] {
                    if on {
                        tags.push(Tag::new(label, tone));
                    }
                }
                // The step being played is spelled out; later ones are only named.
                let tasks = if i == 0 {
                    s.step.tasks.iter().filter(|t| hud.optional_steps || !t.optional).map(|t| (t.text.to_owned(), t.optional, t.hints.iter().map(|h| (*h).to_owned()).collect())).collect()
                } else {
                    Vec::new()
                };
                let text = if i == 0 && !tasks.is_empty() { s.step.zone.to_owned() } else if i == 0 { s.step.objective.to_owned() } else { format!("{} · {}", s.step.zone, s.step.objective) };
                view.steps.push(GuideStep { text, zone: s.step.zone.to_owned(), current: i == 0, done: false, optional: s.step.optional, tags, tasks });
            }
        }
        if hud.session {
            let sum = ctx.session.summary(None);
            // Log time stops at the last line; the wall clock since then keeps the timers moving.
            let extra = ctx.last_log_at.map(|t| t.elapsed().as_secs() as i64).unwrap_or(0).min(4 * 3600);
            if let Some(area) = &sum.current_area {
                view.area = match area.level {
                    Some(l) if l > 0 => format!("{} · level {l}", area.name),
                    _ => area.name.clone(),
                };
                view.area_time = fmt_clock(area.secs + extra);
            }
            if sum.started.is_some() {
                view.stats.push(("Session".into(), fmt_span(sum.duration_secs + extra)));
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
            if let Some(l) = sum.character_level {
                view.stats.push(("Level".into(), l.to_string()));
            }
            view.stats.push(("Deaths".into(), sum.deaths.to_string()));
        }
        self.ui.update_hud(move |s| s.view = view);
        self.refresh_visibility();
    }

    /// Forwards a trade request to the user's Telegram chat, if they configured a bot.
    fn telegram(&self, text: String) {
        let t = &self.cfg.trade;
        let (Some(token), Some(chat)) = (self.telegram_secret(), t.telegram_chat_id.clone().filter(|s| !s.is_empty())) else { return };
        let proxy = self.cfg.general.proxy.clone();
        super::price::spawn("telegram", move || {
            let send = || -> Result<(), String> {
                let transport: Arc<dyn Transport> = Arc::new(UreqTransport::new(proxy.as_deref(), Duration::from_secs(15)).map_err(|e| e.to_string())?);
                let body = serde_json::json!({ "chat_id": chat, "text": text }).to_string();
                let res = transport.execute(&HttpRequest::post_json(format!("https://api.telegram.org/bot{}/sendMessage", token.expose()), body)).map_err(|e| e.to_string())?;
                if res.is_success() { Ok(()) } else { Err(format!("HTTP {}", res.status)) }
            };
            if let Err(e) = send() {
                // The token is part of the URL; keep it out of the log whatever the error says.
                let e = e.replace(token.expose(), "<token>");
                eprintln!("sextant: Telegram notification failed: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_log::{EventKind, LogEvent, LogTime, TradeTracker};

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
        assert_eq!(location(&r), "Stash tab “Sell” · left 3, top 5");
    }
}
