//! Search across all reference sheets.

use serde::{Deserialize, Serialize};

use super::{Sheet, sheets};
use crate::game::Game;

/// One search result: a row of a sheet, or a sheet as a whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetHit {
    /// Game of the sheet.
    pub game: Game,
    /// [`Sheet::id`].
    pub sheet_id: String,
    /// [`Sheet::title`].
    pub sheet_title: String,
    /// Index into [`Sheet::rows`]; `None` when the sheet itself matched (its title or category).
    pub row: Option<usize>,
    /// The row's label, or the sheet title for a sheet hit.
    pub label: String,
    /// Index into [`Sheet::columns`] of the first column a query word was found in.
    pub column: usize,
    /// Text of that column, for a preview.
    pub snippet: String,
    /// Higher is better; only meaningful for ordering.
    pub score: u32,
}

/// Lower case, with punctuation that people leave out when typing removed (`Adder's Touch`
/// is found by `adders touch`, `Blight-ravaged` by `blight ravaged`).
fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\'' | '\u{2019}' => {}
            '-' | '\u{2013}' | '_' | '/' | ',' | ';' | ':' | '(' | ')' | '+' => out.push(' '),
            c => out.extend(c.to_lowercase()),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn score_row(sheet: &Sheet, row: usize, terms: &[String], whole: &str) -> Option<(u32, usize)> {
    let r = &sheet.rows[row];
    let label = normalise(&r.label);
    let cells: Vec<String> = r.cells.iter().map(|c| normalise(c)).collect();
    let tag = r.tag.as_deref().map(normalise).unwrap_or_default();
    let title = normalise(&sheet.title);
    // Every word must be somewhere in the row; the sheet title may supply words too, so
    // that "essence anger bow" or "anoint golden" narrow down to a sheet.
    let in_row = |t: &String| label.contains(t.as_str()) || cells.iter().any(|c| c.contains(t.as_str())) || tag.contains(t.as_str());
    if !terms.iter().all(|t| in_row(t) || title.contains(t.as_str())) || !terms.iter().any(in_row) {
        return None;
    }
    let in_label = terms.iter().filter(|t| label.contains(t.as_str())).count();
    let mut score = 0;
    if label == whole {
        score += 1000;
    } else if label.starts_with(whole) {
        score += 600;
    } else if label.contains(whole) {
        score += 400;
    } else if cells.iter().any(|c| c.contains(whole)) {
        score += 150;
    }
    score += 100 * in_label as u32;
    // Whole-word hits beat hits inside a longer word.
    let words: Vec<&str> = label.split(' ').collect();
    score += 20 * terms.iter().filter(|t| words.contains(&t.as_str())).count() as u32;
    // Where to point: the label when it has any of the words, else the cell holding the
    // whole phrase, else the first cell holding a word.
    let column = if in_label > 0 {
        0
    } else {
        cells
            .iter()
            .position(|c| c.contains(whole))
            .or_else(|| terms.iter().find_map(|t| cells.iter().position(|c| c.contains(t.as_str()))))
            .map_or(0, |i| i + 1)
    };
    Some((score, column))
}

/// Finds rows and sheets of one game matching `query`.
///
/// The query is split into words; a row matches when every word occurs in it (label,
/// cells or tag) or in its sheet's title, at least one of them in the row itself. Case,
/// apostrophes and hyphens do not matter. A sheet whose title or category holds every
/// word is returned as a hit of its own, ahead of its rows. Best matches come first
/// (exact label, label prefix, label, other cells), ties in sheet and row order; at most
/// `limit` hits are returned. An empty query matches nothing.
pub fn search_sheets(game: Game, query: &str, limit: usize) -> Vec<SheetHit> {
    let whole = normalise(query);
    let terms: Vec<String> = whole.split(' ').filter(|t| !t.is_empty()).map(str::to_string).collect();
    if terms.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for sheet in sheets(game) {
        let heading = format!("{} {}", normalise(&sheet.title), normalise(&sheet.category));
        if terms.iter().all(|t| heading.contains(t.as_str())) {
            hits.push(SheetHit {
                game,
                sheet_id: sheet.id.clone(),
                sheet_title: sheet.title.clone(),
                row: None,
                label: sheet.title.clone(),
                column: 0,
                snippet: format!("{} {}", sheet.rows.len(), if sheet.rows.len() == 1 { "row" } else { "rows" }),
                score: 2000,
            });
        }
        for row in 0..sheet.rows.len() {
            if let Some((score, column)) = score_row(sheet, row, &terms, &whole) {
                let r = &sheet.rows[row];
                let snippet = if column == 0 { r.cells.first().cloned().unwrap_or_default() } else { r.cells[column - 1].clone() };
                hits.push(SheetHit { game, sheet_id: sheet.id.clone(), sheet_title: sheet.title.clone(), row: Some(row), label: r.label.clone(), column, snippet, score });
            }
        }
    }
    // Stable: equal scores keep sheet and row order.
    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    hits.truncate(limit);
    hits
}

/// [`search_sheets`] over both games, the hits of `first` ahead of equally good ones of
/// the other game.
pub fn search_all_sheets(first: Game, query: &str, limit: usize) -> Vec<SheetHit> {
    let other = match first {
        Game::Poe1 => Game::Poe2,
        Game::Poe2 => Game::Poe1,
    };
    let mut hits = search_sheets(first, query, limit);
    hits.extend(search_sheets(other, query, limit));
    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    hits.truncate(limit);
    hits
}
