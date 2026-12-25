//! RePoE game data exports, reduced to the modifier reference of `sextant_core::modref`.
//!
//! Source: the `repoe-fork` exports published on GitHub Pages, verified in December 2026:
//!
//! * PoE1: `https://repoe-fork.github.io/{base_items,mods,stat_translations}.min.json`
//!   (3.1 MB, 23.4 MB and 4.5 MB; 0.2 MB, 1.6 MB and 0.5 MB gzipped on the wire), and for its
//!   crafting `{crafting_bench_options,essences,fossils}.min.json` (0.6 MB together)
//! * PoE2: `https://repoe-fork.github.io/poe2/{base_items,mods}.min.json` (3.1 MB and
//!   9.2 MB; 0.2 MB and 0.7 MB on the wire). Its translation files
//!   (`poe2/stat_translations/*.min.json`) have held no text since version 1.0, so they are not
//!   asked for: the few modifiers without a text are shown by the names of their stats
//! * the version of the game they were made from: `version.txt` and `poe2/version.txt`
//!
//! The export tooling is MIT licensed (RePoE, © 2016 brather1ng); the exported files are
//! game data owned by Grinding Gear Games, to be used within their terms of use. These
//! documents are not bundled with Sextant: they are downloaded on the user's machine.
//! (The small crafting tables in `sextant_core::craft` are; see `NOTICE.md`.)
//!
//! The documents are large and change only with game patches, so the reduced table is
//! what gets cached (`{poe1|poe2}_modref`, 7 days by default, about a tenth of the raw
//! size), and the version is asked for once a day to learn of a patch sooner than that
//! ([`RepoeClient::update`]). Raw documents pass through the cache only while a table is being
//! built, so an interrupted build does not download them again; they are removed once it succeeds.
//! One document is held in memory at a time. The translation file is fetched only when
//! some kept modifier has no text rendered by RePoE.

use crate::cache::DataCache;
use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport};
use crate::trade::{ClientConfig, http_error};
use sextant_core::game::Game;
use sextant_core::modref::{ModRefError, ModTable, ModTableBuilder};
use std::sync::Arc;
use std::time::Duration;

/// Origin of the RePoE exports.
pub const REPOE_ORIGIN: &str = "https://repoe-fork.github.io";

/// Default maximum age of the cached modifier table.
pub const DEFAULT_REPOE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long the version the site states is believed, and half a set of documents kept.
pub const VERSION_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Shortest whole-request timeout used for these multi-megabyte documents.
const MIN_TIMEOUT: Duration = Duration::from_secs(90);

impl From<ModRefError> for NetError {
    fn from(e: ModRefError) -> Self {
        NetError::Decode(e.to_string())
    }
}

/// Paths, relative to [`REPOE_ORIGIN`], of the documents one game's table is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoeFiles {
    /// Base item types.
    pub base_items: &'static str,
    /// Crafting bench, essences and fossils, in this order; none for PoE2.
    pub recipes: Option<[&'static str; 3]>,
    /// Modifiers.
    pub mods: &'static str,
    /// Stat translation documents, most general first.
    pub translations: &'static [&'static str],
    /// The version of the game they were all made from, as plain text.
    pub version: &'static str,
}

impl RepoeFiles {
    /// Documents of a game.
    pub fn for_game(game: Game) -> Self {
        match game {
            Game::Poe1 => Self {
                base_items: "base_items.min.json",
                recipes: Some(["crafting_bench_options.min.json", "essences.min.json", "fossils.min.json"]),
                mods: "mods.min.json",
                translations: &["stat_translations.min.json"],
                version: "version.txt",
            },
            Game::Poe2 => Self {
                base_items: "poe2/base_items.min.json",
                recipes: None,
                mods: "poe2/mods.min.json",
                translations: &[],
                version: "poe2/version.txt",
            },
        }
    }

    /// Every document the table is built from, in download order.
    pub fn all(&self) -> Vec<&'static str> {
        std::iter::once(self.base_items).chain(self.recipes.into_iter().flatten()).chain([self.mods]).chain(self.translations.iter().copied()).collect()
    }
}

/// A modifier table with its cache status.
#[derive(Clone, Debug, PartialEq)]
pub struct CachedModTable {
    /// The table.
    pub table: ModTable,
    /// Age of the cached copy (zero when freshly built).
    pub age: Duration,
    /// `true` when the copy is older than the maximum age or in an older form, and was returned
    /// because rebuilding failed (offline, server error).
    pub stale: bool,
    /// `true` when served from disk without a network request.
    pub from_cache: bool,
}

/// Serialises a table into the compact form stored in the cache.
pub fn to_compact_json(table: &ModTable) -> String {
    table.to_compact_json()
}

/// Restores a table from its compact form; [`NetError::Decode`] when the text is not one
/// or was written by an unknown version of the format.
pub fn from_compact_json(json: &str) -> Result<ModTable, NetError> {
    Ok(ModTable::from_compact_json(json)?)
}

/// Client for the RePoE exports of one game.
#[derive(Clone)]
pub struct RepoeClient {
    game: Game,
    transport: Arc<dyn Transport>,
    user_agent: String,
    base_url: String,
    max_age: Duration,
}

impl RepoeClient {
    /// Client on the real network. Uses only `cfg.user_agent`, `cfg.proxy` and
    /// `cfg.timeout` (raised to 90 s: the documents are large); no cookie is ever sent.
    pub fn new(game: Game, cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout.max(MIN_TIMEOUT))?);
        Ok(Self::with_transport(game, transport, &cfg.user_agent))
    }

    /// Client on a custom transport.
    pub fn with_transport(game: Game, transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { game, transport, user_agent: user_agent.to_string(), base_url: REPOE_ORIGIN.to_string(), max_age: DEFAULT_REPOE_MAX_AGE }
    }

    /// Same client against another origin (tests, mirrors).
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_string();
        self
    }

    /// Same client with another maximum age for the cached table.
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    /// Game served by this client.
    pub fn game(&self) -> Game {
        self.game
    }

    /// Absolute URL of a document path.
    pub fn url(&self, path: &str) -> String {
        format!("{}/{}", self.base_url, path.trim_start_matches('/'))
    }

    /// Cache key of the reduced table.
    pub fn table_key(&self) -> String {
        format!("{}_modref", self.game.short())
    }

    fn raw_key(&self, path: &str) -> String {
        format!("{}_repoe_{}", self.game.short(), path.rsplit('/').next().unwrap_or(path).trim_end_matches(".min.json").trim_end_matches(".txt"))
    }

    /// The version of the game the site's documents are made from (`3.30.0.6`), asked for at most
    /// once a day. `None` when the site does not say.
    fn game_version(&self, cache: &DataCache) -> Option<String> {
        let path = RepoeFiles::for_game(self.game).version;
        let fetch = || {
            let body = self.fetch_raw(path)?;
            let version = body.trim();
            let fits = version.contains('.') && version.len() < 40 && version.chars().all(|c| c.is_ascii_digit() || c == '.');
            if fits { Ok(version.to_owned()) } else { Err(NetError::Decode(format!("{}: not a version", self.url(path)))) }
        };
        cache.clone().with_max_age(VERSION_MAX_AGE.min(self.max_age)).get_or_fetch(&self.raw_key(path), fetch).ok().map(|c| c.body)
    }

    /// Downloads one document, without any caching.
    pub fn fetch_raw(&self, path: &str) -> Result<String, NetError> {
        let req = HttpRequest::get(self.url(path)).header("User-Agent", self.user_agent.clone()).header("Accept", "application/json");
        let resp = self.transport.execute(&req)?;
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        Ok(resp.body)
    }

    /// Downloads the game's documents (through `cache`, so a retry after a failure does
    /// not download what already arrived) and reduces them to a table. The table itself
    /// is not stored: see [`RepoeClient::mod_table`].
    pub fn build_table(&self, cache: &DataCache) -> Result<ModTable, NetError> {
        let files = RepoeFiles::for_game(self.game);
        let raw = cache.clone().with_max_age(VERSION_MAX_AGE.min(self.max_age));
        let get = |path: &str| raw.get_or_fetch(&self.raw_key(path), || self.fetch_raw(path)).map(|c| c.body);
        let mut builder = ModTableBuilder::new(self.game);
        // A document that parses but holds nothing (`{}`, a renamed field) is as unusable as
        // one that does not parse: it must be downloaded again, not kept for days.
        let some = |what: &str, kept: usize| if kept == 0 { Err(ModRefError(format!("no {what} in it"))) } else { Ok(kept) };
        // Each document is dropped before the next one is fetched.
        self.reduce(&raw, files.base_items, get(files.base_items)?, |json| builder.add_base_items(json).and_then(|n| some("base items", n)))?;
        if let Some([bench, essences, fossils]) = files.recipes {
            self.reduce(&raw, bench, get(bench)?, |json| builder.add_bench(json).and_then(|n| some("bench crafts", n)))?;
            self.reduce(&raw, essences, get(essences)?, |json| builder.add_essences(json).and_then(|n| some("essences", n)))?;
            self.reduce(&raw, fossils, get(fossils)?, |json| builder.add_fossils(json).and_then(|n| some("fossils", n)))?;
        }
        self.reduce(&raw, files.mods, get(files.mods)?, |json| builder.add_mods(json).and_then(|n| some("modifiers", n)))?;
        if builder.needs_translations() {
            for path in files.translations {
                self.reduce(&raw, path, get(path)?, |json| builder.add_translations(json))?;
            }
        }
        Ok(builder.finish())
    }

    /// Feeds one document to the builder; a document that cannot be parsed is removed
    /// from the cache so the next attempt downloads it again.
    fn reduce(&self, raw: &DataCache, path: &str, body: String, add: impl FnOnce(&str) -> Result<usize, ModRefError>) -> Result<(), NetError> {
        match add(&body) {
            Ok(_) => Ok(()),
            Err(e) => {
                raw.invalidate(&self.raw_key(path));
                Err(NetError::Decode(format!("{}: {e}", self.url(path))))
            }
        }
    }

    /// The table on disk, whatever its age, to go by while [`RepoeClient::renew`] makes a newer
    /// one. `None` when there is none, or none in today's form.
    pub fn saved_table(&self, cache: &DataCache) -> Option<CachedModTable> {
        let c = cache.clone().with_max_age(self.max_age).read(&self.table_key())?;
        let table = from_compact_json(&c.body).ok().filter(|t| t.game() == self.game && !t.is_outdated())?;
        Some(CachedModTable { table, age: c.age, stale: c.stale, from_cache: true })
    }

    /// The game's modifier table: from the cached compact form when it is fresh,
    /// otherwise rebuilt from the RePoE documents and stored. When rebuilding fails and
    /// an old table exists, the old one is returned with `stale = true`.
    pub fn mod_table(&self, cache: &DataCache) -> Result<CachedModTable, NetError> {
        let cache = cache.clone().with_max_age(self.max_age);
        let key = self.table_key();
        // A copy in an older form is rebuilt too, but still serves while that fails.
        let existing = cache.read(&key).and_then(|c| from_compact_json(&c.body).ok().filter(|t| t.game() == self.game).map(|t| (c.stale || t.is_outdated(), t, c.age)));
        if let Some((false, table, age)) = existing {
            return Ok(CachedModTable { table, age, stale: false, from_cache: true });
        }
        match self.renew(&cache) {
            Ok(new) => Ok(new),
            Err(e) => match existing {
                Some((_, table, age)) => Ok(CachedModTable { table, age, stale: true, from_cache: true }),
                None => Err(e),
            },
        }
    }

    /// A new table in place of `table`, when the site's documents are by now from another version
    /// of the game: a patch came out since. Asks the site once a day; `None` when there is nothing
    /// new or it cannot be had.
    pub fn update(&self, cache: &DataCache, table: &ModTable) -> Option<CachedModTable> {
        let version = self.game_version(cache)?;
        if table.game_version() == Some(version.as_str()) {
            return None;
        }
        // What an interrupted build left behind is of the version before.
        self.forget_documents(cache);
        self.renew(cache).ok()
    }

    /// Builds the table from the site's documents and stores it.
    pub fn renew(&self, cache: &DataCache) -> Result<CachedModTable, NetError> {
        // Asked first: documents replaced in the meantime are noticed at the next look.
        let version = self.game_version(cache);
        let table = self.build_table(cache)?.of_version(version);
        // A failed write must not hide a successful build.
        if cache.write(&self.table_key(), &to_compact_json(&table)).is_ok() {
            self.forget_documents(cache);
        }
        Ok(CachedModTable { table, age: Duration::ZERO, stale: false, from_cache: false })
    }

    fn forget_documents(&self, cache: &DataCache) {
        for path in RepoeFiles::for_game(self.game).all() {
            cache.invalidate(&self.raw_key(path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;

    fn fixture(name: &str) -> String {
        let path = format!("{}/../../testdata/reference/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn client(game: Game) -> (RepoeClient, Arc<MockTransport>) {
        let mock = Arc::new(MockTransport::default());
        (RepoeClient::with_transport(game, mock.clone(), ""), mock)
    }

    /// Everything a table is built from, its version included.
    fn push_game(mock: &MockTransport, game: Game) {
        mock.push(200, &[], "3.30.0.6");
        push_documents(mock, game);
    }

    fn push_documents(mock: &MockTransport, game: Game) {
        let g = game.short();
        mock.push(200, &[], &fixture(&format!("{g}_base_items.json")));
        push_recipes(mock, game);
        mock.push(200, &[], &fixture(&format!("{g}_mods.json")));
    }

    fn push_recipes(mock: &MockTransport, game: Game) {
        for what in ["crafting_bench_options", "essences", "fossils"].iter().filter(|_| game == Game::Poe1) {
            mock.push(200, &[], &fixture(&format!("poe1_{what}.json")));
        }
    }

    #[test]
    fn downloads_reduces_and_caches_poe1() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        push_game(&mock, Game::Poe1);
        let first = client.mod_table(&cache).unwrap();
        assert!(!first.from_cache && !first.stale);
        let sent = mock.sent();
        // Every kept mod of the fixture has text from RePoE: no translation download.
        assert_eq!(
            sent.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
            [
                "https://repoe-fork.github.io/version.txt",
                "https://repoe-fork.github.io/base_items.min.json",
                "https://repoe-fork.github.io/crafting_bench_options.min.json",
                "https://repoe-fork.github.io/essences.min.json",
                "https://repoe-fork.github.io/fossils.min.json",
                "https://repoe-fork.github.io/mods.min.json",
            ]
        );
        for req in &sent {
            assert!(req.headers.contains(&("User-Agent".to_string(), DEFAULT_USER_AGENT.to_string())));
            assert!(!req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cookie")));
        }
        let mods = first.table.for_base("Vaal Regalia", Some(86), &[]).unwrap();
        assert!(mods.prefixes.iter().any(|f| f.mod_type == "IncreasedLife"));

        // Only the reduced table stays on disk, and it is what the next call reads.
        assert!(cache.read("poe1_modref").is_some());
        assert!(cache.read("poe1_repoe_base_items").is_none() && cache.read("poe1_repoe_mods").is_none());
        let compact = cache.read("poe1_modref").unwrap().body;
        assert!(compact.len() < fixture("poe1_mods.json").len());
        let second = client.mod_table(&cache).unwrap();
        assert!(second.from_cache && !second.stale);
        assert_eq!(second.table, first.table);
        assert_eq!(second.table.game_version(), Some("3.30.0.6"));
        assert_eq!(mock.sent().len(), 6);
        let recipes = first.table.recipes();
        assert!(!recipes.bench.is_empty() && !recipes.essences.is_empty() && !recipes.fossils.is_empty());
        assert_eq!(from_compact_json(&to_compact_json(&first.table)).unwrap(), first.table);
    }

    #[test]
    fn poe2_uses_its_own_paths() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe2);
        push_game(&mock, Game::Poe2);
        let got = client.mod_table(&cache).unwrap();
        assert_eq!(
            mock.sent().iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
            ["https://repoe-fork.github.io/poe2/version.txt", "https://repoe-fork.github.io/poe2/base_items.min.json", "https://repoe-fork.github.io/poe2/mods.min.json"]
        );
        assert_eq!(got.table.game(), Game::Poe2);
        let coverage = got.table.coverage();
        // The fixture holds a few modifiers without a text: no file has one for them.
        assert!(coverage.fallback > 0 && coverage.upstream + coverage.fallback == coverage.mods);
        assert!(got.table.for_base("Sapphire Ring", None, &[]).is_some());
        assert!(cache.read("poe2_modref").is_some());
        // A PoE1 client does not accept the PoE2 table.
        assert_eq!(client.table_key(), "poe2_modref");
    }

    #[test]
    fn interrupted_build_resumes_and_errors_propagate() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        mock.push(200, &[], "3.30.0.6");
        mock.push(200, &[], &fixture("poe1_base_items.json"));
        mock.push_err(NetError::Offline("down".into()));
        assert!(client.mod_table(&cache).unwrap_err().is_offline());
        assert!(cache.read("poe1_modref").is_none());
        // The document that arrived is kept for the retry.
        assert!(cache.read("poe1_repoe_base_items").is_some());
        push_recipes(&mock, Game::Poe1);
        mock.push(200, &[], &fixture("poe1_mods.json"));
        let got = client.mod_table(&cache).unwrap();
        assert!(!got.from_cache);
        assert_eq!(mock.sent().len(), 7);
        assert!(cache.read("poe1_repoe_base_items").is_none());
    }

    #[test]
    fn http_errors_and_bad_documents() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        mock.push(200, &[], "3.30.0.6");
        mock.push(404, &[], "<html>not found</html>");
        assert!(matches!(client.mod_table(&cache).unwrap_err(), NetError::Http { status: 404, .. }));
        // A 200 that is not the expected JSON is a decode error and is not left in the cache.
        mock.push(200, &[], "<html>maintenance</html>");
        let err = client.mod_table(&cache).unwrap_err();
        assert!(matches!(&err, NetError::Decode(m) if m.contains("base_items.min.json")), "{err}");
        assert!(cache.read("poe1_repoe_base_items").is_none());
        assert!(from_compact_json("{}").is_err());
    }

    #[test]
    fn empty_documents_are_downloaded_again_and_never_cached_as_a_table() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        mock.push(200, &[], "3.30.0.6");
        mock.push(200, &[], "{}");
        let err = client.mod_table(&cache).unwrap_err();
        assert!(matches!(&err, NetError::Decode(m) if m.contains("base_items.min.json") && m.contains("no base items")), "{err}");
        assert!(cache.read("poe1_repoe_base_items").is_none());
        mock.push(200, &[], &fixture("poe1_base_items.json"));
        push_recipes(&mock, Game::Poe1);
        mock.push(200, &[], "{}");
        let err = client.mod_table(&cache).unwrap_err();
        assert!(matches!(&err, NetError::Decode(m) if m.contains("mods.min.json") && m.contains("no modifiers")), "{err}");
        assert!(cache.read("poe1_repoe_mods").is_none());
        assert!(cache.read("poe1_repoe_base_items").is_some());
        assert!(cache.read("poe1_modref").is_none());
        // The next attempt downloads only the bad document.
        mock.push(200, &[], &fixture("poe1_mods.json"));
        assert!(!client.mod_table(&cache).unwrap().from_cache);
        assert_eq!(mock.sent().len(), 8);
    }

    /// A patch changes the documents long before the copy is a week old.
    #[test]
    fn a_patch_is_noticed_by_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        push_game(&mock, Game::Poe1);
        let table = client.mod_table(&cache).unwrap().table;
        let asked = |mock: &MockTransport| mock.sent().len();
        // Asked just now: not again today.
        let before = asked(&mock);
        assert!(client.update(&cache, &table).is_none());
        assert_eq!(asked(&mock), before);
        // Tomorrow, the same version: one small request and nothing else.
        let tomorrow = || cache.invalidate("poe1_repoe_version");
        tomorrow();
        mock.push(200, &[], "3.30.0.6\n");
        assert!(client.update(&cache, &table).is_none());
        assert_eq!(asked(&mock), before + 1);
        // The site does not answer, or not with a version.
        for (status, body) in [(404, "no"), (200, "<html>maintenance</html>")] {
            tomorrow();
            mock.push(status, &[], body);
            assert!(client.update(&cache, &table).is_none());
        }
        assert_eq!(asked(&mock), before + 3);
        // A patch, with half a set of the old documents still around.
        tomorrow();
        cache.write("poe1_repoe_base_items", "{}").unwrap();
        mock.push(200, &[], "3.30.1");
        push_documents(&mock, Game::Poe1);
        let new = client.update(&cache, &table).unwrap();
        assert!(!new.from_cache && new.table.game_version() == Some("3.30.1"));
        assert_eq!(client.mod_table(&cache).unwrap().table.game_version(), Some("3.30.1"));
        assert!(client.update(&cache, &new.table).is_none());
    }

    #[test]
    fn stale_table_is_served_when_offline_and_refreshed_when_possible() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        push_game(&mock, Game::Poe1);
        let fresh = client.mod_table(&cache).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let expiring = client.clone().with_max_age(Duration::ZERO);
        mock.push_err(NetError::Offline("down".into()));
        mock.push_err(NetError::Offline("down".into()));
        let stale = expiring.mod_table(&cache).unwrap();
        assert!(stale.stale && stale.from_cache);
        assert_eq!(stale.table, fresh.table);
        push_game(&mock, Game::Poe1);
        let rebuilt = expiring.mod_table(&cache).unwrap();
        assert!(!rebuilt.stale && !rebuilt.from_cache);
        // An unreadable cached copy is rebuilt, not an error.
        cache.write("poe1_modref", "{\"version\":0}").unwrap();
        push_documents(&mock, Game::Poe1);
        assert!(!client.mod_table(&cache).unwrap().from_cache);
    }

    #[test]
    fn a_table_on_disk_is_there_without_a_request() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        assert!(client.saved_table(&cache).is_none());
        push_game(&mock, Game::Poe1);
        let built = client.renew(&cache).unwrap();
        let sent = mock.sent().len();
        assert!(client.saved_table(&cache).is_some_and(|t| !t.stale));
        std::thread::sleep(Duration::from_millis(20));
        let old = client.clone().with_max_age(Duration::ZERO).saved_table(&cache).unwrap();
        assert!(old.stale && old.from_cache && old.table == built.table);
        // One cut short, or in the form of an older Sextant, has to be made anew first.
        let text = to_compact_json(&built.table);
        cache.write("poe1_modref", &text[..text.len() / 2]).unwrap();
        assert!(client.saved_table(&cache).is_none());
        let mut before: serde_json::Value = serde_json::from_str(&text).unwrap();
        before["version"] = 2.into();
        before.as_object_mut().unwrap().remove("recipes");
        cache.write("poe1_modref", &before.to_string()).unwrap();
        assert!(client.saved_table(&cache).is_none());
        assert_eq!(mock.sent().len(), sent);
    }

    #[test]
    fn a_table_of_the_version_before_serves_until_a_download_works() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let (client, mock) = client(Game::Poe1);
        push_game(&mock, Game::Poe1);
        let table = client.mod_table(&cache).unwrap().table;
        let mut old: serde_json::Value = serde_json::from_str(&to_compact_json(&table)).unwrap();
        old["version"] = 2.into();
        old.as_object_mut().unwrap().remove("recipes");
        cache.write("poe1_modref", &old.to_string()).unwrap();
        // One of the new documents is not to be had.
        mock.push(200, &[], &fixture("poe1_base_items.json"));
        mock.push(404, &[], "");
        let kept = client.mod_table(&cache).unwrap();
        assert!(kept.stale && kept.from_cache && kept.table.is_outdated());
        assert!(kept.table.for_base("Vaal Regalia", Some(86), &[]).is_some());
        push_recipes(&mock, Game::Poe1);
        mock.push(200, &[], &fixture("poe1_mods.json"));
        let new = client.mod_table(&cache).unwrap();
        assert!(!new.stale && !new.from_cache && new.table == table);
    }

    #[test]
    fn urls_and_file_lists() {
        let (client, _) = client(Game::Poe2);
        assert_eq!(client.game(), Game::Poe2);
        assert_eq!(client.url("/poe2/mods.min.json"), "https://repoe-fork.github.io/poe2/mods.min.json");
        let mirrored = client.clone().with_base_url("http://localhost:1/x/");
        assert_eq!(mirrored.url("mods.min.json"), "http://localhost:1/x/mods.min.json");
        assert_eq!(
            RepoeFiles::for_game(Game::Poe1).all(),
            ["base_items.min.json", "crafting_bench_options.min.json", "essences.min.json", "fossils.min.json", "mods.min.json", "stat_translations.min.json"]
        );
        assert_eq!(RepoeFiles::for_game(Game::Poe2).all(), ["poe2/base_items.min.json", "poe2/mods.min.json"]);
        assert_eq!(DEFAULT_REPOE_MAX_AGE, Duration::from_secs(604_800));
    }

    /// Live check against the real exports: `SEXTANT_LIVE=1 cargo test -p sextant-net repoe -- --ignored --nocapture`.
    #[test]
    #[ignore = "downloads about 3 MB from repoe-fork.github.io"]
    fn live_builds_both_tables() {
        if std::env::var("SEXTANT_LIVE").is_err() {
            return;
        }
        for game in Game::ALL {
            let dir = tempfile::tempdir().unwrap();
            let cache = DataCache::new(dir.path());
            let client = RepoeClient::new(game, &ClientConfig::default()).unwrap();
            let started = std::time::Instant::now();
            let got = client.mod_table(&cache).unwrap();
            let compact = cache.read(&client.table_key()).unwrap().body.len();
            println!(
                "{game:?} {:?}: {} bases, {} mods, coverage {:?}, compact {compact} bytes, built in {:?}",
                got.table.game_version(),
                got.table.bases().len(),
                got.table.mods().len(),
                got.table.coverage(),
                started.elapsed()
            );
            let again = client.mod_table(&cache).unwrap();
            assert!(again.from_cache);
            assert_eq!(again.table, got.table);
        }
    }
}
