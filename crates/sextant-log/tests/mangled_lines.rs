//! `Client.txt` is written by the game, but a line cut off by a crash, a line of a client
//! version not seen yet, or a number past anything real must not stop the trackers: every
//! real line in `testdata/log` is cut, renumbered and garbled, and the result is fed through
//! the parser and every tracker, in order, with the summaries read after each line.

use sextant_log::{AreaTracker, CampaignProgress, Game, LevelTracker, SessionTracker, Splits, TradeTracker, parse_line};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/log")
}

/// Every real line, with its game: the sample log and both tables of quoted lines.
fn real_lines() -> Vec<(Game, String)> {
    let mut out: Vec<(Game, String)> = std::fs::read_to_string(root().join("sample_poe1_client.txt")).unwrap().lines().map(|l| (Game::Poe1, l.to_owned())).collect();
    for table in ["real_misc.tsv", "poe1_locales.tsv"] {
        for row in std::fs::read_to_string(root().join(table)).unwrap().lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let cells: Vec<&str> = row.split('\t').collect();
            let game = if cells[0] == "poe2" { Game::Poe2 } else { Game::Poe1 };
            if let Some(line) = cells.last() {
                out.push((game, (*line).to_owned()));
            }
        }
    }
    out
}

/// Every run of digits in `line` replaced by `with`.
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

/// What a real line can turn into.
fn variants(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    // Cut at every eighth character, and just before the end.
    for at in (0..chars.len()).step_by(8).chain([chars.len().saturating_sub(1)]) {
        out.push(chars[..at].iter().collect());
    }
    for with in ["99999999999999999999", "4294967296", "-1", "0", "1.5e308"] {
        out.push(renumbered(line, with));
    }
    // Text after the client tag garbled, doubled, or made of characters of other scripts.
    if let Some(at) = line.find("] ") {
        let (head, tail) = line.split_at(at + 2);
        out.push(format!("{head}{tail}{tail}"));
        out.push(format!("{head}{}", tail.chars().rev().collect::<String>()));
        out.push(format!("{head}{}", tail.replace(' ', "  ").replace(':', "：")));
        out.push(format!("{head}@ é漢字🙂 : \u{0} \u{FEFF}{tail}"));
        out.push(format!("{head}{}", "a".repeat(20_000)));
    }
    out
}

struct Trackers {
    trades: TradeTracker,
    session: SessionTracker,
    levels: LevelTracker,
    areas: AreaTracker,
    splits: Splits,
    campaign: CampaignProgress,
}

impl Trackers {
    fn new(game: Game) -> Self {
        let mut session = SessionTracker::new(game);
        session.set_character(Some("MyWitch".into()));
        Self { trades: TradeTracker::new(), session, levels: LevelTracker::new(game), areas: AreaTracker::new(game), splits: Splits::new(game), campaign: CampaignProgress::new(game) }
    }

    fn feed(&mut self, line: &str, game: Game) {
        let Some(ev) = parse_line(line, game) else { return };
        let _ = self.trades.feed_all(&ev);
        self.session.feed(&ev);
        self.levels.feed(&ev);
        self.areas.feed(&ev);
        self.splits.feed(&ev);
        self.campaign.feed(&ev);
        // What the panel reads after every line.
        let _ = self.session.summary(Some(ev.time));
        let _ = (self.levels.history().len(), self.splits.splits().len(), self.splits.current_act());
        let _ = sextant_log::to_csv(self.trades.history());
    }
}

#[test]
fn mangled_log_lines_never_stop_the_trackers() {
    let lines = real_lines();
    assert!(lines.len() >= 40, "{} real lines", lines.len());
    let mut tried = 0usize;
    for game in [Game::Poe1, Game::Poe2] {
        let mut t = Trackers::new(game);
        for (line_game, line) in lines.iter().filter(|(g, _)| *g == game) {
            for v in variants(line) {
                tried += 1;
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.feed(&v, *line_game)));
                assert!(r.is_ok(), "{game:?}: {v:?}");
                // The real line after the mangled one still goes through.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.feed(line, *line_game)));
                assert!(r.is_ok(), "{game:?}: {line:?} after {v:?}");
            }
        }
    }
    assert!(tried > 1000, "{tried} variants");
}
