//! Small on-disk cache for large, slowly changing documents.

use crate::error::NetError;
use crate::trade::{DataKind, TradeClient};
use sextant_core::GameData;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Default maximum age of the trade reference documents.
pub const DEFAULT_DATA_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Default maximum age of cached prices. Prices move far faster than the trade
/// reference documents, so they get their own, much shorter age: poe.ninja renews its PoE1
/// prices about every 15 minutes (PoE2: every hour).
pub const DEFAULT_PRICE_MAX_AGE: Duration = Duration::from_secs(15 * 60);

/// A document returned by [`DataCache`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    /// Document text.
    pub body: String,
    /// Age of the cached copy (zero when freshly downloaded).
    pub age: Duration,
    /// `true` when the copy is older than the maximum age but was returned
    /// because refreshing failed (offline, rate limited, server error).
    pub stale: bool,
    /// `true` when served from disk without a network request.
    pub from_cache: bool,
}

/// What [`DataCache::game_data`] ended with.
#[derive(Debug)]
pub struct LoadedData {
    /// The tables; `None` when the ones handed over as `saved` are still right.
    pub data: Option<Box<GameData>>,
    /// Whether a list is older than it should be because it could not be downloaded again.
    pub stale: bool,
    /// Whether a saved copy was handed over first.
    pub refreshed: bool,
}

/// Disk cache rooted at a caller-provided directory. One file per key.
#[derive(Clone, Debug)]
pub struct DataCache {
    dir: PathBuf,
    max_age: Duration,
}

impl DataCache {
    /// Cache in `dir` (created on first write) with the default 24 h maximum age.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), max_age: DEFAULT_DATA_MAX_AGE }
    }

    /// Cache for price data: same as [`DataCache::new`] but with [`DEFAULT_PRICE_MAX_AGE`]
    /// (15 minutes) instead of the 24 hours used for reference documents.
    pub fn for_prices(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), max_age: DEFAULT_PRICE_MAX_AGE }
    }

    /// Same directory, different maximum age.
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        self.max_age = max_age;
        self
    }

    /// Maximum age after which entries are refreshed.
    pub fn max_age(&self) -> Duration {
        self.max_age
    }

    /// File that backs `key`.
    pub fn path(&self, key: &str) -> PathBuf {
        let safe: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
            .collect();
        self.dir.join(format!("{safe}.json"))
    }

    /// Reads an entry regardless of its age.
    pub fn read(&self, key: &str) -> Option<Cached> {
        let path = self.path(key);
        let body = fs::read_to_string(&path).ok()?;
        // A file dated in the future (written while the clock was ahead) counts as old rather
        // than as written this instant; a few minutes of disagreement are let pass.
        let age = match fs::metadata(&path).and_then(|m| m.modified()) {
            Ok(t) => match SystemTime::now().duration_since(t) {
                Ok(age) => age,
                Err(e) if e.duration() > Duration::from_secs(300) => Duration::MAX,
                Err(_) => Duration::ZERO,
            },
            Err(_) => Duration::ZERO,
        };
        Some(Cached { body, age, stale: age > self.max_age, from_cache: true })
    }

    /// Stores an entry atomically (write to a temp file, then rename).
    pub fn write(&self, key: &str, body: &str) -> Result<(), NetError> {
        write_atomic(&self.path(key), body.as_bytes())
    }

    /// Replaces `from`, found near the start of an entry, with the equally long `to`, leaving
    /// the rest of the file alone. `false` when that is not possible; nothing has changed then.
    ///
    /// Not atomic like [`DataCache::write`]: only for a text that stays valid when cut anywhere
    /// between old and new, such as a number.
    pub(crate) fn patch_head(&self, key: &str, from: &str, to: &str) -> bool {
        let patch = || -> std::io::Result<bool> {
            let mut file = fs::File::options().read(true).write(true).open(self.path(key))?;
            let mut head = Vec::new();
            (&mut file).take(4096).read_to_end(&mut head)?;
            let Some(at) = head.windows(from.len()).position(|w| w == from.as_bytes()).filter(|_| from.len() == to.len()) else { return Ok(false) };
            file.seek(SeekFrom::Start(at as u64))?;
            file.write_all(to.as_bytes())?;
            Ok(true)
        };
        patch().unwrap_or(false)
    }

    /// Removes an entry.
    pub fn invalidate(&self, key: &str) {
        let _ = fs::remove_file(self.path(key));
    }

    /// Returns the cached entry when it is fresh; otherwise calls `fetch`, stores and
    /// returns its result. When `fetch` fails and an old copy exists, the old copy is
    /// returned with `stale = true` (stale-while-offline). What `fetch` returns is stored as
    /// it is: a caller that can tell a wrong document fails in `fetch`.
    pub fn get_or_fetch(&self, key: &str, fetch: impl FnOnce() -> Result<String, NetError>) -> Result<Cached, NetError> {
        let existing = self.read(key);
        if let Some(c) = &existing
            && !c.stale
        {
            return Ok(c.clone());
        }
        match fetch() {
            Ok(body) => {
                // A failed write must not hide a successful download.
                let _ = self.write(key, &body);
                Ok(Cached { body, age: Duration::ZERO, stale: false, from_cache: false })
            }
            Err(e) => match existing {
                Some(mut old) => {
                    old.stale = true;
                    Ok(old)
                }
                None => Err(e),
            },
        }
    }

    /// Cached download of one trade reference document (`poe1_stats`, `poe2_static`, …).
    ///
    /// An answer that is not the document ([`DataKind::check`]) counts as a failed refresh: it
    /// is not stored, an older copy is returned as stale, and the next call asks again.
    pub fn trade_data(&self, client: &TradeClient, kind: DataKind) -> Result<Cached, NetError> {
        let key = format!("{}_{}", client.game().short(), kind.as_str());
        // A stored copy that cannot be read is as good as none.
        if self.read(&key).is_some_and(|c| kind.check(&c.body).is_err()) {
            self.invalidate(&key);
        }
        self.get_or_fetch(&key, || {
            let body = client.data_raw(kind)?;
            kind.check(&body)?;
            Ok(body)
        })
    }

    /// The tables of one game, from its stat, item and currency lists.
    ///
    /// Without `saved_first` they are there once every list past its age is downloaded again.
    /// The site's limits and a slow connection make that seconds to a minute, so with it a
    /// complete copy on disk goes to `saved` before anything is asked of the site, however old
    /// it is. The lists are then brought up to date as always, and what comes back holds tables
    /// only when a list has changed.
    pub fn game_data(&self, client: &TradeClient, saved_first: bool, saved: impl FnOnce(Box<GameData>)) -> Result<LoadedData, NetError> {
        const LISTS: [DataKind; 3] = [DataKind::Stats, DataKind::Items, DataKind::Static];
        let parse = |lists: &[Cached]| GameData::from_json(client.game(), &lists[0].body, &lists[1].body, &lists[2].body).map(Box::new).map_err(|e| NetError::Decode(e.to_string()));
        let mut kept = None;
        if saved_first
            && let Some(lists) = LISTS.iter().map(|kind| self.saved_list(client, *kind)).collect::<Option<Vec<_>>>()
            && let Ok(data) = parse(&lists)
        {
            if lists.iter().all(|l| !l.stale) {
                return Ok(LoadedData { data: Some(data), stale: false, refreshed: false });
            }
            saved(data);
            kept = Some(lists);
        }
        let new = LISTS.iter().map(|kind| self.trade_data(client, *kind)).collect::<Result<Vec<_>, _>>();
        let Some(kept) = kept else {
            let lists = new?;
            return Ok(LoadedData { data: Some(parse(&lists)?), stale: lists.iter().any(|l| l.stale), refreshed: false });
        };
        // The copy handed over serves on when nothing better came, also when its files are gone.
        let Ok(lists) = new else { return Ok(LoadedData { data: None, stale: true, refreshed: true }) };
        let stale = lists.iter().any(|l| l.stale);
        if lists.iter().zip(&kept).all(|(new, old)| new.body == old.body) {
            return Ok(LoadedData { data: None, stale, refreshed: true });
        }
        Ok(match parse(&lists) {
            Ok(data) => LoadedData { data: Some(data), stale, refreshed: true },
            Err(_) => LoadedData { data: None, stale: true, refreshed: true },
        })
    }

    /// A trade document as it is on disk, whatever its age; `None` when it is not one.
    fn saved_list(&self, client: &TradeClient, kind: DataKind) -> Option<Cached> {
        self.read(&format!("{}_{}", client.game().short(), kind.as_str())).filter(|c| kind.check(&c.body).is_ok())
    }
}

/// Stores a file atomically (write to a unique temp file, then rename), creating its directory
/// when that is missing.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), NetError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    // Unique per write, not only per process: two threads storing the same key must not
    // write into each other's temporary file (on Windows the second create would also fail
    // while the first rename holds the file).
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    name.push(format!(".tmp{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let tmp = path.with_file_name(name);
    // `fs::rename` replaces an existing entry on every platform (`MoveFileExW` with
    // `MOVEFILE_REPLACE_EXISTING` on Windows). Readers in this process open files with
    // `FILE_SHARE_DELETE` (std's default), so they do not block the replacement there.
    if let Err(e) = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn fetches_once_then_serves_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path().join("nested"));
        let calls = Cell::new(0);
        let fetch = || {
            calls.set(calls.get() + 1);
            Ok("{\"a\":1}".to_string())
        };
        let first = cache.get_or_fetch("poe1/stats", fetch).unwrap();
        assert!(!first.from_cache && !first.stale);
        let second = cache.get_or_fetch("poe1/stats", || panic!("must not refetch")).unwrap();
        assert!(second.from_cache && !second.stale);
        assert_eq!(second.body, "{\"a\":1}");
        assert_eq!(calls.get(), 1);
        assert!(cache.path("poe1/stats").ends_with("poe1_stats.json"));
    }

    #[test]
    fn expired_entry_is_refreshed_or_served_stale_when_offline() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path()).with_max_age(Duration::ZERO);
        cache.write("k", "old").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let stale = cache.get_or_fetch("k", || Err(NetError::Offline("down".into()))).unwrap();
        assert!(stale.stale && stale.from_cache);
        assert_eq!(stale.body, "old");
        let fresh = cache.get_or_fetch("k", || Ok("new".into())).unwrap();
        assert!(!fresh.stale && !fresh.from_cache);
        assert_eq!(cache.read("k").unwrap().body, "new");
    }

    /// Each trade document, trimmed to one entry.
    const DOCUMENTS: [(DataKind, &str); 5] = [
        (DataKind::Leagues, r#"{"result":[{"id":"Covens","realm":"pc","text":"Covens"}]}"#),
        (DataKind::Stats, r#"{"result":[{"id":"explicit","label":"Explicit","entries":[{"id":"explicit.stat_1","text":"Cannot be Frozen","type":"explicit"}]}]}"#),
        (DataKind::Items, r#"{"result":[{"id":"armour","label":"Armour","entries":[{"type":"Astral Plate"}]}]}"#),
        (DataKind::Static, r#"{"result":[{"id":"Misc","label":null,"entries":[]},{"id":"Currency","label":"Currency","entries":[{"id":"chaos","text":"Chaos Orb"}]}]}"#),
        (DataKind::Filters, r#"{"result":[{"id":"type_filters","filters":[{"id":"category"}]}]}"#),
    ];

    #[test]
    fn a_wrong_answer_never_replaces_the_trade_data() {
        use crate::http::testing::MockTransport;
        use crate::{ClientConfig, RateLimiter};
        use std::sync::Arc;
        let mock = Arc::new(MockTransport::default());
        let client = TradeClient::with_parts(sextant_core::Game::Poe1, ClientConfig::default(), mock.clone(), Arc::new(RateLimiter::new(Default::default())));
        // Maintenance page, nothing at all, an error object, the right shape without content.
        let wrong = ["<html>maintenance</html>", "", r#"{"error":{"code":1,"message":"x"}}"#, r#"{"result":[]}"#, r#"{"result":[{"id":"a","label":"A","entries":[],"filters":[]}]}"#];
        for (kind, good) in DOCUMENTS {
            kind.check(good).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let expired = DataCache::new(dir.path()).with_max_age(Duration::ZERO);
            for body in wrong {
                // The last one lists a league, which is all that document has to do.
                if kind == DataKind::Leagues && body.contains("label") {
                    continue;
                }
                // Without a copy the failure is told, and nothing is kept.
                mock.push(200, &[], body);
                let sent = mock.sent().len();
                assert!(matches!(expired.trade_data(&client, kind), Err(NetError::Decode(_))), "{kind:?} {body:?}");
                assert!(expired.read(&format!("poe1_{}", kind.as_str())).is_none());
                // With one, the copy is returned as stale, and the next call asks again.
                mock.push(200, &[], good);
                assert!(!expired.trade_data(&client, kind).unwrap().stale);
                std::thread::sleep(Duration::from_millis(5));
                mock.push(200, &[], body);
                let kept = expired.trade_data(&client, kind).unwrap();
                assert!(kept.stale && kept.from_cache && kept.body == good, "{kind:?} {body:?}: {kept:?}");
                mock.push(200, &[], good);
                assert!(!expired.trade_data(&client, kind).unwrap().from_cache);
                assert_eq!(mock.sent().len(), sent + 4);
                // A copy stored by an earlier version that kept such answers is replaced at once.
                let day = DataCache::new(dir.path());
                day.write(&format!("poe1_{}", kind.as_str()), body).unwrap();
                mock.push(200, &[], good);
                assert_eq!(day.trade_data(&client, kind).unwrap().body, good);
                assert!(day.trade_data(&client, kind).unwrap().from_cache);
                day.invalidate(&format!("poe1_{}", kind.as_str()));
            }
        }
    }

    const LISTS: [&str; 3] = ["stats", "items", "static"];

    /// The three lists the tables are made of, with one stat more when `grown`.
    fn lists(grown: bool) -> [String; 3] {
        let [_, stats, items, statics, _] = DOCUMENTS.map(|(_, body)| body.to_owned());
        let stats = if grown { stats.replace("}]}]}", r#"},{"id":"explicit.stat_2","text":"New","type":"explicit"}]}]}"#) } else { stats };
        [stats, items, statics]
    }

    /// A cache holding `bodies`, each `age` old, and a client that answers from a script.
    fn with_lists(bodies: &[String; 3], ages: [Duration; 3]) -> (tempfile::TempDir, DataCache, std::sync::Arc<crate::http::testing::MockTransport>, TradeClient) {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        for ((name, body), age) in LISTS.iter().zip(bodies).zip(ages) {
            let key = format!("poe1_{name}");
            cache.write(&key, body).unwrap();
            fs::File::options().write(true).open(cache.path(&key)).unwrap().set_modified(SystemTime::now() - age).unwrap();
        }
        let mock = std::sync::Arc::new(crate::http::testing::MockTransport::default());
        let limiter = crate::RateLimiter::new(Default::default());
        let client = TradeClient::with_parts(sextant_core::Game::Poe1, crate::ClientConfig::default(), mock.clone(), std::sync::Arc::new(limiter));
        (dir, cache, mock, client)
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn old_lists_serve_before_the_site_is_asked() {
        // A year old: whatever its age, the copy is there at once and the refresh follows.
        for (grown, age) in [(true, HOUR * 25), (true, HOUR * 24 * 365), (false, HOUR * 25)] {
            let (_dir, cache, mock, client) = with_lists(&lists(false), [age; 3]);
            for body in lists(grown) {
                mock.push(200, &[], &body);
            }
            let served = Cell::new(0);
            let end = cache
                .game_data(&client, true, |data| {
                    assert!(mock.sent().is_empty(), "asked the site first");
                    served.set(data.stats.len());
                })
                .unwrap();
            assert_eq!((served.get(), end.stale, end.refreshed), (1, false, true));
            assert_eq!(end.data.map(|d| d.stats.len()), grown.then_some(2), "tables again only when a list changed");
            // One request for each list, and none by whoever loads them next.
            assert_eq!(mock.sent().len(), 3);
            let again = cache.game_data(&client, true, |_| panic!("nothing is old")).unwrap();
            assert!(again.data.is_some() && !again.stale && !again.refreshed);
            assert_eq!(mock.sent().len(), 3);
        }
    }

    #[test]
    fn only_the_list_past_its_age_is_downloaded() {
        let (_dir, cache, mock, client) = with_lists(&lists(false), [HOUR * 25, HOUR, HOUR]);
        mock.push(200, &[], &lists(true)[0]);
        let end = cache.game_data(&client, true, |_| ()).unwrap();
        assert_eq!((end.data.unwrap().stats.len(), mock.sent().len()), (2, 1));
    }

    #[test]
    fn a_failed_refresh_leaves_the_old_lists_in_use() {
        let (_dir, cache, mock, client) = with_lists(&lists(false), [HOUR * 25; 3]);
        // No answer, a maintenance page, and then an answer: one list of three is new.
        mock.push_err(NetError::Offline("down".into()));
        mock.push(200, &[], "<html>maintenance</html>");
        mock.push(200, &[], &lists(false)[2]);
        let served = Cell::new(false);
        let end = cache.game_data(&client, true, |_| served.set(true)).unwrap();
        assert!(served.get() && end.stale && end.refreshed && end.data.is_none());
        assert_eq!(mock.sent().len(), 3);
        // The files went away meanwhile and nothing answers: not an error, there are tables.
        let end = cache.game_data(&client, true, |_| LISTS.iter().for_each(|l| cache.invalidate(&format!("poe1_{l}")))).unwrap();
        assert!(end.stale && end.data.is_none());
    }

    #[test]
    fn lists_that_are_damaged_or_not_wanted_early_are_not_served() {
        for broken in 0..3 {
            let mut bodies = lists(false);
            bodies[broken] = r#"{"result":[]}"#.into();
            let (_dir, cache, mock, client) = with_lists(&bodies, [HOUR; 3]);
            assert!(cache.game_data(&client, true, |_| panic!("damaged")).is_err());
            mock.push(200, &[], &lists(false)[broken]);
            let end = cache.game_data(&client, true, |_| panic!("damaged")).unwrap();
            assert!(end.data.is_some() && !end.stale && !end.refreshed);
            assert_eq!(mock.sent().len(), 2, "only the damaged list is asked for");
        }
        // Tables already in use stay until the new ones are here.
        let (_dir, cache, mock, client) = with_lists(&lists(false), [HOUR * 25; 3]);
        for body in lists(false) {
            mock.push(200, &[], &body);
        }
        let end = cache.game_data(&client, false, |_| panic!("not asked for")).unwrap();
        assert!(end.data.is_some() && !end.refreshed);
    }

    #[test]
    fn price_cache_has_its_own_short_age() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(DataCache::for_prices(dir.path()).max_age(), Duration::from_secs(15 * 60));
        assert_eq!(DataCache::new(dir.path()).max_age(), DEFAULT_DATA_MAX_AGE);
        assert!(DEFAULT_PRICE_MAX_AGE < DEFAULT_DATA_MAX_AGE);
    }

    #[test]
    fn a_patch_fits_exactly_or_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        assert!(!cache.patch_head("k", "1", "2"), "no file");
        let far = format!("{}42", " ".repeat(5000));
        for (body, from, to, after) in [("a:10,b", ":10,", ":11,", "a:11,b"), ("a:99,b", ":99,", ":100,", "a:99,b"), ("a:10,b", ":7,", ":8,", "a:10,b"), (far.as_str(), "42", "43", far.as_str())] {
            cache.write("k", body).unwrap();
            assert_eq!(cache.patch_head("k", from, to), body != after);
            assert_eq!(cache.read("k").unwrap().body, after);
        }
    }

    #[test]
    fn error_without_cached_copy_propagates() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DataCache::new(dir.path());
        let err = cache.get_or_fetch("k", || Err(NetError::Offline("down".into()))).unwrap_err();
        assert!(err.is_offline());
        cache.write("k", "x").unwrap();
        cache.invalidate("k");
        assert!(cache.read("k").is_none());
    }
}
