//! State files that are never silently lost.
//!
//! Every JSON file Sextant keeps (build library, saved searches, trade history, stash history,
//! sale logs) goes through here. A file that cannot be read or parsed is moved aside under a
//! `.bad-<time>` name and reported, so the next save cannot overwrite the only copy; saves are
//! atomic and keep the previous version as `.bak`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::config::write_private;
use crate::status;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Moves an unreadable file aside and returns where it went.
pub fn quarantine(path: &Path) -> Option<PathBuf> {
    let aside = path.with_file_name(format!("{}.bad-{}", file_name(path), now()));
    std::fs::rename(path, &aside).ok().map(|()| aside)
}

/// Parses `text` with `parse`; on failure the file is quarantined and the problem reported.
pub fn load_with<T: Default>(path: &Path, what: &str, parse: impl Fn(&str) -> Result<T, String>) -> T {
    let key = format!("state.{}", file_name(path));
    let bak = backup_path(path);
    let from_backup = || std::fs::read_to_string(&bak).ok().filter(|t| !t.trim().is_empty()).and_then(|t| parse(&t).ok());
    // A file that cannot be used is moved aside before anything else happens: kept where it was,
    // the next save would put it in `.bak` and the one after would delete it. The previous good
    // version, when there is one, is better than starting empty.
    let recover = |problem: String, aside_note: &str| -> T {
        let aside = quarantine(path);
        let kept = match &aside {
            Some(aside) => format!("It was kept as {}{aside_note}.", aside.display()),
            None => "It could not be moved aside and will be kept as .bak on the next save.".to_owned(),
        };
        if let Some(value) = from_backup() {
            // The restored copy takes the file's place, so that the next start reads it too even
            // when nothing is saved in between (a missing file reads as empty).
            if aside.is_some() {
                let _ = std::fs::copy(&bak, path);
            }
            status::warn(&key, what, format!("{} {problem}; the previous copy was restored.", path.display()), kept);
            return value;
        }
        status::error(&key, what, format!("{} {problem}; starting empty.", path.display()), kept);
        T::default()
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return T::default(),
        // Unreadable (permissions, I/O).
        Err(e) => return recover(format!("cannot be read ({e})"), ": fix its permissions and move it back while Sextant is closed"),
    };
    // Bytes that are not text are damage like any other, not a permissions problem.
    let parsed = match std::str::from_utf8(&bytes) {
        // Sextant never writes an empty file; one is what a crash in the middle of a save
        // leaves. With a backup to go back to, it is damage; without, simply nothing yet.
        Ok(text) if text.trim().is_empty() => {
            if bak.exists() {
                return recover("was empty".to_owned(), "");
            }
            return T::default();
        }
        Ok(text) => parse(text),
        Err(e) => Err(format!("not text: {e}")),
    };
    match parsed {
        Ok(value) => {
            status::clear(&key);
            value
        }
        Err(e) => recover(format!("was damaged ({e})"), ""),
    }
}

pub fn load<T: DeserializeOwned + Default>(path: &Path, what: &str) -> T {
    load_with(path, what, |text| serde_json::from_str(text).map_err(|e| e.to_string()))
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.bak", file_name(path)))
}

/// Writes atomically, keeping the previous version as `.bak`. `private` files are owner-only.
pub fn save_bytes(path: &Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_file_name(format!("{}.tmp", file_name(path)));
    if private {
        write_private(&tmp, bytes)?;
    } else {
        std::fs::write(&tmp, bytes)?;
    }
    // On disk before it takes the file's place: a crash just after the rename must not leave an
    // empty file where the data was.
    let _ = std::fs::OpenOptions::new().write(true).open(&tmp).and_then(|f| f.sync_all());
    if path.exists() {
        // A hard link would share the inode with the file about to be replaced, which is fine:
        // rename swaps the directory entry, the old inode stays reachable as `.bak`.
        let bak = backup_path(path);
        let _ = std::fs::remove_file(&bak);
        // Neither linked nor copied (a file left owned by root cannot be read, nor linked under
        // the kernel's hard-link protection): moved aside whole, as a damaged file is, rather
        // than replaced by what this run started with in its place.
        if std::fs::hard_link(path, &bak).is_err() && std::fs::copy(path, &bak).is_err() && quarantine(path).is_none() {
            let _ = std::fs::remove_file(&tmp);
            return Err(std::io::Error::other("the file there could not be kept, so it was not replaced"));
        }
    }
    std::fs::rename(&tmp, path)
}

/// Puts the names of the files in `dir` on disk, for a file that must not outlast a crash without
/// the ones saved before it. Windows has no such call; some file systems refuse it, which leaves
/// things as they were.
pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    #[cfg(not(unix))]
    let _ = dir;
}

pub fn save<T: Serialize + ?Sized>(path: &Path, value: &T, private: bool) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    save_bytes(path, &bytes, private)
}

/// Saves and reports a failure under the file's status key instead of dropping it.
pub fn save_reporting<T: Serialize + ?Sized>(path: &Path, what: &str, value: &T, private: bool) -> bool {
    let key = format!("state.{}.save", file_name(path));
    match save(path, value, private) {
        Ok(()) => {
            status::clear(&key);
            true
        }
        Err(e) => {
            status::error(&key, what, format!("Cannot save {}: {e}", path.display()), "Check free space and permissions of the state directory.");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sextant-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_file_is_default_and_round_trips() {
        let d = dir("roundtrip");
        let p = d.join("a.json");
        let v: Vec<u32> = load(&p, "Test");
        assert!(v.is_empty());
        save(&p, &vec![1u32, 2, 3], false).unwrap();
        assert_eq!(load::<Vec<u32>>(&p, "Test"), vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn damaged_file_is_kept_and_previous_copy_restored() {
        let d = dir("damaged");
        let p = d.join("b.json");
        save(&p, &vec![1u32], false).unwrap();
        save(&p, &vec![1u32, 2], false).unwrap();
        // The previous version is the backup.
        assert_eq!(std::fs::read_to_string(d.join("b.json.bak")).unwrap(), "[1]");
        std::fs::write(&p, "{ not json").unwrap();
        let v: Vec<u32> = load(&p, "Test");
        assert_eq!(v, vec![1], "the backup is used when the file is damaged");
        let kept: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("b.json.bad-")).collect();
        assert_eq!(kept.len(), 1, "the damaged file is moved aside, not deleted");
        assert_eq!(std::fs::read_to_string(d.join(&kept[0])).unwrap(), "{ not json");
        // The restored copy is in the file's place: the next start reads it without a save between.
        let again: Vec<u32> = load(&p, "Test");
        assert_eq!(again, vec![1]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn damaged_file_without_backup_starts_empty_but_survives() {
        let d = dir("nobak");
        let p = d.join("c.json");
        std::fs::write(&p, "garbage").unwrap();
        let v: Vec<u32> = load(&p, "Test");
        assert!(v.is_empty());
        assert!(!p.exists());
        assert!(std::fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("c.json.bad-")));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn bytes_that_are_not_text_are_damage_not_a_permissions_problem() {
        let d = dir("binary");
        let p = d.join("e.json");
        save(&p, &vec![7u32], false).unwrap();
        save(&p, &vec![7u32, 8], false).unwrap();
        std::fs::write(&p, b"[7, \xDC 8]").unwrap();
        assert_eq!(load::<Vec<u32>>(&p, "Test"), vec![7], "the backup is used");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[7]", "the damaged file is moved aside and the backup takes its place");
        // So the next save keeps the good backup's content rather than the damage.
        save(&p, &vec![9u32], false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("e.json.bak")).unwrap(), "[7]");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_empty_file_with_a_backup_is_damage() {
        let d = dir("blank");
        let p = d.join("f.json");
        save(&p, &vec![4u32], false).unwrap();
        save(&p, &vec![4u32, 5], false).unwrap();
        // What a crash in the middle of a save can leave.
        std::fs::write(&p, "").unwrap();
        assert_eq!(load::<Vec<u32>>(&p, "Test"), vec![4], "the backup is used");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[4]", "the empty file is moved aside and the backup takes its place");
        save(&p, &vec![6u32], false).unwrap();
        assert_eq!(std::fs::read_to_string(d.join("f.json.bak")).unwrap(), "[4]", "the next save keeps the good backup");
        // Without a backup an empty file is simply nothing yet.
        let q = d.join("g.json");
        std::fs::write(&q, "\n").unwrap();
        assert!(load::<Vec<u32>>(&q, "Test").is_empty());
        assert!(q.exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_file_is_moved_aside_before_saves_can_lose_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = dir("unreadable");
        let p = d.join("h.json");
        save(&p, &vec![1u32], false).unwrap();
        save(&p, &vec![1u32, 2], false).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&p).is_ok() {
            // Running as root: permissions do not stop reads.
            let _ = std::fs::remove_dir_all(d);
            return;
        }
        assert_eq!(load::<Vec<u32>>(&p, "Test"), vec![1], "the backup is used");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[1]", "the unreadable file is moved aside and the backup takes its place");
        save(&p, &vec![3u32], false).unwrap();
        save(&p, &vec![3u32, 4], false).unwrap();
        let aside: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("h.json.bad-")).collect();
        assert_eq!(aside.len(), 1, "two saves later the unreadable file is still there");
        std::fs::set_permissions(aside[0].path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read_to_string(aside[0].path()).unwrap(), "[1,2]");
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = dir("private");
        let p = d.join("d.json");
        save(&p, &1u32, true).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(d);
    }
}
