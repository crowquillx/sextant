//! "Craft with" on the Inspect tab: the currencies, and what the picked one can do to the item.

use rune::{El, col, el, row, spacer, text};

use super::icons;
use super::model::*;
use super::panel::PanelState;
use super::panel_tools::{list_box, stripe};
use super::theme::{self, Btn, pal};
use crate::bus::Cmd;
use crate::engine::craft::CraftOp;

/// A selectable pill with the currency's art; `dim` when it is of no use on this item.
fn pill(key: String, label: &str, icon: &str, on: bool, dim: bool, op: CraftOp) -> El {
    let p = pal();
    let (fill, fg, border) = if on { (p.accent_dim, theme::lettering(), p.accent.alpha(0.55)) } else { (rune::Color::TRANSPARENT, p.muted, p.border) };
    let mut inner = row().gap(4.0).center_y();
    if let Some(icon) = icons::icon(icon, 16.0) {
        inner = inner.child(icon);
    }
    el().key(key)
        .h(24.0)
        .px(7.0)
        .center()
        .radius(theme::R)
        .fill(fill)
        .border(1.0, border)
        .hover_border(p.border_strong)
        .cursor(rune::Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label(label)
        .checked(on)
        .opacity(if dim && !on { 0.45 } else { 1.0 })
        .on_press(move |s: &mut PanelState| s.bus.send(Cmd::Craft(op)))
        .child(inner.child(text(label).font(theme::SMALL_STRONG).color(fg).a11y_hidden()))
}

/// Width of the tier and chance columns.
const SPAN: f32 = 48.0;
const CHANCE: f32 = 44.0;

fn added(r: &CraftRow, i: usize, key: String, open: bool) -> El {
    let p = pal();
    let mut head = row().w_full().min_h(24.0).px(8.0).py(3.0).gap(8.0).items_start();
    if !r.span.is_empty() {
        head = head.child(text(r.span.clone()).font(theme::SMALL).color(p.faint).w(SPAN));
    }
    if !r.chance.is_empty() {
        head = head.child(text(r.chance.clone()).font(theme::SMALL_STRONG).color(if r.chance == "?" { p.faint } else { p.accent }).w(CHANCE).align(rune::Align::End));
    }
    head = head.child(text(r.text.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink());
    if !r.mark.is_empty() {
        head = head.child(theme::tag(&Tag::new(r.mark.clone(), Tone::Accent)));
    }
    let mut c = col().key(key).w_full().fill(stripe(i)).child(head);
    if open {
        for t in &r.tiers {
            let mut line = row().w_full().px(8.0).pl(22.0).py(2.0).gap(8.0)
                .child(text(t.label.clone()).font(theme::SMALL_STRONG).color(p.accent).w(26.0));
            if !t.chance.is_empty() {
                line = line.child(text(t.chance.clone()).font(theme::SMALL).color(p.muted).w(CHANCE).align(rune::Align::End));
            }
            c = c.child(
                line.child(text(t.text.clone()).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink())
                    .child(text(format!("level {}", t.level)).font(theme::SMALL).color(p.faint)),
            );
        }
    }
    c
}

fn title(label: &str) -> El {
    let p = pal();
    row().w_full().px(8.0).py(4.0).fill(p.surface).child(text(label.to_owned()).font(theme::SMALL_STRONG).color(p.muted))
}

fn chosen(c: &CraftChosen, open: bool) -> El {
    let p = pal();
    let mut head = row().key("craft-chosen").w_full().gap(8.0).center_y().child(text(c.name.clone()).font(theme::BODY_STRONG).color(p.text));
    if let Some(price) = &c.price {
        head = head.child(theme::money(price, false));
    }
    head = head.child(spacer());
    if !c.sides.is_empty() {
        head = head.child(
            theme::button(if open { "Hide tiers" } else { "Show tiers" }, Btn::Ghost).key("craft-tiers").on_press(|s: &mut PanelState| s.modref_open = !s.modref_open),
        );
    }
    let mut body = col().w_full().gap(8.0).child(head);
    if !c.grades.is_empty() {
        let mut grades = row().key("craft-grades").w_full().gap(6.0).flex_wrap();
        for (i, g) in c.grades.iter().enumerate() {
            grades = grades.child(pill(format!("craft-grade-{i}"), &g.label, "", g.on, false, CraftOp::Grade(i)).help(g.help.clone()));
        }
        body = body.child(grades);
    }
    if !c.omens.is_empty() {
        let mut omens = row().key("craft-omens").w_full().gap(6.0).center_y().flex_wrap().child(text(c.omens_title.clone()).font(theme::SMALL).color(p.faint));
        for (i, o) in c.omens.iter().enumerate() {
            let price = o.price.as_ref().map(|m| format!(" · {} {}", fmt_amount(m.amount), m.currency)).unwrap_or_default();
            omens = omens.child(pill(format!("craft-omen-{i}"), &o.label, &o.icon, o.on, false, CraftOp::Extra(i)).help(format!("{}{price}", o.name)));
        }
        body = body.child(omens);
    }
    if !c.blocked.is_empty() {
        return body.child(text(c.blocked.clone()).key("craft-blocked").font(theme::BODY).color(p.warn).wrap());
    }
    let chances = |mut b: El, lines: &[(String, String)]| {
        for (i, (line, chance)) in lines.iter().enumerate() {
            b = b.child(
                row().w_full().min_h(24.0).px(8.0).py(3.0).gap(8.0).fill(stripe(i))
                    .child(text(line.clone()).font(theme::SMALL).color(p.text).wrap().grow(1.0).shrink())
                    .child(text(chance.clone()).font(theme::SMALL_STRONG).color(p.accent)),
            );
        }
        b
    };
    if !c.results.is_empty() {
        body = body.child(chances(list_box().key("craft-results").child(title("What can happen")), &c.results));
    }
    if !c.targets.is_empty() {
        // Losing what the item has is the part to notice.
        let head = title(&c.targets_title).fill(if c.targets_title == "Can remove" { p.bad.alpha(0.14) } else { p.surface });
        body = body.child(chances(list_box().key("craft-targets").child(head), &c.targets));
    }
    for (n, side) in c.sides.iter().enumerate() {
        let mut b = list_box().key(format!("craft-side-{n}")).child(title(&side.title));
        for (i, r) in side.rows.iter().enumerate() {
            b = b.child(added(r, i, format!("craft-{n}-{i}"), open));
        }
        body = body.child(b);
    }
    if !c.essences.is_empty() {
        let mut b = list_box().key("craft-essences");
        for (i, e) in c.essences.iter().enumerate() {
            let usable = e.blocked.is_empty();
            let mut name = row().w_full().gap(6.0).center_y();
            if let Some(icon) = icons::icon(&e.icon, 18.0) {
                name = name.child(icon);
            }
            name = name.child(text(e.name.clone()).font(theme::SMALL_STRONG).color(if usable { p.text } else { p.faint }).wrap().grow(1.0).shrink());
            if let Some(price) = &e.price {
                name = name.child(theme::money(price, false));
            }
            if !e.cost.is_empty() {
                name = name.child(text(e.cost.clone()).font(theme::SMALL).color(if usable { p.accent } else { p.faint }));
            }
            let facts: Vec<&str> = [e.side.as_str(), e.blocked.as_str()].into_iter().filter(|f| !f.is_empty()).collect();
            b = b.child(
                col().w_full().px(8.0).py(4.0).gap(2.0).fill(stripe(i)).child(name).child(
                    row().w_full().gap(8.0)
                        .child(text(e.text.clone()).font(theme::SMALL).color(if usable { p.muted } else { p.faint }).wrap().grow(1.0).shrink())
                        .child(text(facts.join(" · ")).font(theme::SMALL).color(if usable { p.faint } else { p.warn })),
                ),
            );
        }
        body = body.child(b);
    }
    for (i, n) in c.notes.iter().enumerate() {
        body = body.child(text(n.clone()).key(format!("craft-note-{i}")).font(theme::SMALL).color(p.faint).wrap());
    }
    body
}

/// The whole section; nothing for items the currencies are not for.
pub fn craft(s: &PanelState) -> Option<El> {
    let v = &s.craft;
    if v.orbs.is_empty() {
        return None;
    }
    let mut orbs = row().w_full().gap(6.0).flex_wrap();
    for (i, o) in v.orbs.iter().enumerate() {
        let chip = pill(format!("craft-orb-{i}"), &o.label, &o.icon, o.on, !o.blocked.is_empty(), CraftOp::Pick(i));
        orbs = orbs.child(if o.blocked.is_empty() { chip } else { chip.help(o.blocked.clone()) });
    }
    let mut body = col().w_full().gap(8.0).child(theme::caption("Craft with")).child(orbs);
    if let Some(c) = &v.chosen {
        body = body.child(chosen(c, s.modref_open));
    }
    Some(body)
}
