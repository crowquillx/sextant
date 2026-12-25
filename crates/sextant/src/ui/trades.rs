//! Trade whisper notifications: a stack of cards at a screen edge.

use rune::{Cx, El, col, el, icon, row, text};
use rune_kit::glyphs;

use super::model::*;
use super::theme::{self, Btn, pal};
use crate::bus::{Bus, Cmd, TradeOp};

pub const TRADES_WIDTH: f32 = 348.0;

pub struct TradesState {
    pub bus: Bus,
    pub cards: Vec<TradeCard>,
    pub compact: bool,
    /// Labels of the user's quick replies, shown as extra buttons on incoming cards.
    pub quick: Vec<String>,
    pub opacity: f32,
    /// How many requests are hidden beyond the visible cards.
    pub overflow: usize,
    /// Stack from the bottom edge upwards.
    pub from_bottom: bool,
    /// AFK / Do Not Disturb: shown above the cards, and by itself when there are none.
    pub away: Vec<(String, Tone)>,
}

impl TradesState {
    pub fn new(bus: Bus) -> TradesState {
        TradesState { bus, cards: Vec::new(), compact: false, quick: Vec::new(), opacity: 0.96, overflow: 0, from_bottom: false, away: Vec::new() }
    }
}

pub fn view(s: &TradesState, cx: &mut Cx<TradesState>) -> El {
    theme::apply_motion(cx);
    cx.zoom(theme::scale());
    let p = pal();
    let mut stack = col().w(TRADES_WIDTH).gap(8.0);
    for (i, (line, tone)) in s.away.iter().enumerate() {
        let c = theme::tone_color(*tone);
        stack = stack.child(
            theme::card().key(format!("trade-away-{i}")).w_full().opacity(s.opacity).border_sides([1.0, 1.0, 1.0, 3.0], c).padding(10.0)
                .child(row().w_full().gap(8.0).items_start().child(icon(&glyphs::WARNING, 14.0).color(c).mt(1.0)).child(text(line.clone()).font(theme::SMALL_STRONG).color(p.text).wrap().grow(1.0).shrink().min_w(0.0))),
        );
    }
    for c in &s.cards {
        stack = stack.child(card(s, c));
    }
    if s.overflow > 0 {
        stack = stack.child(
            el().self_center().px(10.0).h(22.0).center().radius(theme::R).fill(p.bg).border(1.0, p.border).opacity(s.opacity)
                .child(text(format!("+{} more", s.overflow)).font(theme::SMALL_STRONG).color(p.muted)),
        );
    }
    super::pointer::track(super::pointer::Surface::Trades, stack)
}

fn op(id: u64, op: TradeOp) -> impl Fn(&mut TradesState) + 'static {
    move |s: &mut TradesState| s.bus.send(Cmd::Trade { id, op: op.clone() })
}

fn small_button(label: &str, kind: Btn) -> El {
    theme::button(label, kind).h(23.0).px(8.0)
}

fn card(s: &TradesState, c: &TradeCard) -> El {
    let p = pal();
    let id = c.id;
    let accent = if c.incoming { p.good } else { p.info };
    // The age ticks: what it moves beside it lands at once instead of gliding part of a pixel.
    let mut head = row().w_full().gap(6.0).center_y().instant_changes()
        .child(el().px(5.0).h(16.0).center().radius(theme::R).fill(accent.alpha(0.16)).child(text(if c.incoming { "SELL" } else { "BUY" }).font(theme::CAPTION).color(accent)))
        .child(text(c.player.clone()).font(theme::BODY_STRONG).color(p.text).truncate().grow(1.0).shrink().min_w(0.0).help_when_truncated(c.player.clone()));
    if c.selected {
        // What the trade hotkeys act on; the border alone cannot say it once the buyer is here.
        head = head.child(icon(&glyphs::KEYBOARD, 12.0).color(p.accent).help("Trade hotkeys act on this card"));
    }
    if c.joined {
        let since = if c.joined_at.is_empty() { String::new() } else { format!(" since {}", c.joined_at) };
        head = head.child(icon(&theme::ICON_HOME, 12.0).color(p.good).help(if c.incoming { format!("Buyer is in your hideout{since}") } else { format!("You are in the seller's area{since}") }));
    }
    head = head
        .child(text(c.age.clone()).font(theme::SMALL).color(p.faint))
        .child(theme::icon_button(&glyphs::CLOSE, "Dismiss").key(format!("trade-{id}-dismiss")).size(20.0, 20.0).on_press(op(id, TradeOp::Dismiss)));

    // What is known about the other player and the request goes on a line of its own, so a
    // long character name is not squeezed out by it.
    let mut tags: Vec<El> = Vec::new();
    let done = c.stage != TradeStage::Open;
    if done {
        tags.push(text("traded").font(theme::SMALL_STRONG).color(p.good).help("The trade is done and recorded. This card goes away by itself."));
    }
    if !c.guild.is_empty() {
        tags.push(text(format!("<{}>", c.guild)).font(theme::SMALL).color(p.faint).truncate().shrink().min_w(0.0).help("Guild"));
    }
    if c.left {
        tags.push(text("left").font(theme::SMALL_STRONG).color(p.warn).help(if c.incoming { "The buyer was here and left" } else { "You left the seller's area" }));
    }
    if c.cancelled > 0 {
        tags.push(text(if c.cancelled == 1 { "cancelled".to_owned() } else { format!("cancelled ×{}", c.cancelled) }).font(theme::SMALL_STRONG).color(p.warn).help("The trade window was cancelled"));
    }
    if !c.language.is_empty() {
        tags.push(text(c.language.clone()).font(theme::SMALL).color(p.info).help(format!("The whisper is in {}; replies are sent as you wrote them", c.language)));
    }
    if c.repeats > 1 {
        tags.push(text(format!("asked ×{}", c.repeats)).font(theme::SMALL_STRONG).color(p.warn).help("Repeated requests"));
    }

    let mut item_line = row().w_full().gap(8.0).items_end()
        .child(text(c.item.clone()).font(theme::BODY).color(theme::rarity_color(Rarity::Rare)).truncate().grow(1.0).help_when_truncated(c.item.clone()));
    if let Some(m) = &c.price {
        item_line = item_line.child(theme::money(m, false));
    }

    let mut body = col().w_full().gap(5.0).child(head);
    if !tags.is_empty() {
        body = body.child(row().key(format!("trade-{id}-tags")).w_full().gap(8.0).center_y().flex_wrap().children(tags));
    }
    body = body.child(item_line);
    if !c.worth.is_empty() {
        let color = if c.worth_tone == Tone::Neutral { p.faint } else { theme::tone_color(c.worth_tone) };
        body = body.child(row().w_full().justify_end().child(text(c.worth.clone()).font(theme::SMALL).color(color).truncate()));
    }
    if c.other_league {
        // A request for another league is the classic wasted invite.
        body = body.child(text(format!("League: {} (different from your active league)", c.league)).font(theme::SMALL_STRONG).color(p.warn).wrap());
    }
    // Follow-ups are shown on every card, compact or not: they are the part that needs an answer.
    for (mine, line) in &c.chat {
        body = body.child(
            row().w_full().gap(5.0)
                .child(text(if *mine { "you" } else { "them" }).font(theme::CAPTION).color(if *mine { p.faint } else { p.accent }))
                .child(text(line.clone()).font(theme::SMALL).color(if *mine { p.muted } else { p.text }).wrap().max_lines(3).grow(1.0).shrink()),
        );
    }
    if !done && (!s.compact || c.expanded) {
        if !c.other_league && !c.league.is_empty() {
            body = body.child(text(c.league.clone()).font(theme::SMALL).color(p.faint).truncate());
        }
        if !c.location.is_empty() {
            let mut loc = row().w_full().gap(6.0).center_y().child(text(c.location.clone()).font(theme::SMALL).color(p.muted).truncate().grow(1.0));
            if c.incoming {
                loc = loc.child(
                    theme::chip("Highlight", c.highlighted.then_some(true)).key(format!("trade-{id}-hl")).h(18.0).px(6.0)
                        .help("Highlight this item's cell in your stash")
                        .on_press(op(id, TradeOp::Highlight(!c.highlighted))),
                );
            }
            body = body.child(loc);
        }
        if !c.message.is_empty() {
            body = body.child(text(format!("“{}”", c.message)).font(theme::SMALL).color(p.text).wrap().max_lines(3));
        }
    }

    let mut buttons = row().w_full().gap(4.0).flex_wrap();
    if done {
        // One press types one chat line, so the thanks and the end of the party are two buttons.
        let thanked = c.stage == TradeStage::Thanked;
        if !thanked {
            buttons = buttons.child(small_button("Thanks", Btn::Primary).key(format!("trade-{id}-thanks")).help("Say thanks").on_press(op(id, TradeOp::Thanks)));
        }
        let last = if thanked { Btn::Primary } else { Btn::Normal };
        buttons = buttons.child(if c.incoming {
            small_button("Kick", last).key(format!("trade-{id}-kick")).help("Remove the buyer from your party").on_press(op(id, TradeOp::Kick))
        } else {
            small_button("Leave party", last).key(format!("trade-{id}-leave")).help("Leave the seller's party").on_press(op(id, TradeOp::Leave))
        });
    } else if c.incoming {
        buttons = buttons
            .child(small_button("Invite", if c.joined { Btn::Normal } else { Btn::Primary }).key(format!("trade-{id}-invite")).on_press(op(id, TradeOp::Invite)))
            .child(small_button("Trade", if c.joined { Btn::Primary } else { Btn::Normal }).key(format!("trade-{id}-trade")).on_press(op(id, TradeOp::TradeWith)))
            .child(small_button("Thanks", Btn::Normal).key(format!("trade-{id}-thanks")).help("Say thanks and record the trade").on_press(op(id, TradeOp::Thanks)))
            .child(small_button("Still?", Btn::Ghost).key(format!("trade-{id}-still")).help("Ask if still interested").on_press(op(id, TradeOp::StillInterested)))
            .child(small_button("Busy", Btn::Ghost).key(format!("trade-{id}-busy")).help("Tell the buyer you are busy").on_press(op(id, TradeOp::Busy)))
            .child(small_button("Sold", Btn::Ghost).key(format!("trade-{id}-sold")).help("Tell the buyer it is sold and dismiss").on_press(op(id, TradeOp::Sold)));
        for (i, label) in s.quick.iter().enumerate() {
            buttons = buttons.child(small_button(label, Btn::Ghost).key(format!("trade-{id}-quick-{i}")).on_press(op(id, TradeOp::Quick(i))));
        }
        buttons = buttons
            .child(small_button("Kick", Btn::Ghost).key(format!("trade-{id}-kick")).on_press(op(id, TradeOp::Kick)))
            .child(small_button("Whois", Btn::Ghost).key(format!("trade-{id}-whois")).help("Ask the game who this is; the answer appears as a notice").on_press(op(id, TradeOp::Whois)))
            .child(small_button("Ignore", Btn::Ghost).key(format!("trade-{id}-ignore")).help("Drop this player's trade whispers from now on. Undo in Tools → Trades.").on_press(op(id, TradeOp::Ignore)));
    } else {
        buttons = buttons
            .child(small_button("Hideout", if c.joined { Btn::Normal } else { Btn::Primary }).key(format!("trade-{id}-hideout")).help("Travel to the seller's hideout").on_press(op(id, TradeOp::Hideout)))
            .child(small_button("Trade", if c.joined { Btn::Primary } else { Btn::Normal }).key(format!("trade-{id}-trade")).on_press(op(id, TradeOp::TradeWith)))
            .child(small_button("Thanks", Btn::Normal).key(format!("trade-{id}-thanks")).help("Say thanks and record the trade").on_press(op(id, TradeOp::Thanks)))
            .child(small_button("Whois", Btn::Ghost).key(format!("trade-{id}-whois")).help("Ask the game who this is; the answer appears as a notice").on_press(op(id, TradeOp::Whois)));
        if c.resend {
            buttons = buttons.child(small_button("Whisper again", Btn::Ghost).key(format!("trade-{id}-repeat")).help("Send the original whisper once more").on_press(op(id, TradeOp::Repeat)));
        }
    }
    body = body.child(buttons);

    theme::card()
        .key(format!("trade-{id}"))
        .w_full()
        .opacity(s.opacity)
        .border_sides([1.0, 1.0, 1.0, 3.0], if c.joined { p.good } else if c.selected { p.accent } else { p.border })
        .padding(10.0)
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_growing_older_draws_once() {
        let age = |s: &mut TradesState, i: i64| s.cards[0].age = crate::engine::listing::fmt_age(i);
        let mut state = TradesState::new(Bus::dead());
        state.cards = vec![TradeCard { id: 1, incoming: true, player: "ABuyerWithALongCharacterName".into(), item: "Tabula Rasa Simple Robe".into(), age: "0s".into(), ..TradeCard::default() }];
        let mut rt = rune::Runtime::new(state, view, (TRADES_WIDTH, 300.0), rune::Env::new(true, 1.0));
        let frames = crate::ui::hud::tests::frames_per_tick(&mut rt, 90, age);
        assert!(frames <= 2, "{frames} frames for one tick");
    }
}
