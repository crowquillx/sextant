//! Items copied from a game client in another language: their text is put into English before it
//! is read, with the game's names and modifier texts in that language, downloaded once.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sextant_core::locale::{Language, LocaleTable, detect, translate};
use sextant_core::{Game, GameData, ParsedItem, parse_item};
use sextant_net::DataCache;
use sextant_net::locale::LocaleClient;

use super::price::{Done, spawn};
use super::{Engine, Msg};
use crate::ui::model::Tone;
use crate::ui::panel::Tab;

/// How long a failed download waits before the next item asks for it again.
const RETRY: Duration = Duration::from_secs(60);

/// The tables of the languages items were copied in.
#[derive(Default)]
pub struct LocaleState {
    tables: HashMap<(Game, Language), Arc<LocaleTable>>,
    loading: HashSet<(Game, Language)>,
    failed: HashMap<(Game, Language), (String, Instant)>,
    /// The item the panel is waiting to show until its language's table is there.
    waiting: Option<Waiting>,
    /// What the panel says about the item read last, when it was not in English.
    pub(super) note: Option<String>,
}

impl LocaleState {
    /// The player turned to something else: no item is put in front of it.
    pub(super) fn forget_waiting(&mut self) {
        self.waiting = None;
    }
}

/// How long an item waits for its language's table: later, the player has moved on.
const WAIT: Duration = Duration::from_secs(60);

/// A check of an item in a language whose table is on its way.
struct Waiting {
    /// The panel's notice that says so; another notice or item ends the wait.
    generation: u64,
    key: (Game, Language),
    text: String,
    tab: Tab,
    since: Instant,
}

impl Waiting {
    /// Whether the item is still to be shown now that the table `key` came: the panel shows
    /// nothing newer (`generation`), is open and still that game's.
    fn wanted(&self, key: (Game, Language), generation: u64, active: Game, shown: bool, now: Instant) -> bool {
        self.key == key && self.generation == generation && key.0 == active && shown && now.saturating_duration_since(self.since) < WAIT
    }
}

/// Brings a language's table: the copy on disk first, however old, then a newer one when it is
/// past its week. When that fails, the old one is all there is.
fn find_table(client: &LocaleClient, cache: &DataCache, language: Language, post: impl Fn(Result<LocaleTable, String>)) {
    let Some(saved) = client.saved_table(cache, language) else {
        return post(client.table(cache, language).map(|t| t.table).map_err(|e| e.to_string()));
    };
    post(Ok(saved.table));
    if saved.stale
        && let Ok(new) = client.renew(cache, language)
    {
        post(Ok(new.table));
    }
}

/// Why copied text gave no item.
pub(super) enum ItemError {
    /// It is no item, or not one the parser can read.
    Parse(sextant_core::item::ParseError),
    /// It is in another language and cannot be read, said in a sentence.
    Language(String),
    /// It is in a language whose table is on its way, said in a sentence.
    Coming(Language, String),
}

impl Engine {
    /// Reads copied item text, put into English first when it is in another language.
    pub(super) fn read_item(&mut self, text: &str, game: Game, data: &GameData) -> Result<ParsedItem, ItemError> {
        self.locale.note = None;
        let Some(language) = detect(text) else {
            return parse_item(text, game, data).map_err(ItemError::Parse);
        };
        let key = (game, language);
        let Some(table) = self.locale.tables.get(&key).cloned() else {
            return Err(self.ask_for_locale(game, language));
        };
        let translation = translate(text, &table).map_err(|e| ItemError::Language(format!("{e}. Switch the game to English to price it.")))?;
        let item = parse_item(&translation.text, game, data).map_err(ItemError::Parse)?;
        self.locale.note = Some(note(language, &translation.left_out));
        Ok(item)
    }

    /// Starts loading a language's table unless that is under way or failed a moment ago, and
    /// says so.
    fn ask_for_locale(&mut self, game: Game, language: Language) -> ItemError {
        let key = (game, language);
        let label = language.label();
        if let Some((e, at)) = self.locale.failed.get(&key)
            && at.elapsed() < RETRY
        {
            return ItemError::Language(format!("The game's {label} names and modifier texts could not be downloaded ({e}). Sextant tries again in a minute."));
        }
        if self.locale.loading.insert(key) {
            let (cfg, cache, bus) = (self.net_config(), self.cache.clone(), self.bus.clone());
            spawn("locale", move || {
                let post = |result: Result<LocaleTable, String>| bus.post(Msg::Done(Done::Locale { game, language, result: result.map(Arc::new) }));
                match LocaleClient::new(game, &cfg) {
                    Ok(client) => find_table(&client, &cache, language, post),
                    Err(e) => post(Err(e.to_string())),
                }
            });
        }
        ItemError::Coming(language, format!("Loading the game's {label} names and modifier texts to read this item (downloaded once and kept for a week)."))
    }

    /// Says in the panel that the item `text` is shown as soon as its language's table is there.
    pub(super) fn wait_for_locale(&mut self, game: Game, language: Language, why: &str, text: String, tab: Tab) {
        self.notice(format!("{why} It is shown as soon as they are there."), Tone::Neutral);
        self.locale.waiting = Some(Waiting { generation: self.generation, key: (game, language), text, tab, since: Instant::now() });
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
        let (generation, active, shown) = (self.generation, self.active, self.ui.panel_shown());
        if let Some(w) = self.locale.waiting.take_if(|w| w.key == key)
            && w.wanted(key, generation, active, shown, Instant::now())
        {
            self.check_as(w.text, w.tab);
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

    /// The documents of Korean Path of Exile 1, or no network; counts what it is asked.
    struct Site(bool, std::sync::atomic::AtomicUsize);

    impl sextant_net::Transport for Site {
        fn execute(&self, req: &sextant_net::HttpRequest) -> Result<sextant_net::HttpResponse, sextant_net::NetError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self.0 {
                return Err(sextant_net::NetError::Offline("no route".into()));
            }
            let name = req.url.rsplit('/').next().unwrap().trim_end_matches(".min.json");
            let part = if name == "item_classes" { "" } else if req.url.contains("/Korean/") { "_ko" } else { "_en" };
            let path = format!("{}/../../testdata/locale/poe1_{name}{part}.json", env!("CARGO_MANIFEST_DIR"));
            Ok(sextant_net::HttpResponse { status: 200, headers: Vec::new(), body: std::fs::read_to_string(path).unwrap() })
        }
    }

    #[test]
    fn a_table_on_disk_is_used_before_the_network_answers() {
        let dir = std::env::temp_dir().join(format!("sextant-kept-locale-{}", std::process::id()));
        let cache = DataCache::new(&dir);
        // What a load posts: the requests made by then, and whether it is a table.
        let load = |up: bool, max_age: Duration| {
            let site = Arc::new(Site(up, Default::default()));
            let client = LocaleClient::with_transport(Game::Poe1, site.clone(), "").with_max_age(max_age);
            let posted = std::cell::RefCell::new(Vec::new());
            find_table(&client, &cache, Language::Korean, |r| posted.borrow_mut().push((site.1.load(std::sync::atomic::Ordering::SeqCst), r.is_ok())));
            (posted.into_inner(), site.1.load(std::sync::atomic::Ordering::SeqCst))
        };
        let week = Duration::from_secs(7 * 86_400);
        assert_eq!(load(false, week), (vec![(1, false)], 1), "nothing on disk and no network");
        assert_eq!(load(true, week), (vec![(7, true)], 7));
        assert_eq!(load(true, week), (vec![(0, true)], 0), "a fresh copy costs no request");
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(load(true, Duration::ZERO), (vec![(0, true), (7, true)], 7));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(load(false, Duration::ZERO), (vec![(0, true)], 1), "the old one serves on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_item_waits_for_its_table_only_while_the_panel_says_so() {
        let (key, now) = ((Game::Poe1, Language::Korean), Instant::now());
        let w = Waiting { generation: 7, key, text: String::new(), tab: Tab::Price, since: now };
        assert!(w.wanted(key, 7, Game::Poe1, true, now + Duration::from_secs(10)));
        assert!(!w.wanted((Game::Poe1, Language::German), 7, Game::Poe1, true, now));
        assert!(!w.wanted(key, 8, Game::Poe1, true, now), "another item or notice came since");
        assert!(!w.wanted(key, 7, Game::Poe2, true, now), "the other game is played now");
        assert!(!w.wanted(key, 7, Game::Poe1, false, now), "a closed panel does not open again");
        assert!(!w.wanted(key, 7, Game::Poe1, true, now + WAIT));
    }
}
