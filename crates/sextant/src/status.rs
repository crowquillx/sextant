//! What is working and what is not, kept where the user can see it.
//!
//! Every subsystem reports its state here under a stable key. The list is shown in Settings →
//! System and each change is appended to a log file in the state directory, so a Sextant started
//! from autostart never fails only on a terminal nobody is looking at.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Working.
    Ok,
    /// Working with a limit the user should know about.
    Warn,
    /// Not working.
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Stable id of the subsystem: `keys`, `clipboard`, `focus`, `log.poe1`, …
    pub key: String,
    /// Shown as the row's name.
    pub label: String,
    pub level: Level,
    pub text: String,
    /// What the user can do about it; empty when nothing.
    pub remedy: String,
    /// Unix seconds of the last change.
    pub at: u64,
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static LOG: Mutex<Option<LogFile>> = Mutex::new(None);
/// Bumped on every change so the engine knows when to refresh the settings page.
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

const LOG_MAX: u64 = 1024 * 1024;

struct LogFile {
    path: PathBuf,
    file: std::fs::File,
    written: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn log_path() -> PathBuf {
    Config::state_dir().join("sextant.log")
}

fn open_log() -> Option<LogFile> {
    let path = log_path();
    std::fs::create_dir_all(path.parent()?).ok()?;
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(LogFile { path, file, written })
}

/// Appends a line to the log file and to stderr. Never put a secret in `line`.
pub fn log(line: &str) {
    eprintln!("sextant: {line}");
    append(line);
}

/// Appends a line to the log file only (for what already went to stderr, see `os::tee_stderr`).
pub fn append(line: &str) {
    let Ok(mut guard) = LOG.lock() else { return };
    if guard.is_none() {
        *guard = open_log();
    }
    let Some(log) = guard.as_mut() else { return };
    if log.written > LOG_MAX {
        // One generation of history is enough to see what happened before a restart.
        let _ = std::fs::rename(&log.path, log.path.with_extension("log.1"));
        match open_log() {
            Some(fresh) => *log = fresh,
            None => return,
        }
    }
    let text = format!("{} {line}\n", stamp(now()));
    if log.file.write_all(text.as_bytes()).is_ok() {
        log.written += text.len() as u64;
    }
}

/// `2026-12-07 18:04:05Z` from Unix seconds, without a date library.
fn stamp(secs: u64) -> String {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Records the state of one subsystem, replacing what was there under `key`.
pub fn set(key: &str, label: &str, level: Level, text: impl Into<String>, remedy: impl Into<String>) {
    let entry = Entry { key: key.into(), label: label.into(), level, text: text.into(), remedy: remedy.into(), at: now() };
    if store(&entry) {
        log_entry(&entry);
    }
}

/// Puts `entry` in the list; `false` when it was already there unchanged.
fn store(entry: &Entry) -> bool {
    let Ok(mut list) = ENTRIES.lock() else { return false };
    match list.iter_mut().find(|e| e.key == entry.key) {
        Some(old) if old.level == entry.level && old.text == entry.text && old.remedy == entry.remedy => return false,
        Some(old) => *old = entry.clone(),
        None => list.push(entry.clone()),
    }
    drop(list);
    REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    true
}

/// A warning about something that usually sorts itself out within moments (portal hotkeys
/// waiting for their first press or for the desktop's approval): shown in Settings → System at
/// once, but written to the log only if it is still the state after `grace`.
pub fn warn_unless_settled(key: &str, label: &str, text: impl Into<String>, remedy: impl Into<String>, grace: std::time::Duration) {
    let entry = Entry { key: key.into(), label: label.into(), level: Level::Warn, text: text.into(), remedy: remedy.into(), at: now() };
    if !store(&entry) {
        return;
    }
    let _ = std::thread::Builder::new().name("status-grace".into()).spawn(move || {
        std::thread::sleep(grace);
        let unchanged = ENTRIES.lock().is_ok_and(|list| list.iter().any(|e| e.key == entry.key && e.level == entry.level && e.text == entry.text && e.at == entry.at));
        if unchanged {
            log_entry(&entry);
        }
    });
}

fn log_entry(entry: &Entry) {
    let (level, label) = (entry.level, &entry.label);
    let tag = match level {
        Level::Ok => "ok",
        Level::Warn => "warning",
        Level::Error => "error",
    };
    if entry.remedy.is_empty() {
        log(&format!("[{tag}] {label}: {}", entry.text));
    } else {
        log(&format!("[{tag}] {label}: {} ({})", entry.text, entry.remedy));
    }
}

pub fn ok(key: &str, label: &str, text: impl Into<String>) {
    set(key, label, Level::Ok, text, "");
}

pub fn warn(key: &str, label: &str, text: impl Into<String>, remedy: impl Into<String>) {
    set(key, label, Level::Warn, text, remedy);
}

pub fn error(key: &str, label: &str, text: impl Into<String>, remedy: impl Into<String>) {
    set(key, label, Level::Error, text, remedy);
}

/// Removes an entry that no longer applies (a game that was turned off).
pub fn clear(key: &str) {
    let Ok(mut list) = ENTRIES.lock() else { return };
    let before = list.len();
    list.retain(|e| e.key != key);
    if list.len() != before {
        REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Every entry, problems first.
pub fn all() -> Vec<Entry> {
    let mut list = ENTRIES.lock().map(|l| l.clone()).unwrap_or_default();
    list.sort_by(|a, b| b.level.cmp(&a.level).then_with(|| a.label.cmp(&b.label)));
    list
}

pub fn revision() -> u64 {
    REVISION.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_civil_dates() {
        assert_eq!(stamp(0), "1970-01-01 00:00:00Z");
        assert_eq!(stamp(951_782_400), "2000-02-29 00:00:00Z");
        assert_eq!(stamp(1_796_666_645), "2026-12-07 18:04:05Z");
    }

    #[test]
    fn entries_replace_by_key_and_sort_problems_first() {
        set("t.a", "Alpha", Level::Ok, "fine", "");
        set("t.b", "Beta", Level::Error, "broken", "fix it");
        // Other tests set entries of their own meanwhile, so the store's answer is what is checked.
        let entry = |level| Entry { key: "t.a".into(), label: "Alpha".into(), level, text: "fine".into(), remedy: String::new(), at: now() };
        assert!(!store(&entry(Level::Ok)), "an unchanged entry is not a change");
        let rev = revision();
        assert!(store(&entry(Level::Error)) && revision() > rev);
        set("t.a", "Alpha", Level::Ok, "fine", "");
        set("t.a", "Alpha", Level::Warn, "limited", "");
        let mine: Vec<Entry> = all().into_iter().filter(|e| e.key.starts_with("t.")).collect();
        assert_eq!(mine.len(), 2);
        assert_eq!(mine[0].key, "t.b");
        assert_eq!(mine[1].level, Level::Warn);
        clear("t.a");
        clear("t.b");
        assert!(all().iter().all(|e| !e.key.starts_with("t.")));
    }
}
