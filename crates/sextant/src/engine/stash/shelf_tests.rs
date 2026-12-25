use super::super::tests::{prices_for_tests, reading_for_tests};
use super::super::*;
use super::*;
use sextant_net::stash::cap_history_per_series;
use std::collections::HashMap;

const LEAGUE: &str = "Standard";

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sextant-shelf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The history on disk, and whether it still has to be saved.
fn load(d: PathBuf) -> (History, bool) {
    let h = History::load(d);
    let unsaved = h.taking_over();
    (h, unsaved)
}

/// Readings of one stash that changes a little every time.
struct Player {
    base: Snapshot,
    at: u64,
}

impl Player {
    fn new() -> Player {
        Player { base: snapshot(LEAGUE, &reading_for_tests(&[]), &prices_for_tests()), at: 1_000 }
    }

    fn next(&mut self) -> Snapshot {
        self.at += 600;
        let mut s = self.base.clone();
        s.snap.taken_at = self.at;
        // One entry gains, another is gone in every third reading.
        let n = s.snap.items.len();
        let grown = &mut s.snap.items[self.at as usize / 600 % n];
        grown.count += (self.at % 7) as u32 + 1;
        grown.total_chaos += self.at as f64 / 7.0;
        if (self.at / 600).is_multiple_of(3) {
            s.snap.items.remove(n - 1);
        }
        s.snap.total_chaos = s.snap.items.iter().map(|i| i.total_chaos).sum();
        s
    }

    fn of(&mut self, account: &str, league: &str) -> Snapshot {
        let mut s = self.next();
        (s.snap.account, s.snap.league) = (Some(account.to_owned()), league.to_owned());
        s
    }
}

/// How versions up to 1.2.0 kept a reading, to compare with.
fn old_push(history: &mut Vec<Snapshot>, new: Snapshot) {
    history.push(new);
    let mut light: Vec<StashSnapshot> = history.iter().map(|s| s.basis(false)).collect();
    cap_history_per_series(&mut light, KEPT_PER_SERIES);
    let mut kept = light.iter().peekable();
    history.retain(|s| kept.next_if(|k| k.taken_at == s.snap.taken_at && k.league == s.snap.league && k.account == s.snap.account).is_some());
    let mut seen: HashMap<(Option<String>, String), usize> = HashMap::new();
    for s in history.iter_mut().rev() {
        let n = seen.entry((s.snap.account.clone(), s.snap.league.clone())).or_default();
        *n += 1;
        if *n > DETAILED_PER_SERIES && !s.trimmed {
            s.snap.items = Vec::new();
            s.unvalued = Vec::new();
            s.trimmed = true;
        }
    }
}

fn of_league<'a>(history: &'a History, league: &str) -> Vec<&'a Arc<Snapshot>> {
    history.readings.iter().filter(|r| r.snap.league == league).collect()
}

/// The view and the export as the engine makes them: the newest reading whole, the comparison
/// from disk.
fn shown(history: &History, league: &str, query: &ViewQuery) -> (StashView, String) {
    let series = of_league(history, league);
    let last = history.whole(series[series.len() - 1]).expect("the newest has its lists");
    let mut snaps: Vec<&Snapshot> = series.iter().map(|r| &***r).collect();
    *snaps.last_mut().unwrap() = &last;
    let view = stash_view_with(&snaps, query, 9_000_000, &|last, base| {
        let base = series.iter().find(|r| r.snap.taken_at == base.snap.taken_at).unwrap();
        Some(changes_between(last, &history.whole(base).expect("its lists are on disk")).map(Arc::new))
    });
    (view, last.to_csv())
}

/// Every reading with its lists, and no two alike.
fn assert_whole(history: &History, times: &[u64]) {
    assert_eq!(history.readings.iter().map(|r| r.snap.taken_at).collect::<Vec<_>>(), times);
    for r in history.readings.iter().filter(|r| !r.trimmed) {
        assert!(r.snap.items.is_empty() == r.items_file.is_some());
        assert!(!history.whole(r).expect("its lists are there").snap.items.is_empty());
    }
}

fn copy_dir(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().into_string().unwrap()).collect()).unwrap_or_default();
    all.sort();
    all
}

/// `n` saved readings.
fn saved(dir: &Path, n: usize) -> (History, Player) {
    let (mut h, _) = load(dir.to_owned());
    let mut player = Player::new();
    for _ in 0..n {
        h.push(Arc::new(player.next()));
    }
    assert!(h.save());
    (h, player)
}

#[test]
fn views_comparisons_and_exports_are_those_of_the_single_file() {
    let d = dir("same");
    let mut old: Vec<Snapshot> = Vec::new();
    let (mut new, _) = load(d.clone());
    let mut player = Player::new();
    for n in 0..DETAILED_PER_SERIES + 8 {
        let mut s = player.next();
        if n % 9 == 4 {
            s.snap.league = "Hardcore".into();
        }
        old_push(&mut old, s.clone());
        new.push(Arc::new(s));
        assert!(new.save());
        if n % 5 == 0 {
            // A restart, for both.
            old = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
            new = load(d.clone()).0;
        }
        for league in [LEAGUE, "Hardcore"] {
            let series: Vec<&Snapshot> = old.iter().filter(|s| s.snap.league == league).collect();
            let Some(last) = series.last() else { continue };
            let picks = [None, Some(series[0].snap.taken_at), Some(series[series.len() / 2].snap.taken_at)];
            for compare in picks {
                for filter in [StashFilter::default(), StashFilter { text: "orb".into(), minimum: 1, ..Default::default() }] {
                    let q = ViewQuery { filter, compare };
                    let (view, csv) = shown(&new, league, &q);
                    assert_eq!(view, stash_view(&series, &q, 9_000_000), "reading {n}, {league}, {q:?}");
                    assert_eq!(csv, last.to_csv());
                }
            }
        }
    }
    assert!(old.iter().any(|s| s.trimmed), "the comparison reached readings without lists");
    assert_eq!(old.len(), new.readings.len());
    for (a, b) in old.iter().zip(&new.readings) {
        assert_eq!(*a, Snapshot::clone(&new.whole(b).unwrap()), "every field of every reading");
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_refresh_writes_the_new_list_and_the_totals_and_nothing_else() {
    let d = dir("delta");
    let (mut h, mut player) = saved(&d, DETAILED_PER_SERIES);
    let before: HashMap<String, Vec<u8>> = names(&d.join(ITEMS)).into_iter().map(|n| (n.clone(), std::fs::read(d.join(ITEMS).join(n)).unwrap())).collect();
    #[cfg(unix)]
    let inodes = |d: &Path| -> HashMap<String, u64> {
        use std::os::unix::fs::MetadataExt as _;
        names(d).into_iter().map(|n| (n.clone(), std::fs::metadata(d.join(n)).unwrap().ino())).collect()
    };
    #[cfg(unix)]
    let old_inodes = inodes(&d.join(ITEMS));
    h.push(Arc::new(player.next()));
    assert!(h.save());
    let after = names(&d.join(ITEMS));
    assert_eq!(after.len(), DETAILED_PER_SERIES, "the oldest list made room for the new one");
    assert_eq!(after.iter().filter(|n| !before.contains_key(*n)).count(), 1);
    #[cfg(unix)]
    assert!(inodes(&d.join(ITEMS)).iter().all(|(n, i)| old_inodes.get(n).is_none_or(|old| old == i)), "no other list was written again");
    assert!(h.readings.iter().all(|r| r.snap.items.is_empty() && r.unvalued.is_empty()), "saved lists do not stay in memory");
    // A start reads the totals alone.
    std::fs::remove_dir_all(d.join(ITEMS)).unwrap();
    assert_eq!(load(d.clone()).0.readings, h.readings);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_refresh_that_loses_the_connection_is_kept_as_partial_and_compared_with_nothing() {
    let d = dir("partial");
    let (mut h, mut player) = saved(&d, 2);
    let mut partial = snapshot(LEAGUE, &reading_for_tests(&[2]), &prices_for_tests());
    partial.snap.taken_at = player.next().snap.taken_at;
    assert!(partial.incomplete());
    h.push(Arc::new(partial.clone()));
    assert!(h.save());
    let (h, _) = load(d.clone());
    assert_eq!(*h.whole(&h.readings[2]).unwrap(), partial);
    let (view, _) = shown(&h, LEAGUE, &ViewQuery::default());
    assert!(view.partial && view.changes.is_empty() && view.delta.is_empty() && !view.gaps.is_empty());
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn both_limits_hold_for_each_account_and_league() {
    let d = dir("limits");
    let (mut h, _) = load(d.clone());
    let mut player = Player::new();
    for n in 0..KEPT_PER_SERIES + 5 {
        h.push(Arc::new(player.of("Exile#1234", LEAGUE)));
        if n % 100 == 0 {
            h.push(Arc::new(player.of("Other#0001", LEAGUE)));
        }
    }
    assert!(h.save());
    let (h, _) = load(d.clone());
    let count = |account: &str| {
        let of: Vec<_> = h.readings.iter().filter(|r| r.snap.account.as_deref() == Some(account)).collect();
        (of.len(), of.iter().filter(|r| r.items_file.is_some()).count())
    };
    assert_eq!((count("Exile#1234"), count("Other#0001")), ((KEPT_PER_SERIES, DETAILED_PER_SERIES), (5, 5)));
    assert_eq!(names(&d.join(ITEMS)).len(), DETAILED_PER_SERIES + 5);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_single_file_is_taken_over_whole_and_left_in_place() {
    let d = dir("whole");
    let mut old = Vec::new();
    let mut player = Player::new();
    for _ in 0..DETAILED_PER_SERIES + 4 {
        old_push(&mut old, player.next());
    }
    // Two readings of one second are two readings.
    let mut twin = old[old.len() - 1].clone();
    twin.snap.total_chaos += 1.0;
    old.push(twin);
    let bytes = serde_json::to_vec(&old).unwrap();
    std::fs::write(d.join(WHOLE), &bytes).unwrap();
    let (mut h, unsaved) = load(d.clone());
    assert!(unsaved);
    // Shown before it is saved, and the same after.
    assert_eq!(h.readings.iter().map(|r| Snapshot::clone(r)).collect::<Vec<_>>(), old);
    assert!(h.save());
    let (h, unsaved) = load(d.clone());
    assert!(!unsaved, "taken over once");
    assert_eq!(h.readings.iter().map(|r| Snapshot::clone(&h.whole(r).unwrap())).collect::<Vec<_>>(), old);
    assert_eq!(std::fs::read(d.join(WHOLE)).unwrap(), bytes);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn both_older_shapes_are_taken_over() {
    // From before readings recorded their coverage.
    let d = dir("earliest");
    let text = r#"[{"taken_at":1000,"league":"Standard","chaos":900.0,"chaos_per_divine":200.0,"tabs":[["Currency",675.0]],"top":[{"name":"Divine Orb","count":3,"chaos":600.0,"tab":"Currency","icon":null}],"unvalued":12},
                   {"taken_at":2000,"league":"Standard","chaos":80.0,"chaos_per_divine":null,"tabs":[],"top":[],"unvalued":0,"missing_tabs":4}]"#;
    std::fs::write(d.join(EARLIEST), text).unwrap();
    let expected: Vec<Snapshot> = serde_json::from_str::<Vec<Legacy>>(text).unwrap().into_iter().map(Snapshot::from).collect();
    let (mut h, unsaved) = load(d.clone());
    assert!(unsaved && h.save());
    let (h, unsaved) = load(d.clone());
    assert!(!unsaved);
    assert_eq!(h.readings.iter().map(|r| Snapshot::clone(r)).collect::<Vec<_>>(), expected);
    assert_eq!(std::fs::read_to_string(d.join(EARLIEST)).unwrap(), text);
    assert!(names(&d.join(ITEMS)).is_empty(), "these never had lists");
    // From before the single file's readings had an account, a coverage and unpriced items.
    let d2 = dir("sparse");
    std::fs::write(d2.join(EARLIEST), text).unwrap();
    std::fs::write(d2.join(WHOLE), r#"[{"snap":{"taken_at":3000,"league":"Standard","total_chaos":5.0,"total_divine":null,"tabs":[],"top":[]}}]"#).unwrap();
    let (mut h, _) = load(d2.clone());
    assert!(h.save());
    let (h, _) = load(d2.clone());
    assert_whole_totals(&h, &[(3_000, 5.0)]);
    let _ = std::fs::remove_dir_all(d);
    let _ = std::fs::remove_dir_all(d2);
}

fn assert_whole_totals(h: &History, expected: &[(u64, f64)]) {
    assert_eq!(h.readings.iter().map(|r| (r.snap.taken_at, r.snap.total_chaos)).collect::<Vec<_>>(), expected);
}

/// A crash after each step of a save, as the files it leaves.
#[test]
fn a_crash_at_any_step_of_a_save_loses_nothing_that_was_saved() {
    let (d, after, crash) = (dir("crash-before"), dir("crash-after"), dir("crash"));
    let (h, mut player) = saved(&d, DETAILED_PER_SERIES);
    let old: Vec<u64> = h.readings.iter().map(|r| r.snap.taken_at).collect();
    copy_dir(&d, &after);
    let (mut h, _) = load(after.clone());
    h.push(Arc::new(player.next()));
    assert!(h.save());
    let all: Vec<u64> = h.readings.iter().map(|r| r.snap.taken_at).collect();
    let new_id = h.last_id;
    let new_list = std::fs::read(item_path(&after, new_id)).unwrap();
    let new_totals = std::fs::read(after.join(TOTALS)).unwrap();
    let tmp = |name: &str| format!("{name}.tmp");
    let steps: [(&str, bool, &dyn Fn()); 6] = [
        ("half of the list", false, &|| std::fs::write(crash.join(ITEMS).join(tmp(&format!("{new_id}.json"))), &new_list[..new_list.len() / 2]).unwrap()),
        ("the list", true, &|| {
            std::fs::remove_file(crash.join(ITEMS).join(tmp(&format!("{new_id}.json")))).unwrap();
            std::fs::write(item_path(&crash, new_id), &new_list).unwrap();
        }),
        ("half of the totals", true, &|| std::fs::write(crash.join(tmp(TOTALS)), &new_totals[..new_totals.len() / 2]).unwrap()),
        ("no backup of the totals", true, &|| {
            let _ = std::fs::remove_file(crash.join(format!("{TOTALS}.bak")));
        }),
        ("the totals", true, &|| std::fs::write(crash.join(TOTALS), &new_totals).unwrap()),
        ("the oldest list removed", true, &|| std::fs::remove_file(item_path(&crash, 1)).unwrap()),
    ];
    copy_dir(&d, &crash);
    for (step, new_kept, apply) in steps {
        apply();
        // Each start works on a copy: the next step continues from the crash, not from it.
        let start = dir("crash-start");
        copy_dir(&crash, &start);
        let (mut h, unsaved) = load(start.clone());
        assert!(!unsaved, "{step}");
        assert_whole(&h, if new_kept { &all } else { &old });
        // And the next save works, and leaves the lists of the newest thirty and nothing else.
        h.push(Arc::new(player.next()));
        assert!(h.save(), "{step}");
        let (h, _) = load(start.clone());
        assert_eq!(h.readings.len(), if new_kept { all.len() } else { old.len() } + 1, "{step}");
        assert_eq!(names(&start.join(ITEMS)).len(), DETAILED_PER_SERIES, "{step}: {:?}", names(&start.join(ITEMS)));
        assert!(h.readings.iter().rev().take(DETAILED_PER_SERIES).all(|r| h.whole(r).is_some_and(|w| !w.snap.items.is_empty())), "{step}");
        let _ = std::fs::remove_dir_all(start);
    }
    for d in [d, after, crash] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// A save that fails (a full disk, a folder that cannot be written) at each step.
#[test]
fn a_save_that_fails_is_reported_and_made_good_by_the_next() {
    let (d, d2) = (dir("fail"), dir("fail-totals"));
    let (mut h, mut player) = saved(&d, 3);
    copy_dir(&d, &d2);
    // A folder in the place of the temporary file fails for root too.
    let block = item_path(&d, h.last_id + 1).with_extension("json.tmp");
    std::fs::create_dir(&block).unwrap();
    h.push(Arc::new(player.next()));
    assert!(!h.save());
    // The status list is shared with the tests running beside this one, which clear the row
    // when they save.
    let reported = |h: &mut History, key: &str, there: bool| (0..500).any(|_| h.save() != there && status::all().iter().any(|e| e.key == key) == there);
    assert!(reported(&mut h, ITEMS_SAVE, true), "a list that is not saved is reported");
    assert_eq!(h.whole(&h.readings[3]).unwrap().snap.items.len(), h.readings[3].snap.items.len());
    assert!(!h.readings[3].snap.items.is_empty(), "it stays in memory");
    let (crashed, _) = load(d.clone());
    assert_eq!((crashed.readings.len(), crashed.readings[3].trimmed), (4, true), "its totals were saved all the same");
    std::fs::remove_dir(&block).unwrap();
    // A crash right after the list was written at last: the next start puts the two together.
    let crash = dir("fail-crash");
    copy_dir(&d, &crash);
    store::save(&item_path(&crash, h.last_id + 1), &*h.readings[3], true).unwrap();
    let (crashed, _) = load(crash.clone());
    assert_whole(&crashed, &h.readings.iter().map(|r| r.snap.taken_at).collect::<Vec<_>>());
    assert!(!crashed.readings[3].trimmed);
    let _ = std::fs::remove_dir_all(crash);
    assert!(h.save());
    assert!(reported(&mut h, ITEMS_SAVE, false), "and no longer once it is");
    let times: Vec<u64> = h.readings.iter().map(|r| r.snap.taken_at).collect();
    assert_whole(&load(d.clone()).0, &times);

    // The totals: the list is on disk, and found by a start that does not know of it.
    let (mut h, _) = load(d2.clone());
    let block = d2.join(format!("{TOTALS}.tmp"));
    std::fs::create_dir(&block).unwrap();
    for _ in 0..2 {
        h.push(Arc::new(player.next()));
        assert!(!h.save());
    }
    assert!(reported(&mut h, &format!("state.{TOTALS}.save"), true));
    let times: Vec<u64> = h.readings.iter().map(|r| r.snap.taken_at).collect();
    assert_eq!(times.len(), 5);
    assert_whole(&h, &times);
    assert_whole(&load(d2.clone()).0, &times);
    std::fs::remove_dir(&block).unwrap();
    assert!(h.save());
    assert_whole(&load(d2.clone()).0, &times);
    for d in [d, d2] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn taking_over_starts_again_after_a_crash_or_a_full_disk() {
    let d = dir("half");
    let mut player = Player::new();
    let old: Vec<Snapshot> = (0..6).map(|_| player.next()).collect();
    std::fs::write(d.join(WHOLE), serde_json::to_vec(&old).unwrap()).unwrap();
    let (mut h, _) = load(d.clone());
    // The third list cannot be written.
    let block = item_path(&d, 3).with_extension("json.tmp");
    std::fs::create_dir_all(&block).unwrap();
    assert!(!h.save());
    assert!(!d.join(TOTALS).exists(), "no totals that would pass for the whole history");
    let same = |h: &History| assert_eq!(h.readings.iter().map(|r| Snapshot::clone(&h.whole(r).unwrap())).collect::<Vec<_>>(), old);
    same(&h);
    std::fs::remove_dir(&block).unwrap();
    let (mut h, unsaved) = load(d.clone());
    assert!(unsaved);
    same(&h);
    assert!(h.save());
    let (h, unsaved) = load(d.clone());
    assert!(!unsaved);
    same(&h);
    assert_eq!(names(&d.join(ITEMS)).len(), 6);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_missing_or_damaged_list_leaves_the_totals() {
    let d = dir("lost");
    let (h, mut player) = saved(&d, 4);
    let totals: Vec<(u64, f64)> = h.readings.iter().map(|r| (r.snap.taken_at, r.snap.total_chaos)).collect();
    let id = |n: usize| h.readings[n].items_file.unwrap();
    std::fs::remove_file(item_path(&d, id(0))).unwrap();
    std::fs::write(item_path(&d, id(1)), "{ not json").unwrap();
    // The list of another reading in its place is not shown as its own.
    std::fs::copy(item_path(&d, id(3)), item_path(&d, id(2))).unwrap();
    let (mut h, _) = load(d.clone());
    assert_whole_totals(&h, &totals);
    for n in 0..3 {
        let r = h.readings[n].clone();
        assert!(h.whole(&r).is_none());
        h.forget_items(r.items_file.unwrap());
        // From here on it is like any reading that keeps its totals only, and is not read again.
        assert!(h.readings[n].trimmed && h.readings[n].items_file.is_none());
    }
    let kept = names(&d.join(ITEMS));
    assert_eq!(kept.iter().filter(|n| n.contains(".json.bad-")).count(), 2, "what cannot be used is moved aside: {kept:?}");
    let v = stash_view_with(&h.readings.iter().map(|r| &**r).collect::<Vec<_>>(), &ViewQuery::default(), 9_000, &|_, _| panic!("nothing to compare"));
    assert!(v.changes_note.contains("Only the totals"), "{}", v.changes_note);
    assert_eq!(v.history.len(), 4);
    // The next save remembers it, and keeps the damaged files.
    h.push(Arc::new(player.next()));
    assert!(h.save());
    let (h, _) = load(d.clone());
    assert_eq!(h.readings.iter().map(|r| r.trimmed).collect::<Vec<_>>(), [true, true, true, false, false]);
    assert_eq!(names(&d.join(ITEMS)).iter().filter(|n| n.contains(".json.bad-")).count(), 2);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn damaged_totals_come_back_from_the_backup_and_the_lists() {
    let d = dir("totals");
    let (mut h, mut player) = saved(&d, 4);
    h.push(Arc::new(player.next()));
    assert!(h.save());
    let times: Vec<u64> = h.readings.iter().map(|r| r.snap.taken_at).collect();
    std::fs::write(d.join(TOTALS), "{ not json").unwrap();
    // The backup lacks the newest reading; its list has it.
    assert_whole(&load(d.clone()).0, &times);
    // Without a backup, every reading with a list is found again, start after start.
    std::fs::write(d.join(TOTALS), "{ not json").unwrap();
    std::fs::remove_file(d.join(format!("{TOTALS}.bak"))).unwrap();
    for _ in 0..2 {
        assert_whole(&load(d.clone()).0, &times);
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn what_an_older_version_added_meanwhile_is_taken_in() {
    let d = dir("back");
    let mut player = Player::new();
    let mut old: Vec<Snapshot> = (0..3).map(|_| player.next()).collect();
    std::fs::write(d.join(WHOLE), serde_json::to_vec(&old).unwrap()).unwrap();
    let (mut h, _) = load(d.clone());
    let ours = player.next();
    h.push(Arc::new(ours.clone()));
    assert!(h.save());
    // Back to the older version, which knows its own file only, and then to this one.
    let theirs = player.next();
    old.push(theirs.clone());
    std::fs::write(d.join(WHOLE), serde_json::to_vec(&old).unwrap()).unwrap();
    let (mut h, unsaved) = load(d.clone());
    assert!(unsaved && h.save());
    old.insert(3, ours);
    let (h, unsaved) = load(d.clone());
    assert!(!unsaved);
    assert_eq!(h.readings.iter().map(|r| Snapshot::clone(&h.whole(r).unwrap())).collect::<Vec<_>>(), old);
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn no_account_or_league_reaches_a_file_name() {
    let d = dir("names").join("state");
    let (mut h, _) = load(d.clone());
    let mut player = Player::new();
    let odd = [("../../evil#1", LEAGUE), ("a/b#1", "../x"), ("a_b#1", "..\\x"), ("A_B#1", "CON"), ("a_b#1", ""), ("a\0b", "\n")];
    for (account, league) in odd {
        h.push(Arc::new(player.of(account, league)));
    }
    assert!(h.save());
    assert_eq!(names(&d.join(ITEMS)), ["1.json", "2.json", "3.json", "4.json", "5.json", "6.json"]);
    assert_eq!(names(d.parent().unwrap()), ["state"]);
    let (h, _) = load(d.clone());
    for (r, (account, league)) in h.readings.iter().zip(odd) {
        let whole = h.whole(r).unwrap();
        assert_eq!((whole.snap.account.as_deref(), whole.snap.league.as_str()), (Some(account), league));
        assert!(!whole.snap.items.is_empty());
    }
    let _ = std::fs::remove_dir_all(d.parent().unwrap());
}

#[cfg(unix)]
#[test]
fn only_the_owner_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt as _;
    let d = dir("mode");
    saved(&d, 2);
    for f in [d.join(TOTALS), item_path(&d, 1), item_path(&d, 2)] {
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600, "{}", f.display());
    }
    let _ = std::fs::remove_dir_all(d);
}

/// A small reading, for the tests that make hundreds.
fn small() -> Snapshot {
    let mut b = Player::new().base;
    b.snap.items.truncate(3);
    b
}

fn at(b: &Snapshot, t: u64) -> Snapshot {
    let mut s = b.clone();
    s.snap.taken_at = t;
    s.snap.total_chaos = t as f64;
    s.snap.items[0].count = t as u32;
    s
}

fn times(h: &History) -> Vec<u64> {
    h.readings.iter().map(|r| r.snap.taken_at).collect()
}

fn write_whole(d: &Path, old: &[Snapshot]) {
    std::fs::write(d.join(WHOLE), serde_json::to_vec(old).unwrap()).unwrap();
}

/// The PC clock was ahead for one reading, then corrected. The player tries the older version
/// once and comes back.
#[test]
fn clock_back_then_downgrade_and_upgrade_keeps_the_newest_reading_newest() {
    let (d, b) = (dir("clock"), small());
    let mut old = vec![at(&b, 1000)];
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    h.push(Arc::new(at(&b, 900_000)));
    h.push(Arc::new(at(&b, 2000)));
    assert!(h.save());
    assert_eq!(times(&History::load(d.clone())), [1000, 900_000, 2000]);
    old.push(at(&b, 3000));
    write_whole(&d, &old);
    let h = History::load(d.clone());
    assert_ne!(h.readings.last().unwrap().snap.taken_at, 900_000, "order {:?}", times(&h));
}

/// More than thirty readings after the clock was corrected: whose lists are dropped?
#[test]
fn clock_back_then_downgrade_does_not_delete_the_newest_lists() {
    let (d, b) = (dir("clock-lists"), small());
    let mut old = vec![at(&b, 1000)];
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    for n in 0..30 { h.push(Arc::new(at(&b, 900_000 + n))); }
    for n in 0..10 { h.push(Arc::new(at(&b, 2000 + n))); }
    assert!(h.save());
    assert!(!h.readings.last().unwrap().trimmed);
    old.push(at(&b, 1500));
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    assert!(h.save());
    let lost: Vec<u64> = h.readings.iter().filter(|r| (2000..2010).contains(&r.snap.taken_at) && r.trimmed).map(|r| r.snap.taken_at).collect();
    assert!(lost.is_empty(), "lists deleted of the ten newest readings: {lost:?}");
}

/// The same reordering without a downgrade: quit or crash in the middle of the first conversion.
#[test]
fn conversion_cut_short_keeps_the_order() {
    let b = small();
    let old: Vec<Snapshot> = [1000, 900_000, 2000, 2600].iter().map(|t| at(&b, *t)).collect();
    let full = dir("cut-full");
    write_whole(&full, &old);
    let mut h = History::load(full.clone());
    assert!(h.save());
    for k in 0..=4u64 {
        let d = dir("cut");
        write_whole(&d, &old);
        std::fs::create_dir_all(d.join(ITEMS)).unwrap();
        for id in 1..=k { std::fs::copy(item_path(&full, id), item_path(&d, id)).unwrap(); }
        let mut h = History::load(d.clone());
        assert!(h.save());
        assert_eq!(times(&History::load(d.clone())), [1000, 900_000, 2000, 2600], "after {k} lists");
    }
}

/// Random saves, crashes at every kind of point, failed writes, damaged totals and trips to the
/// older version. The clock is put back now and then; there are readings of three series. The order
/// must be that of adding them.
#[test]
fn random_life() {
    let b = small();
    for seed in 1..=25u64 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rnd = move |n: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x % n };
        let (d, tmp) = (dir("life"), dir("life-tmp"));
        let mut t = 1000_u64;
        let mut serial = 0.0;
        let mut old: Vec<Snapshot> = Vec::new();
        let mut all: Vec<Snapshot> = Vec::new();
        let mut make = |rnd: &mut dyn FnMut(u64) -> u64| {
            t = if rnd(5) == 0 { t.saturating_sub(rnd(900)).max(1) } else { t + 1 + rnd(50) };
            let mut s = at(&b, t);
            // Amounts are not whole numbers, and tell the readings of one second apart.
            serial += 1.0;
            s.snap.total_chaos = serial * 1234.567 / 7.3 + 0.1 / serial;
            s.snap.league = ["A", "A", "A", "B"][rnd(4) as usize].into();
            if rnd(6) == 0 { s.snap.account = Some("Other#1".into()); }
            s
        };
        for _ in 0..rnd(38) { let s = make(&mut rnd); all.push(s.clone()); old.push(s); }
        if !old.is_empty() { write_whole(&d, &old); }
        let mut h = History::load(d.clone());
        let mut log = Vec::new();
        for _ in 0..25 {
            let op = rnd(9);
            log.push(op);
            match op {
                0..=2 => { let s = make(&mut rnd); all.push(s.clone()); h.push(Arc::new(s)); assert!(h.save()); }
                3 => { // the disk refuses a list, or the totals; then it recovers
                    let block = if rnd(2) == 0 { d.join(format!("{TOTALS}.tmp")) } else { item_path(&d, h.last_id + 1).with_extension("json.tmp") };
                    let _ = std::fs::remove_file(&block);
                    std::fs::create_dir_all(&block).unwrap();
                    let s = make(&mut rnd); all.push(s.clone()); h.push(Arc::new(s));
                    assert!(!h.save());
                    std::fs::remove_dir(&block).unwrap();
                    assert!(h.save());
                }
                4 => { // the older version adds readings
                    if h.taking_over() { continue }
                    for _ in 0..=rnd(3) { let s = make(&mut rnd); all.push(s.clone()); old.push(s); }
                    write_whole(&d, &old);
                    h = History::load(d.clone());
                }
                5 | 6 => { // a crash in a save (a conversion too, when one is pending)
                    copy_dir(&d, &tmp);
                    let mut g = h.clone();
                    g.dir = tmp.clone();
                    let s = make(&mut rnd); g.push(Arc::new(s.clone()));
                    assert!(g.save());
                    let had: Vec<u64> = item_files(&d).into_iter().filter(|f| f.1.extension().unwrap() == "json").map(|f| f.0).collect();
                    let mut new: Vec<u64> = item_files(&tmp).into_iter().map(|f| f.0).filter(|i| !had.contains(i)).collect();
                    new.sort_unstable();
                    let stop = rnd(new.len() as u64 + 3) as usize;
                    std::fs::create_dir_all(d.join(ITEMS)).unwrap();
                    for id in new.iter().take(stop) { std::fs::copy(item_path(&tmp, *id), item_path(&d, *id)).unwrap(); }
                    if stop < new.len() { std::fs::write(item_path(&d, new[stop]).with_extension("json.tmp"), "{\"sn").unwrap(); }
                    if stop > new.len() {
                        let _ = std::fs::copy(d.join(TOTALS), d.join(format!("{TOTALS}.bak")));
                        std::fs::copy(tmp.join(TOTALS), d.join(TOTALS)).unwrap();
                    }
                    if stop >= new.len() { all.push(s); }
                    h = History::load(d.clone());
                }
                7 => { // damaged totals with a backup
                    if h.taking_over() || !d.join(format!("{TOTALS}.bak")).exists() { continue }
                    std::fs::write(d.join(TOTALS), "{").unwrap();
                    h = History::load(d.clone());
                }
                _ => { if !h.taking_over() { h = History::load(d.clone()); } }
            }
            let of = |s: &Snapshot| (s.snap.taken_at, s.snap.league.clone(), s.snap.account.clone(), s.snap.total_chaos);
            assert_eq!(h.readings.iter().map(|r| of(r)).collect::<Vec<_>>(), all.iter().map(of).collect::<Vec<_>>(), "seed {seed} {log:?}");
            // Each series' newest thirty have their own list (less one list per damaged-totals trip,
            // which the backup still names).
            let mut seen: HashMap<_, usize> = HashMap::new();
            for r in h.readings.iter().rev() {
                let n = seen.entry((r.snap.league.clone(), r.snap.account.clone())).or_default();
                *n += 1;
                if *n <= DETAILED_PER_SERIES && !r.trimmed {
                    let w = h.whole(r).unwrap_or_else(|| panic!("list gone: seed {seed} {log:?} at {} nth {n}", r.snap.taken_at));
                    assert_eq!(w.snap.items[0].count, r.snap.taken_at as u32);
                } else if *n <= DETAILED_PER_SERIES { panic!("trimmed: seed {seed} {log:?} nth {n}"); }
            }
        }
    }
}

/// The older version adds readings, one of them in the very second of the last one taken over.
#[test]
fn a_second_that_comes_twice_hides_nothing_an_older_version_added() {
    let (d, b) = (dir("twice"), small());
    let mut old = vec![at(&b, 1_000), at(&b, 2_000)];
    write_whole(&d, &old);
    assert!(History::load(d.clone()).save());
    let mut twin = at(&b, 2_000);
    twin.snap.total_chaos = 77.0;
    old.extend([at(&b, 1_500), twin]);
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    assert!(h.save());
    assert_eq!(times(&History::load(d.clone())), [1_000, 2_000, 1_500, 2_000]);
    let _ = std::fs::remove_dir_all(d);
}

/// Readings the limits dropped are still in the older version's file, and do not come back as
/// the newest ones when it has run again.
#[test]
fn what_the_limits_dropped_stays_dropped_after_a_downgrade() {
    let (d, b) = (dir("dropped"), small());
    let mut old: Vec<Snapshot> = (0..20).map(|n| at(&b, 1_000 + n)).collect();
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    for n in 0..KEPT_PER_SERIES as u64 {
        h.push(Arc::new(at(&b, 5_000 + n)));
    }
    assert!(h.save());
    old.push(at(&b, 3_000));
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    assert!(h.save());
    let expected: Vec<u64> = (5_001..5_000 + KEPT_PER_SERIES as u64).chain([3_000]).collect();
    assert_eq!(times(&History::load(d.clone())), expected);
    let _ = std::fs::remove_dir_all(d);
}

/// `n` readings taken over and one of ours.
fn setup(name: &str, n: u64) -> (PathBuf, Snapshot, Vec<Snapshot>) {
    let (d, b) = (dir(name), small());
    let old: Vec<Snapshot> = (1..=n).map(|t| at(&b, t * 1000)).collect();
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    h.push(Arc::new(at(&b, 50_000)));
    assert!(h.save());
    (d, b, old)
}

/// The readings after another start and save.
fn again(d: &Path) -> Vec<u64> {
    let mut h = History::load(d.to_owned());
    h.save();
    times(&History::load(d.to_owned()))
}

#[test]
fn old_file_replaced_by_its_bak_then_restored() {
    let (d, _, old) = setup("bak", 3);
    write_whole(&d, &old[..2]);
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000]);
    write_whole(&d, &old);
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000]);
}

#[test]
fn old_file_damaged_with_bak_then_put_back() {
    let (d, _, old) = setup("dmg", 3);
    std::fs::write(d.join(format!("{WHOLE}.bak")), serde_json::to_vec(&old[..2]).unwrap()).unwrap();
    std::fs::write(d.join(WHOLE), "[{").unwrap();
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000]);
    write_whole(&d, &old);
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000]);
}

#[test]
fn an_older_version_that_ran_past_its_limit_is_taken_over() {
    // Another series keeps early readings in front; the other series ran past 400.
    let (d, b) = (dir("gone"), small());
    let hc = |t| { let mut s = at(&b, t); s.snap.league = "Hardcore".into(); s };
    let mut old = vec![hc(10), hc(20), at(&b, 1000)];
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    h.push(Arc::new(hc(30)));
    assert!(h.save());
    for n in 0..405 { old.push(at(&b, 100_000 + n)); }
    old.retain(|s| s.snap.league == "Hardcore" || s.snap.taken_at >= 100_005);
    let l = old.len(); for s in &mut old[2..l - 30] { *s = s.without_items(None); }
    write_whole(&d, &old);
    let mut want = vec![10, 20, 30]; want.extend(100_005..100_405);
    assert_eq!(again(&d), want);
    assert_eq!(again(&d), want);
    let h = History::load(d.clone());
    assert_eq!(h.readings.iter().filter(|r| !r.trimmed && h.whole(r).is_some()).count(), 33);
}

/// The older file is at its limit, so its count no longer says where the last one taken over was.
#[test]
fn a_second_repeated_at_the_older_limit_hides_nothing() {
    let (d, b) = (dir("rep"), small());
    let mut old: Vec<Snapshot> = (0..400).map(|n| at(&b, 1000 + n)).collect();
    write_whole(&d, &old);
    assert!(History::load(d.clone()).save());
    // Two readings by the older version; the clock was put back, the second one is in the
    // same second as the last one taken over.
    old.drain(..2);
    old.push(at(&b, 700));
    let mut twin = at(&b, 1399);
    twin.snap.total_chaos = 77.0;
    old.push(twin);
    write_whole(&d, &old);
    assert_eq!(again(&d)[397..], [1398, 1399, 700, 1399][1..]);
}

#[test]
fn a_second_repeated_before_any_take_over_hides_nothing() {
    let (d, b) = (dir("rep2"), small());
    let mut h = History::load(d.clone());
    h.push(Arc::new(at(&b, 1000)));
    assert!(h.save());
    let mut twin = at(&b, 1000);
    twin.snap.total_chaos = 77.0;
    write_whole(&d, &[at(&b, 900), twin]);
    assert_eq!(again(&d), [1000, 900, 1000]);
}

/// Long use of this version, then a trip to the older one whose damaged file came back from its
/// backup, which lacks its last reading.
#[test]
fn a_backup_of_the_older_file_after_the_limit_brings_nothing_back() {
    let (d, b) = (dir("res"), small());
    let old: Vec<Snapshot> = (0..30).map(|n| at(&b, 1000 + n)).collect();
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    for n in 0..400 { h.push(Arc::new(at(&b, 5000 + n))); }
    assert!(h.save());
    let mut theirs = old[..29].to_vec();
    theirs.push(at(&b, 9000));
    write_whole(&d, &theirs);
    again(&d);
    let h = History::load(d.clone());
    let back = h.readings.iter().filter(|r| r.snap.taken_at < 5000).count();
    let lists = h.readings.iter().filter(|r| (5370..5400).contains(&r.snap.taken_at) && !r.trimmed).count();
    let ours = h.readings.iter().filter(|r| (5000..5400).contains(&r.snap.taken_at)).count();
    assert_eq!((back, lists, ours), (0, 29, 399), "(dropped readings back, our newest lists left, our readings left)");
}

/// A comparison reads a list from its copy of the history while a save removes that list.
#[test]
fn a_list_a_save_removed_meanwhile_is_not_reported() {
    let d = dir("removed");
    let (mut h, mut player) = saved(&d, DETAILED_PER_SERIES);
    let mut before = h.clone();
    let oldest = before.readings[0].clone();
    h.push(Arc::new(player.next()));
    assert!(h.save());
    assert!(h.readings[0].trimmed);
    let lost = before.try_whole(&oldest).unwrap_err();
    assert!(!h.lose(&lost), "the history does not name it any more");
    // One it does name is reported, once, and that reading keeps its totals.
    assert!(before.lose(&lost));
    assert!(before.readings[0].trimmed && before.readings[0].items_file.is_none());
    assert!(!before.lose(&lost));
}

/// Both versions in turn, past the 400 limit, each with its own limits.
#[test]
fn long_life_past_the_limit() {
    let (d, b) = (dir("long"), small());
    let (mut all, mut old): (Vec<Snapshot>, Vec<Snapshot>) = (Vec::new(), Vec::new());
    let mut t = 500_000u64;
    let mut n = 0u64;
    let mut next = |all: &mut Vec<Snapshot>| { n += 1; t = if n.is_multiple_of(37) { t - 3000 } else { t + (n % 3) * 60 }; let mut s = at(&b, t); s.snap.total_chaos = n as f64; s.snap.items[0].count = n as u32; all.push(s.clone()); s };
    for round in 0..8 {
        let k = [120, 90, 3, 200, 60, 410, 5, 40][round];
        for _ in 0..k { let s = next(&mut all); old.push(s); let l = old.len(); if l > 400 { old.remove(0); } let l = old.len(); if l > 30 { old[l - 31] = old[l - 31].without_items(None); } }
        write_whole(&d, &old);
        let mut h = History::load(d.clone());
        assert!(h.save());
        for _ in 0..[45, 200, 1, 0, 33, 7, 380, 2][round] { h.push(Arc::new(next(&mut all))); }
        assert!(h.save());
        let h = History::load(d.clone());
        let got: Vec<f64> = h.readings.iter().map(|r| r.snap.total_chaos).collect();
        let want: Vec<f64> = all[all.len().saturating_sub(400)..].iter().map(|r| r.snap.total_chaos).collect();
        assert_eq!(got, want, "round {round}");
        for r in h.readings.iter().rev().take(30) { assert_eq!(h.whole(r).unwrap().snap.items[0].count, r.snap.total_chaos as u32, "round {round}"); }
    }
}

/// The older file and its backup, byte for byte and with their times and modes.
fn older_files(d: &Path) -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
    let all = names(d).into_iter().filter(|n| n.starts_with(WHOLE) || n.starts_with(EARLIEST));
    all.map(|n| (n.clone(), std::fs::read(d.join(&n)).unwrap_or_default(), std::fs::metadata(d.join(&n)).unwrap().modified().unwrap())).collect()
}

#[test]
fn a_damaged_older_file_is_left_alone_and_taken_in_once_it_is_whole() {
    for (file, damage) in [(WHOLE, "[{"), (WHOLE, " "), (WHOLE, "[null]"), (EARLIEST, "{")] {
        let (d, b) = (dir("older-damaged"), small());
        std::fs::write(d.join(file), damage).unwrap();
        let before = older_files(&d);
        let (mut h, unsaved) = load(d.clone());
        assert!(!unsaved && h.readings.is_empty());
        for t in 0..DETAILED_PER_SERIES as u64 {
            h.push(Arc::new(at(&b, 50_000 + t)));
        }
        assert!(h.save());
        assert!(!load(d.clone()).1, "nothing new to convert");
        assert_eq!(older_files(&d), before, "{file} is neither moved nor written");
        // Repaired: its readings are older than ours, which lose neither list nor place.
        std::fs::remove_file(d.join(file)).unwrap();
        write_whole(&d, &[at(&b, 1_000), at(&b, 2_000)]);
        let before = older_files(&d);
        let ours: Vec<u64> = (50_000..50_000 + DETAILED_PER_SERIES as u64).collect();
        assert_eq!(again(&d), [vec![1_000, 2_000], ours].concat());
        let h = load(d.clone()).0;
        assert!(h.readings[2..].iter().all(|r| h.whole(r).is_some_and(|w| !w.snap.items.is_empty())));
        assert_eq!(older_files(&d), before);
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn the_backup_of_a_damaged_older_file_is_used_and_neither_is_touched() {
    let (d, b) = (dir("older-bak"), small());
    let old: Vec<Snapshot> = (1..=3).map(|t| at(&b, t * 1000)).collect();
    std::fs::write(d.join(format!("{WHOLE}.bak")), serde_json::to_vec(&old[..2]).unwrap()).unwrap();
    std::fs::write(d.join(WHOLE), "[{").unwrap();
    let before = older_files(&d);
    for _ in 0..2 {
        assert_eq!(again(&d), [1000, 2000]);
    }
    assert!(!load(d.clone()).1, "converted once");
    assert_eq!(older_files(&d), before);
    let _ = std::fs::remove_dir_all(d);
}

#[cfg(unix)]
#[test]
fn an_older_file_that_may_not_be_read_is_tried_again() {
    use std::os::unix::fs::PermissionsExt as _;
    let (d, b) = (dir("older-mode"), small());
    write_whole(&d, &[at(&b, 1_000)]);
    let mode = |m| std::fs::set_permissions(d.join(WHOLE), std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if std::fs::read(d.join(WHOLE)).is_err() {
        assert!(again(&d).is_empty());
        assert_eq!(names(&d).iter().filter(|n| n.starts_with(WHOLE)).count(), 1);
        // Only its mode changes, not its time.
        mode(0o600);
        assert_eq!(again(&d), [1_000]);
    }
    let _ = std::fs::remove_dir_all(d);
}

/// A value that JSON cannot hold would make a file that no start can read.
#[test]
fn a_reading_that_would_not_read_back_never_replaces_a_good_file() {
    let d = dir("unreadable-back");
    let (mut h, mut player) = saved(&d, 3);
    let before = std::fs::read(d.join(TOTALS)).unwrap();
    let mut odd = player.next();
    odd.snap.total_chaos = f64::INFINITY;
    h.push(Arc::new(odd));
    assert!(!h.save());
    assert_eq!(std::fs::read(d.join(TOTALS)).unwrap(), before);
    assert_eq!(names(&d.join(ITEMS)).len(), 3);
    assert_eq!(load(d.clone()).0.readings.len(), 3);
    let _ = std::fs::remove_dir_all(d);
}
