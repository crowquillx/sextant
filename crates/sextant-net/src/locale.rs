//! The names and modifier texts of a game in another language, for reading items copied from a
//! client in that language (`sextant_core::locale`).
//!
//! Sources, verified in December 2026, downloaded once a language is first needed:
//!
//! * Path of Exile 1: RePoE's exports of the game files, `https://repoe-fork.github.io/` in English
//!   and `https://repoe-fork.github.io/{German,French,...}/` in the language:
//!   `{base_items,uniques,stat_translations}.min.json` (3.2, 0.4 and 3–4.5 MB each; a tenth of that on
//!   the wire), and `item_classes.min.json` in English. 7 documents.
//! * Path of Exile 2: RePoE's `poe2/{base_items,item_classes}.min.json` in English, and Exiled
//!   Exchange 2's `renderer/public/data/{en,de,...}/{items,stats}.ndjson` (1.8 and 1.1 MB each),
//!   which it makes from the game files: RePoE's PoE 2 export has had no texts since 1.0. 5 documents.
//!
//! The tooling of both is MIT licensed; the texts are game data owned by Grinding Gear Games, to be
//! used within their terms of use. They are not bundled with Sextant. What is kept is the reduced
//! table (`{poe1|poe2}_locale_{code}`, 0.8–3.7 MB, 7 days by default); the documents themselves are
//! dropped as soon as they are read, one pair at a time. Item text is never sent anywhere.

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport};
use crate::repoe::REPOE_ORIGIN;
use crate::trade::{ClientConfig, http_error};
use sextant_core::game::Game;
use sextant_core::locale::{Language, LocaleError, LocaleTable, LocaleTableBuilder};
use std::sync::Arc;
use std::time::Duration;

/// Where Exiled Exchange 2 publishes the data it makes from the game files.
pub const EE2_ORIGIN: &str = "https://raw.githubusercontent.com/Kvan7/Exiled-Exchange-2/master/renderer/public/data";

/// Default maximum age of a cached table: the game's texts change with its patches.
pub const DEFAULT_LOCALE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Shortest whole-request timeout used for these multi-megabyte documents.
const MIN_TIMEOUT: Duration = Duration::from_secs(90);

impl From<LocaleError> for NetError {
    fn from(e: LocaleError) -> Self {
        NetError::Decode(e.to_string())
    }
}

/// A table with its cache status.
#[derive(Debug)]
pub struct CachedLocaleTable {
    pub table: LocaleTable,
    /// Age of the cached copy (zero when freshly built).
    pub age: Duration,
    /// `true` when the copy is past its age and was returned because building a new one failed.
    pub stale: bool,
}

/// Client for the documents of one game's tables.
#[derive(Clone)]
pub struct LocaleClient {
    game: Game,
    transport: Arc<dyn Transport>,
    user_agent: String,
    repoe_url: String,
    ee2_url: String,
    max_age: Duration,
}

impl LocaleClient {
    /// Client on the real network. Uses only `cfg.user_agent`, `cfg.proxy` and `cfg.timeout`
    /// (raised to 90 s); no cookie is ever sent.
    pub fn new(game: Game, cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout.max(MIN_TIMEOUT))?);
        Ok(Self::with_transport(game, transport, &cfg.user_agent))
    }

    /// Client on a custom transport.
    pub fn with_transport(game: Game, transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { game, transport, user_agent: user_agent.to_string(), repoe_url: REPOE_ORIGIN.to_string(), ee2_url: EE2_ORIGIN.to_string(), max_age: DEFAULT_LOCALE_MAX_AGE }
    }

    /// Same client against other origins (tests, mirrors).
    pub fn with_base_urls(mut self, repoe: &str, ee2: &str) -> Self {
        self.repoe_url = repoe.trim_end_matches('/').to_string();
        self.ee2_url = ee2.trim_end_matches('/').to_string();
        self
    }

    /// Same client with another maximum age for the cached table.
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    /// Cache key of a language's table.
    pub fn table_key(&self, language: Language) -> String {
        format!("{}_locale_{}", self.game.short(), language.code())
    }

    /// The documents a language's table is made from, as absolute URLs, in download order.
    pub fn urls(&self, language: Language) -> Vec<String> {
        let (r, e) = (&self.repoe_url, &self.ee2_url);
        let code = language.code();
        match self.game {
            Game::Poe1 => {
                let dir = language.repoe_dir().replace(' ', "%20");
                vec![
                    format!("{r}/item_classes.min.json"),
                    format!("{r}/base_items.min.json"),
                    format!("{r}/{dir}/base_items.min.json"),
                    format!("{r}/uniques.min.json"),
                    format!("{r}/{dir}/uniques.min.json"),
                    format!("{r}/stat_translations.min.json"),
                    format!("{r}/{dir}/stat_translations.min.json"),
                ]
            }
            Game::Poe2 => vec![
                format!("{r}/poe2/item_classes.min.json"),
                format!("{r}/poe2/base_items.min.json"),
                format!("{e}/{code}/items.ndjson"),
                format!("{e}/en/stats.ndjson"),
                format!("{e}/{code}/stats.ndjson"),
            ],
        }
    }

    fn fetch(&self, url: &str) -> Result<String, NetError> {
        let req = HttpRequest::get(url.to_string()).header("User-Agent", self.user_agent.clone());
        let resp = self.transport.execute(&req)?;
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        Ok(resp.body)
    }

    /// Downloads a language's documents and reduces them to a table. Nothing is stored.
    pub fn build(&self, language: Language) -> Result<LocaleTable, NetError> {
        let urls = self.urls(language);
        let mut b = LocaleTableBuilder::new(self.game, language);
        let named = |url: &str, e: LocaleError| NetError::Decode(format!("{url}: {e}"));
        let some = |url: &str, n: usize| if n == 0 { Err(NetError::Decode(format!("{url}: nothing in it"))) } else { Ok(()) };
        match self.game {
            Game::Poe1 => {
                let classes = self.fetch(&urls[0])?;
                let en_bases = self.fetch(&urls[1])?;
                some(&urls[1], b.add_classes(&classes, &en_bases).map_err(|e| named(&urls[1], e))?)?;
                drop(classes);
                let bases = self.fetch(&urls[2])?;
                some(&urls[2], b.add_repoe_bases(&en_bases, &bases).map_err(|e| named(&urls[2], e))?)?;
                drop((en_bases, bases));
                let (en, local) = (self.fetch(&urls[3])?, self.fetch(&urls[4])?);
                some(&urls[4], b.add_repoe_uniques(&en, &local).map_err(|e| named(&urls[4], e))?)?;
                drop((en, local));
                let (en, local) = (self.fetch(&urls[5])?, self.fetch(&urls[6])?);
                some(&urls[6], b.add_repoe_stats(&en, &local).map_err(|e| named(&urls[6], e))?)?;
            }
            Game::Poe2 => {
                let (classes, bases) = (self.fetch(&urls[0])?, self.fetch(&urls[1])?);
                some(&urls[1], b.add_classes(&classes, &bases).map_err(|e| named(&urls[1], e))?)?;
                drop((classes, bases));
                let items = self.fetch(&urls[2])?;
                some(&urls[2], b.add_ee2_items(&items).map_err(|e| named(&urls[2], e))?)?;
                drop(items);
                let (en, local) = (self.fetch(&urls[3])?, self.fetch(&urls[4])?);
                some(&urls[4], b.add_ee2_stats(&en, &local).map_err(|e| named(&urls[4], e))?)?;
            }
        }
        Ok(b.finish()?)
    }

    /// The table on disk, whatever its age, to go by while [`LocaleClient::renew`] makes a newer
    /// one. `None` when there is none, or none in today's form.
    pub fn saved_table(&self, cache: &DataCache, language: Language) -> Option<CachedLocaleTable> {
        let c = cache.clone().with_max_age(self.max_age).read(&self.table_key(language))?;
        let table = LocaleTable::from_json(&c.body).ok().filter(|t| t.game() == self.game && t.language() == language && !t.is_outdated())?;
        Some(CachedLocaleTable { table, age: c.age, stale: c.stale })
    }

    /// Builds a language's table from today's documents and stores it.
    pub fn renew(&self, cache: &DataCache, language: Language) -> Result<CachedLocaleTable, NetError> {
        let table = self.build(language)?;
        // A failed write must not hide a successful build.
        let _ = cache.write(&self.table_key(language), &table.to_json());
        Ok(CachedLocaleTable { table, age: Duration::ZERO, stale: false })
    }

    /// A language's table: from the cache when it is fresh, otherwise built and stored. When building
    /// fails and an old table exists, the old one is returned with `stale = true`.
    pub fn table(&self, cache: &DataCache, language: Language) -> Result<CachedLocaleTable, NetError> {
        let cache = cache.clone().with_max_age(self.max_age);
        let key = self.table_key(language);
        let existing = cache
            .read(&key)
            .and_then(|c| LocaleTable::from_json(&c.body).ok().filter(|t| t.game() == self.game && t.language() == language).map(|t| (c.stale || t.is_outdated(), t, c.age)));
        let existing = match existing {
            Some((false, table, age)) => return Ok(CachedLocaleTable { table, age, stale: false }),
            other => other,
        };
        match self.renew(&cache, language) {
            Ok(new) => Ok(new),
            Err(e) => match existing {
                Some((_, table, age)) => Ok(CachedLocaleTable { table, age, stale: true }),
                None => Err(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../testdata/locale/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn client(game: Game) -> (LocaleClient, Arc<MockTransport>) {
        let mock = Arc::new(MockTransport::default());
        (LocaleClient::with_transport(game, mock.clone(), "test-agent"), mock)
    }

    fn cache() -> (tempfile::TempDir, DataCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        (dir, cache)
    }

    #[test]
    fn documents_are_asked_for_by_game_and_language() {
        let (c, _) = client(Game::Poe1);
        let urls = c.urls(Language::TraditionalChinese);
        assert_eq!(urls[2], "https://repoe-fork.github.io/Traditional%20Chinese/base_items.min.json");
        assert_eq!(urls.len(), 7);
        let (c, _) = client(Game::Poe2);
        assert_eq!(
            c.urls(Language::German),
            [
                "https://repoe-fork.github.io/poe2/item_classes.min.json",
                "https://repoe-fork.github.io/poe2/base_items.min.json",
                "https://raw.githubusercontent.com/Kvan7/Exiled-Exchange-2/master/renderer/public/data/de/items.ndjson",
                "https://raw.githubusercontent.com/Kvan7/Exiled-Exchange-2/master/renderer/public/data/en/stats.ndjson",
                "https://raw.githubusercontent.com/Kvan7/Exiled-Exchange-2/master/renderer/public/data/de/stats.ndjson",
            ]
        );
        assert_eq!(c.table_key(Language::TraditionalChinese), "poe2_locale_cmn-Hant");
    }

    fn push_poe1(mock: &MockTransport) {
        for name in ["poe1_item_classes.json", "poe1_base_items_en.json", "poe1_base_items_ko.json", "poe1_uniques_en.json", "poe1_uniques_ko.json", "poe1_stat_translations_en.json", "poe1_stat_translations_ko.json"] {
            mock.push(200, &[], &fixture(name));
        }
    }

    #[test]
    fn a_table_is_built_once_and_then_read_from_the_cache() {
        let (c, mock) = client(Game::Poe1);
        let (_dir, cache) = cache();
        push_poe1(&mock);
        let first = c.table(&cache, Language::Korean).unwrap();
        assert!(!first.stale && first.age == Duration::ZERO);
        assert_eq!(mock.sent().len(), 7);
        assert!(mock.sent().iter().all(|r| r.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie"))));
        let second = c.table(&cache, Language::Korean).unwrap();
        assert_eq!(mock.sent().len(), 7, "no request for a fresh copy");
        assert_eq!(second.table.stat_count(), first.table.stat_count());
        assert_eq!(second.table.language(), Language::Korean);
    }

    #[test]
    fn a_failed_download_keeps_an_old_table() {
        let (c, mock) = client(Game::Poe1);
        let (_dir, cache) = cache();
        mock.push(503, &[], "");
        assert!(c.table(&cache, Language::Korean).is_err());
        push_poe1(&mock);
        c.table(&cache, Language::Korean).unwrap();
        let old = c.clone().with_max_age(Duration::ZERO);
        mock.push(503, &[], "");
        let kept = old.table(&cache, Language::Korean).unwrap();
        assert!(kept.stale);
    }

    #[test]
    fn a_table_on_disk_is_there_without_a_request() {
        let (c, mock) = client(Game::Poe1);
        let (_dir, cache) = cache();
        assert!(c.saved_table(&cache, Language::Korean).is_none());
        push_poe1(&mock);
        let built = c.renew(&cache, Language::Korean).unwrap();
        assert!(c.saved_table(&cache, Language::Korean).is_some_and(|t| !t.stale));
        std::thread::sleep(Duration::from_millis(20));
        let old = c.clone().with_max_age(Duration::ZERO).saved_table(&cache, Language::Korean).unwrap();
        assert!(old.stale && old.table.stat_count() == built.table.stat_count());
        assert!(c.saved_table(&cache, Language::German).is_none());
        // One cut short, or in another version's form, is no table.
        let (key, text) = (c.table_key(Language::Korean), built.table.to_json());
        for bad in [text[..text.len() / 2].to_owned(), text.replacen("\"format\":1", "\"format\":0", 1)] {
            assert_ne!(bad, text);
            cache.write(&key, &bad).unwrap();
            assert!(c.saved_table(&cache, Language::Korean).is_none());
        }
        assert_eq!(mock.sent().len(), 7);
    }

    #[test]
    fn an_empty_document_is_an_error() {
        let (c, mock) = client(Game::Poe2);
        mock.push(200, &[], &fixture("poe2_item_classes.json"));
        mock.push(200, &[], "{}");
        let err = c.build(Language::German).unwrap_err();
        assert!(err.to_string().contains("base_items.min.json"), "{err}");
    }
}
