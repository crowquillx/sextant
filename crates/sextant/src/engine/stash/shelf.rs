//! Where the readings of the stash are kept.
//!
//! The totals of every reading are in one file, `stash-readings.json`. The item lists, which
//! are nearly all of the data, are in `stash-items`, one numbered file per reading that still
//! has one: a refresh writes the new reading's list and the totals, and a start reads the
//! totals alone. A list's file is written once and never changed.
//!
//! The order of a save is what makes it safe to stop anywhere: the new list first, then the
//! totals that name it, and only then are lists removed that the totals no longer name. A list
//! numbered higher than any the totals know of was written just before a save was cut short, or
//! outlived totals that were damaged, and is taken in again at the next start.
//!
//! The order of the readings is the order they were added in, never that of their times: a
//! computer's clock can run ahead and be put right. What an older version adds to its own file
//! was added after everything here, since a start of this version takes it in at once.
//!
//! Nothing is relied on before it was checked: a file is only replaced by one that reads back as
//! what is in memory, and is compared with what was meant once it is written. The file of an
//! older version is only ever read, damaged or not.
//!
//! The names are numbers rather than anything made from the account or the league, so no name
//! can point elsewhere or be shared by two series.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::{Legacy, Snapshot, cap};
use crate::{status, store};

const TOTALS: &str = "stash-readings.json";
const ITEMS: &str = "stash-items";
/// The history of versions up to 1.2.0: every reading with its item list in one file.
const WHOLE: &str = "stash-snapshots.json";
/// The history from before readings recorded their coverage.
const EARLIEST: &str = "stash-history.json";
const LABEL: &str = "Stash history";
/// The status row about item lists that could not be saved. They share one, since each has a
/// file of its own and a row per file would never be cleared.
const ITEMS_SAVE: &str = "state.stash-items.save";
/// The status row about an item list that could not be read.
pub(super) const ITEMS_READ: &str = "state.stash-items";

/// An older version's history file as it was when it was taken over, to notice that such a
/// version has run since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Stamp {
    file: String,
    len: u64,
    /// Milliseconds since 1970.
    modified: u64,
}

impl Stamp {
    fn of(dir: &Path, file: &str) -> Option<Stamp> {
        let meta = std::fs::metadata(dir.join(file)).ok()?;
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
        Some(Stamp { file: file.to_owned(), len: meta.len(), modified })
    }
}

/// The totals file.
#[derive(Default, Deserialize)]
struct Totals {
    /// The highest number given to an item list so far.
    last_id: u64,
    #[serde(default)]
    taken_over: Option<Stamp>,
    #[serde(default)]
    older_unread: bool,
    #[serde(default)]
    taken: Vec<Mark>,
    readings: Vec<Snapshot>,
}

#[derive(Serialize)]
struct TotalsRef<'a> {
    last_id: u64,
    taken_over: &'a Option<Stamp>,
    older_unread: bool,
    taken: &'a [Mark],
    readings: Vec<Cow<'a, Snapshot>>,
}

/// The saved readings, oldest first. One whose item list is on disk only says so in
/// [`Snapshot::items_file`]; copies are cheap, so a worker can save one while the engine shows
/// another.
#[derive(Clone, Default)]
pub struct History {
    pub readings: Vec<Arc<Snapshot>>,
    dir: PathBuf,
    last_id: u64,
    taken_over: Option<Stamp>,
    /// Every reading ever taken over from such a file, those the limits have dropped here too.
    taken: Vec<Mark>,
    /// Such a file could not be read, or not all of it. What it turns out to have later is older
    /// than what was added here meanwhile.
    older_unread: bool,
    /// Readings of an older version's file are in here and not all saved yet.
    taking_over: bool,
}

impl History {
    /// Reads the totals. The history of an older version is taken over the first time, and again
    /// when that version has added to it since; its file is left as it is.
    pub fn load(dir: PathBuf) -> History {
        let kept: Totals = store::load(&dir.join(TOTALS), LABEL);
        let mut history = History { readings: kept.readings.into_iter().map(Arc::new).collect(), dir, last_id: kept.last_id, taken_over: kept.taken_over, taken: kept.taken, older_unread: kept.older_unread, taking_over: false };
        let named = history.readings.len();
        history.take_in_unnamed();
        history.take_over(named);
        history
    }

    /// Whether an older version's readings were taken over and still need a [`History::save`].
    pub fn taking_over(&self) -> bool {
        self.taking_over
    }

    /// Item lists the totals do not know of yet: see the top of this file.
    fn take_in_unnamed(&mut self) {
        let mut ids: Vec<u64> = item_files(&self.dir).into_iter().filter(|(id, path)| *id > self.last_id && path.extension().is_some_and(|e| e == "json")).map(|(id, _)| id).collect();
        ids.sort_unstable();
        for id in ids {
            self.last_id = id;
            let whole = match read_items(&self.dir, id, None) {
                Ok(whole) => whole,
                Err(lost) => {
                    lost.report();
                    continue;
                }
            };
            let found = Arc::new(whole.without_items(Some(id)));
            // Its totals were saved earlier, when there was no room for the list.
            match self.readings.iter_mut().find(|r| r.trimmed && same_reading(&mark(r), &mark(&found))) {
                Some(r) => *r = found,
                None => self.readings.push(found),
            }
        }
    }

    /// Adds what an older version's file has and this history does not. The totals named the first
    /// `named` readings, which stay where they are; the rest were found by their lists alone,
    /// and may be from a take-over that was cut short.
    ///
    /// What was taken over once is never new again, wherever it now is in that file and whether
    /// or not it is still here: a backup put in the file's place brings nothing back. Whatever
    /// else the file has was added by the older version since.
    fn take_over(&mut self, named: usize) {
        let Some(found) = [WHOLE, EARLIEST].iter().find_map(|f| Stamp::of(&self.dir, f)) else { return };
        if self.taken_over.as_ref() == Some(&found) {
            return;
        }
        let path = self.dir.join(&found.file);
        let (old, all_read) = read_older(&path);
        let here: Vec<Mark> = self.readings[..named].iter().map(|r| mark(r)).collect();
        let mut unnamed = self.readings.split_off(named);
        let mut first_taken = None;
        let mut added = Vec::new();
        let mut taken = Vec::new();
        // A file with nothing in it that was there before is one the older version began anew.
        let mut repaired = self.taken.is_empty();
        for s in old {
            let m = mark(&s);
            if self.taken.iter().any(|t| same_reading(t, &m)) {
                repaired = true;
                continue;
            }
            taken.push(m.clone());
            if here.iter().any(|h| same_reading(h, &m)) {
                continue;
            }
            added.push(match unnamed.iter().position(|r| same_reading(&mark(r), &m)) {
                Some(n) => {
                    let r = unnamed.remove(n);
                    first_taken = first_taken.or(r.items_file);
                    r
                }
                None => Arc::new(s),
            });
        }
        // The others are readings of this version: from before the older one ran, unless their
        // lists were written after some of its own. With no totals, that file came first; that
        // misplaces, but does not lose, a first reading whose save was cut short before them.
        let (before, after): (Vec<_>, Vec<_>) = unnamed.into_iter().partition(|r| named > 0 && first_taken.is_none_or(|id| r.items_file < Some(id)));
        let new = !taken.is_empty();
        self.taken.extend(taken);
        if self.older_unread && repaired && named > 0 {
            // In front, where the limits drop first: nothing kept here makes room for it.
            self.readings.splice(..0, added);
            self.readings.extend(before.into_iter().chain(after));
        } else {
            self.readings.extend(before.into_iter().chain(added).chain(after));
        }
        if named > 0 {
            cap(&mut self.readings);
        }
        if all_read {
            self.taken_over = Some(found);
        }
        // One that was not read is tried again at every start: making it readable need not
        // change its time.
        self.older_unread = !all_read;
        self.taking_over = new || all_read;
    }

    /// Adds a reading and keeps the history within bounds.
    pub fn push(&mut self, new: Arc<Snapshot>) {
        self.readings.push(new);
        cap(&mut self.readings);
    }

    /// Writes what is not on disk yet, and lets go of the item lists that are. Problems are
    /// reported; a list that could not be written stays in memory for the next save.
    pub fn save(&mut self) -> bool {
        let mut all_written = true;
        let mut new_lists = false;
        for r in &mut self.readings {
            if r.trimmed || r.items_file.is_some() {
                continue;
            }
            let mut id = self.last_id + 1;
            while item_path(&self.dir, id).exists() {
                id += 1;
            }
            let path = item_path(&self.dir, id);
            let same = |bytes: &[u8]| serde_json::from_slice::<Snapshot>(bytes).is_ok_and(|back| back == **r);
            if let Err(e) = write_checked(&path, &**r, same) {
                // No totals name it, and what there was room for would only be in their way.
                let _ = std::fs::remove_file(path.with_extension("json.tmp"));
                let _ = std::fs::remove_file(&path);
                status::error(ITEMS_SAVE, LABEL, format!("Cannot save {}: {e}", path.display()), "Check free space and permissions of the state directory.");
                all_written = false;
                break;
            }
            self.last_id = id;
            new_lists = true;
            *r = Arc::new(r.without_items(Some(id)));
        }
        if all_written {
            status::clear(ITEMS_SAVE);
        } else if self.taking_over {
            // The older file still has everything: it is taken over whole or not at all.
            return false;
        }
        if new_lists {
            // The names of the new lists are on disk before the totals that name them.
            store::sync_dir(&self.dir.join(ITEMS));
            store::sync_dir(&self.dir);
        }
        let readings = self.readings.iter().map(|r| if r.trimmed || r.items_file.is_some() { Cow::Borrowed(&**r) } else { Cow::Owned(r.without_items(None)) }).collect();
        let totals = TotalsRef { last_id: self.last_id, taken_over: &self.taken_over, older_unread: self.older_unread, taken: &self.taken, readings };
        let same = |bytes: &[u8]| {
            serde_json::from_slice::<Totals>(bytes).is_ok_and(|back| {
                back.last_id == totals.last_id && back.taken_over == *totals.taken_over && back.older_unread == totals.older_unread && back.taken == totals.taken && back.readings.iter().eq(totals.readings.iter().map(|r| &**r))
            })
        };
        let (path, key) = (self.dir.join(TOTALS), format!("state.{TOTALS}.save"));
        if let Err(e) = write_checked(&path, &totals, same) {
            status::error(&key, LABEL, format!("Cannot save {}: {e}", path.display()), "Check free space and permissions of the state directory.");
            return false;
        }
        status::clear(&key);
        self.taking_over = false;
        self.sweep();
        all_written
    }

    /// Removes the item lists of readings that keep their totals only, or are gone. One that
    /// cannot be removed is tried again after the next save.
    fn sweep(&self) {
        let named: std::collections::HashSet<u64> = self.readings.iter().filter_map(|r| r.items_file).collect();
        for (id, path) in item_files(&self.dir) {
            if id <= self.last_id && !named.contains(&id) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// `r` with its item lists, from disk when they are not in memory. `None` when the file is
    /// missing or damaged, which is reported.
    pub fn whole(&self, r: &Arc<Snapshot>) -> Option<Arc<Snapshot>> {
        self.try_whole(r).map_err(|lost| lost.report()).ok()
    }

    /// The same for a worker, which has a copy of the history: a save may have removed the list
    /// meanwhile, so whether its loss is a problem is for [`History::lose`] to say.
    pub fn try_whole(&self, r: &Arc<Snapshot>) -> Result<Arc<Snapshot>, LostItems> {
        let Some(id) = r.items_file else { return Ok(r.clone()) };
        let found = read_items(&self.dir, id, Some(r))?;
        let mut whole = Snapshot::clone(r);
        whole.snap.items = found.snap.items;
        whole.unvalued = found.unvalued;
        whole.items_file = None;
        Ok(Arc::new(whole))
    }

    /// Takes note of a list that a copy of this history could not read, and reports it unless no
    /// reading here has that list any more. Returns whether it was reported.
    pub fn lose(&mut self, lost: &LostItems) -> bool {
        let named = self.readings.iter().any(|r| r.items_file == Some(lost.id));
        if named {
            lost.report();
            self.forget_items(lost.id);
        }
        named
    }

    /// The list in file `id` is lost: its reading keeps its totals, and is not asked for again.
    pub fn forget_items(&mut self, id: u64) {
        for r in self.readings.iter_mut().filter(|r| r.items_file == Some(id)) {
            *r = Arc::new(r.without_items(None));
        }
    }
}

/// Whose stash a reading is of, in which league, and when it was taken.
type Key = (Option<String>, String, u64);

fn key(s: &Snapshot) -> Key {
    (s.snap.account.clone(), s.snap.league.clone(), s.snap.taken_at)
}

/// A reading as it can be known again without its contents: its key and its total in chaos.
type Mark = (Option<String>, String, u64, f64);

fn mark(s: &Snapshot) -> Mark {
    let (account, league, at) = key(s);
    (account, league, at, s.snap.total_chaos)
}

/// Whether two are the same reading. The time alone does not say so, since a clock that was put
/// back passes the same second twice. The other fields are left out because an older version
/// writes only those it knows, and the total may differ in its last digits after that.
fn same_reading(a: &Mark, b: &Mark) -> bool {
    a.2 == b.2 && (a.3 - b.3).abs() <= a.3.abs() * 1e-9 && a.0 == b.0 && a.1 == b.1
}

fn item_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(ITEMS).join(format!("{id}.json"))
}

/// Saves `value` if `same` says that its text reads back as it, and compares the file with that
/// text afterwards.
fn write_checked<T: Serialize>(path: &Path, value: &T, same: impl Fn(&[u8]) -> bool) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    if !same(&bytes) {
        return Err(std::io::Error::other("it would not read back the same"));
    }
    store::save_bytes(path, &bytes, true)?;
    if std::fs::read(path)? != bytes {
        return Err(std::io::Error::other("the file does not hold what was written"));
    }
    Ok(())
}

/// Reads the history file of an older version, or its backup when it cannot be used, and says
/// whether it was the file itself. Neither is moved, repaired or written: unlike the files of
/// this version they are the only copy of what is in them.
fn read_older(path: &Path) -> (Vec<Snapshot>, bool) {
    const READ: &str = "state.stash-older";
    let parse = |path: &Path| -> Result<Vec<Snapshot>, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot be read ({e})"))?;
        if text.trim().is_empty() {
            return Err("is empty".to_owned());
        }
        let damaged = |e: serde_json::Error| format!("is damaged ({e})");
        if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(EARLIEST)) {
            return serde_json::from_str::<Vec<Legacy>>(&text).map(|old| old.into_iter().map(Snapshot::from).collect()).map_err(damaged);
        }
        serde_json::from_str(&text).map_err(damaged)
    };
    let problem = match parse(path) {
        Ok(old) => {
            status::clear(READ);
            return (old, true);
        }
        Err(problem) => problem,
    };
    let bak = path.with_extension("json.bak");
    let empty = std::fs::metadata(path).is_ok_and(|m| m.len() == 0);
    if empty && !bak.exists() {
        // Nothing yet, as for every other state file.
        return (Vec::new(), true);
    }
    let (old, used) = match parse(&bak) {
        Ok(old) => (old, "its backup was used"),
        Err(_) => (Vec::new(), "the readings in it are not shown"),
    };
    status::warn(READ, LABEL, format!("{} {problem}; {used}.", path.display()), "It was left as it is and is tried again at the next start.");
    (old, false)
}

/// The item lists on disk, and the unfinished ones a crash left (`.json.tmp`). Files that were
/// put aside as damaged are not among them.
fn item_files(dir: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir.join(ITEMS)) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".tmp").unwrap_or(&name).strip_suffix(".json")?;
            // Only names given here: `+5` and `005` are numbers too, and not ours.
            let id: u64 = stem.parse().ok().filter(|id: &u64| id.to_string() == stem)?;
            Some((id, e.path()))
        })
        .collect()
}

/// An item list that is missing or could not be used.
#[derive(Clone, Debug)]
pub struct LostItems {
    id: u64,
    text: String,
    /// Where the damaged file was kept, if it was.
    kept: String,
}

impl LostItems {
    fn report(&self) {
        status::warn(ITEMS_READ, LABEL, self.text.clone(), self.kept.clone());
    }
}

/// Reads one item list, which must be that of `of` when it is given. A file that cannot be used
/// is moved aside like any other state file; reporting it is left to the caller.
fn read_items(dir: &Path, id: u64, of: Option<&Snapshot>) -> Result<Snapshot, LostItems> {
    let path = item_path(dir, id);
    let read = std::fs::read(&path).map_err(|e| (e.kind() == std::io::ErrorKind::NotFound, format!("cannot be read ({e})")));
    let parsed = read.and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).map_err(|e| (false, format!("was damaged ({e})"))));
    let (missing, problem) = match parsed {
        Ok(s) if of.is_none_or(|of| key(of) == key(&s)) => return Ok(s),
        Ok(_) => (false, "belongs to another reading".to_owned()),
        Err(e) => e,
    };
    let kept = match store::quarantine(&path).filter(|_| !missing) {
        Some(aside) => format!("It was kept as {}.", aside.display()),
        None => String::new(),
    };
    Err(LostItems { id, text: format!("{} {problem}; only the totals of that reading remain.", path.display()), kept })
}

#[cfg(test)]
#[path = "shelf_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../../../target/hunt/review2.rs"]
mod review_tests;
