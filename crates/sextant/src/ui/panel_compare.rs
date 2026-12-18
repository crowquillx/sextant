//! "Is this an upgrade?" on the Inspect tab: the inspected item beside what the active build
//! wears in the same slot.

use rune::{El, col, row, text};

use super::model::*;
use super::panel_tools::{list_box, stripe};
use super::theme::{self, pal};

/// Width of the two number columns and the change column.
const NUMBER: f32 = 64.0;
const CHANGE: f32 = 64.0;

/// The comparison, or `None` when there is no build to compare with.
pub fn compare(view: &CompareView) -> Option<El> {
    let p = pal();
    if view.build.is_empty() {
        return None;
    }
    let mut c = col().w_full().gap(6.0).child(
        row().w_full().gap(8.0).center_y()
            .child(theme::caption("Against your build"))
            .child(text(view.build.clone()).font(theme::SMALL).color(p.faint).truncate().grow(1.0).shrink().align(rune::Align::End)),
    );
    if !view.note.is_empty() {
        c = c.child(text(view.note.clone()).font(theme::SMALL).color(p.muted).wrap().key("compare-note"));
    }
    if view.slots.iter().any(|s| !s.rows.is_empty()) {
        c = c.child(text("The items' own numbers, not your character's: Path of Building weighs them against the whole build.").font(theme::SMALL).color(p.faint).wrap().key("compare-hint"));
    }
    for (i, slot) in view.slots.iter().enumerate() {
        c = c.child(slot_card(slot, i));
    }
    Some(c)
}

fn slot_card(s: &CompareSlotView, i: usize) -> El {
    let p = pal();
    let name = if s.name.is_empty() { s.base.clone() } else { s.name.clone() };
    let mut head = col().w_full().px(8.0).py(5.0).gap(1.0).fill(p.surface).child(
        row().w_full().gap(6.0).center_y()
            .child(text(name).font(theme::BODY_STRONG).color(theme::rarity_color(s.rarity)).truncate().grow(1.0).shrink())
            .child(text(s.slot.clone()).font(theme::SMALL).color(p.faint)),
    );
    if !s.base.is_empty() && s.base != s.name && !s.name.is_empty() {
        head = head.child(text(s.base.clone()).font(theme::SMALL).color(p.muted).truncate());
    }
    let mut card = list_box().key(format!("compare-{i}")).child(head);
    if !s.rows.is_empty() {
        card = card.child(table(&s.rows, "Worn", "This item"));
    }
    for (n, m) in s.mods.iter().enumerate() {
        card = card.child(row().w_full().px(8.0).py(2.0).fill(stripe(n)).child(text(m.clone()).font(theme::SMALL).color(p.text.alpha(0.85)).wrap().grow(1.0).shrink()));
    }
    if let Some(ch) = &s.character {
        let mut block = col().w_full().pt(8.0).gap(2.0).child(row().w_full().px(8.0).child(theme::caption("Whole character")).child(text(ch.source.clone()).font(theme::SMALL).color(p.faint).grow(1.0).shrink().align(rune::Align::End)));
        if !ch.rows.is_empty() {
            block = block.child(table(&ch.rows, "Now", "With this"));
        }
        if !ch.note.is_empty() {
            block = block.child(text(ch.note.clone()).font(theme::SMALL).color(p.muted).wrap().px(8.0).pb(4.0));
        }
        card = card.child(block.key("character"));
    }
    card
}

fn table(rows: &[CompareRow], worn: &str, this: &str) -> El {
    let p = pal();
    let heading = |s: &str, w: f32| text(s.to_owned()).font(theme::SMALL).color(p.faint).w(w).align(rune::Align::End);
    let mut t = col().w_full().child(
        row().w_full().px(8.0).py(2.0).gap(6.0)
            .child(text(String::new()).font(theme::SMALL).grow(1.0))
            .child(heading(worn, NUMBER))
            .child(heading(this, NUMBER))
            .child(heading("Change", CHANGE)),
    );
    for (i, r) in rows.iter().enumerate() {
        let change = if r.change.is_empty() { p.faint } else { theme::tone_color(r.tone) };
        t = t.child(
            row().w_full().min_h(21.0).px(8.0).gap(6.0).center_y().fill(stripe(i + 1))
                .child(text(r.label.clone()).font(theme::SMALL).color(p.muted).truncate().grow(1.0).shrink())
                .child(text(r.equipped.clone()).font(theme::NUM).color(if r.equipped == "?" { p.faint } else { p.text.alpha(0.8) }).w(NUMBER).align(rune::Align::End))
                .child(text(r.hovered.clone()).font(theme::NUM).color(p.text).w(NUMBER).align(rune::Align::End))
                .child(text(if r.change.is_empty() { "—".to_owned() } else { r.change.clone() }).font(theme::NUM).color(change).w(CHANGE).align(rune::Align::End)),
        );
    }
    t
}
