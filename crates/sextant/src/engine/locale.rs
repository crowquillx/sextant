//! Items copied from a game client in another language: their text is put into English before it
//! is read, with the game's names and modifier texts in that language, downloaded once.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sextant_core::locale::{Language, LocaleTable, detect, translate};
use sextant_core::{Game, GameData, ParsedItem, parse_item};
use sextant_net::locale::LocaleClient;

use super::price::{Done, spawn};
use super::{Engine, Msg};

/// How long a failed download waits before the next item asks for it again.
const RETRY: Duration = Duration::from_secs(60);

/// The tables of the languages items were copied in.
#[derive(Default)]
pub struct LocaleState {
    tables: HashMap<(Game, Language), Arc<LocaleTable>>,
    loading: HashSet<(Game, Language)>,
    failed: HashMap<(Game, Language), (String, Instant)>,
    /// What the panel says about the item read last, when it was not in English.
    pub(super) note: Option<String>,
}

/// Why copied text gave no item.
pub(super) enum ItemError {
    /// It is no item, or not one the parser can read.
    Parse(sextant_core::item::ParseError),
    /// It is in another language and cannot be read yet, said in a sentence.
    Language(String),
}

impl Engine {
    /// Reads copied item text, put into English first when it is in another language.
    pub(super) fn read_item(&mut self, text: &str, game: Game, data: &GameData) -> Result<ParsedItem, ItemError> {
        self.locale.note = None;
        let Some(language) = detect(text) else {
            return parse_item(text, game, data).map_err(ItemError::Parse);
        };
        let key = (game, language);
        if !self.locale.tables.contains_key(&key) {
            self.saved_locale(game, language);
        }
        let Some(table) = self.locale.tables.get(&key).cloned() else {
            return Err(ItemError::Language(self.ask_for_locale(game, language)));
        };
        let translation = translate(text, &table).map_err(|e| ItemError::Language(format!("{e}. Switch the game to English to price it.")))?;
        let item = parse_item(&translation.text, game, data).map_err(ItemError::Parse)?;
        self.locale.note = Some(note(language, &translation.left_out));
        Ok(item)
    }

    /// Takes the language's table from disk, so that the first item of a session is read at once.
    /// One past its week serves while a newer one is downloaded.
    fn saved_locale(&mut self, game: Game, language: Language) {
        let Some(saved) = LocaleClient::new(game, &self.net_config()).ok().and_then(|c| c.saved_table(&self.cache, language)) else { return };
        self.locale.tables.insert((game, language), Arc::new(saved.table));
        if saved.stale {
            self.ask_for_locale(game, language);
        }
    }

    /// Starts downloading a language's table unless that is under way or failed a moment ago, and
    /// says so.
    fn ask_for_locale(&mut self, game: Game, language: Language) -> String {
        let key = (game, language);
        let label = language.label();
        if let Some((e, at)) = self.locale.failed.get(&key)
            && at.elapsed() < RETRY
        {
            return format!("The game's {label} names and modifier texts could not be downloaded ({e}). Sextant tries again in a minute.");
        }
        if self.locale.loading.insert(key) {
            let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
            spawn("locale", move || {
                let result = LocaleClient::new(game, &cfg).and_then(|c| c.table(&cache, language)).map(|t| Arc::new(t.table)).map_err(|e| e.to_string());
                bus.post(Msg::Done(Done::Locale { game, language, result }));
            });
        }
        format!("Downloading the game's {label} names and modifier texts to read this item (once; they are kept for a week). Try again in a moment.")
    }

    pub(super) fn on_locale(&mut self, game: Game, language: Language, result: Result<Arc<LocaleTable>, String>) {
        let key = (game, language);
        self.locale.loading.remove(&key);
        match result {
            Ok(table) => {
                self.locale.failed.remove(&key);
                self.locale.tables.insert(key, table);
            }
            Err(e) => {
                self.locale.failed.insert(key, (e, Instant::now()));
            }
        }
    }
}

/// What the panel says about an item read from another language: which, and the lines left out.
fn note(language: Language, left_out: &[String]) -> String {
    let label = language.label();
    match left_out.len() {
        0 => format!("Read from {label} item text."),
        n => {
            let shown = left_out.iter().take(2).map(|l| format!("“{l}”")).collect::<Vec<_>>().join(", ");
            let (s, end) = (if n == 1 { "" } else { "s" }, if n > 2 { ", …" } else { "." });
            format!("Read from {label} item text. Left out {n} line{s} nothing is priced by: {shown}{end}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_note_names_the_language_and_the_lines_left_out() {
        assert_eq!(note(Language::Korean, &[]), "Read from Korean item text.");
        let lines: Vec<String> = ["무기 범위: 1.3 미터", "a", "b"].map(String::from).into();
        assert_eq!(note(Language::German, &lines[..1]), "Read from German item text. Left out 1 line nothing is priced by: “무기 범위: 1.3 미터”.");
        assert_eq!(note(Language::German, &lines), "Read from German item text. Left out 3 lines nothing is priced by: “무기 범위: 1.3 미터”, “a”, …");
    }
}
