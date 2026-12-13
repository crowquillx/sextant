mod common;
use common::*;
use sextant_core::*;

fn exercise(text: &str, game: Game) {
    if let Ok(item) = parse_item(text, game, data(game)) {
        for profile in [Profile::QuickPrice, Profile::ExactMatch] {
            let q = PriceQuery::suggest(&item, profile, &QueryDefaults::default());
            let _ = (q.to_trade_json(), q.to_exchange_json());
            if profile == Profile::QuickPrice {
                (0..q.stats.len()).for_each(|i| drop(importance::stat_importance(&item, &q, i)));
            }
        }
    }
}

/// Every number in `line` replaced by `with`.
fn renumbered(line: &str, with: &str) -> String {
    let mut out = String::new();
    let mut in_number = false;
    for c in line.chars() {
        if c.is_ascii_digit() {
            if !in_number {
                out.push_str(with);
            }
            in_number = true;
        } else {
            in_number = false;
            out.push(c);
        }
    }
    out
}

/// Copied item text comes from the game, but a cut-off copy, a line the parser has not seen
/// or numbers past any real roll must not stop the overlay: each fixture with each line
/// dropped, doubled, cut in half and renumbered, and the whole text cut at many points.
fn mangled_items_never_panic(game: Game, part: usize, parts: usize) {
    let fixtures = all_fixtures(game);
    let mut tried = 0usize;
    for (name, text) in fixtures.iter().skip(part).step_by(parts) {
        let lines: Vec<&str> = text.lines().collect();
        let mut check = |what: &str, t: String| {
            tried += 1;
            let r = std::panic::catch_unwind(|| exercise(&t, game));
            assert!(r.is_ok(), "{name}: {what}");
        };
        for (i, line) in lines.iter().enumerate() {
            let with = |new: &str| {
                let mut v = lines.clone();
                v[i] = new;
                v.join("\n")
            };
            let mut dropped = lines.clone();
            dropped.remove(i);
            check(&format!("without line {i} {line:?}"), dropped.join("\n"));
            check(&format!("line {i} twice"), with(&format!("{line}\n{line}")));
            let half: String = line.chars().take(line.chars().count() / 2).collect();
            check(&format!("line {i} cut to {half:?}"), with(&half));
            let changed = renumbered(line, if i % 2 == 0 { "99999999999999999999" } else { "-1" });
            check(&format!("line {i} as {changed:?}"), with(&changed));
        }
        let cuts: Vec<usize> = text.char_indices().map(|(at, _)| at).step_by(41).collect();
        for at in cuts {
            check(&format!("cut at byte {at}"), text[..at].to_owned());
        }
    }
    assert!(tried > 100, "the fixtures were read");
}

#[test]
fn mangled_poe1_items_never_panic_a() {
    mangled_items_never_panic(Game::Poe1, 0, 3);
}

#[test]
fn mangled_poe1_items_never_panic_b() {
    mangled_items_never_panic(Game::Poe1, 1, 3);
}

#[test]
fn mangled_poe1_items_never_panic_c() {
    mangled_items_never_panic(Game::Poe1, 2, 3);
}

#[test]
fn mangled_poe2_items_never_panic() {
    mangled_items_never_panic(Game::Poe2, 0, 1);
}
