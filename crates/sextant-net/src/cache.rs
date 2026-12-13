//! Small on-disk cache for large, slowly changing documents.

use crate::error::NetError;
use crate::trade::{DataKind, TradeClient};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Default maximum age of the trade reference documents.
pub const DEFAULT_DATA_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Default maximum age of cached prices. Prices move far faster than the trade
/// reference documents, so they get their own, much shorter age.
pub const DEFAULT_PRICE_MAX_AGE: Duration = Duration::from_secs(30 * 60);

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
    /// (30 minutes) instead of the 24 hours used for reference documents.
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
        fs::create_dir_all(&self.dir)?;
        let path = self.path(key);
        let tmp = tmp_path(&path);
        // `fs::rename` replaces an existing entry on every platform (`MoveFileExW` with
        // `MOVEFILE_REPLACE_EXISTING` on Windows). Readers in this process open files with
        // `FILE_SHARE_DELETE` (std's default), so they do not block the replacement there.
        if let Err(e) = fs::write(&tmp, body).and_then(|()| fs::rename(&tmp, &path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }

    /// Removes an entry.
    pub fn invalidate(&self, key: &str) {
        let _ = fs::remove_file(self.path(key));
    }

    /// Returns the cached entry when it is fresh; otherwise calls `fetch`, stores and
    /// returns its result. When `fetch` fails and an old copy exists, the old copy is
    /// returned with `stale = true` (stale-while-offline).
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
    pub fn trade_data(&self, client: &TradeClient, kind: DataKind) -> Result<Cached, NetError> {
        let key = format!("{}_{}", client.game().short(), kind.as_str());
        self.get_or_fetch(&key, || client.data_raw(kind))
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    // Unique per write, not only per process: two threads storing the same key must not
    // write into each other's temporary file (on Windows the second create would also fail
    // while the first rename holds the file).
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    name.push(format!(".tmp{}-{}", std::process::id(), SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    path.with_file_name(name)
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

    #[test]
    fn price_cache_has_its_own_short_age() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(DataCache::for_prices(dir.path()).max_age(), Duration::from_secs(30 * 60));
        assert_eq!(DataCache::new(dir.path()).max_age(), DEFAULT_DATA_MAX_AGE);
        assert!(DEFAULT_PRICE_MAX_AGE < DEFAULT_DATA_MAX_AGE);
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
