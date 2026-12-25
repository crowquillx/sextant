//! Adversarial tests of the review of da2c6da.
use super::super::tests::{prices_for_tests, reading_for_tests};
use super::super::*;
use super::*;
use std::collections::HashMap;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sextant-review-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn base() -> Snapshot {
    let mut b = snapshot("Standard", &reading_for_tests(&[]), &prices_for_tests());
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
fn copy_dir(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() { copy_dir(&e.path(), &to.join(e.file_name())) } else { std::fs::copy(e.path(), to.join(e.file_name())).unwrap(); }
    }
}
fn write_whole(d: &Path, old: &[Snapshot]) {
    std::fs::write(d.join(WHOLE), serde_json::to_vec(old).unwrap()).unwrap();
}

/// The PC clock was ahead for one reading, then corrected. The player tries the older version
/// once and comes back.
#[test]
fn clock_back_then_downgrade_and_upgrade_keeps_the_newest_reading_newest() {
    let (d, b) = (dir("clock"), base());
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
    let (d, b) = (dir("clock-lists"), base());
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
    let b = base();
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

/// A comparison that started before a save, with the list that save removes.
#[test]
fn reader_racing_the_sweep() {
    let (d, b) = (dir("race"), base());
    let mut h = History::load(d.clone());
    for n in 0..30 { h.push(Arc::new(at(&b, 1000 + n))); }
    assert!(h.save());
    let reader = h.clone();
    h.push(Arc::new(at(&b, 5000)));
    assert!(h.save());
    assert!(reader.whole(&reader.readings[0]).is_none());
    for r in &reader.readings[1..] { assert!(reader.whole(r).is_some()); }
    // The engine's answer (forget_items on the new history) must not touch another reading.
    let before = h.readings.clone();
    h.forget_items(reader.readings[0].items_file.unwrap());
    assert_eq!(before, h.readings);
}

/// Random saves, crashes at every kind of point, failed writes, damaged totals and trips to the
/// older version. The clock is put back now and then; there are readings of three series. The order
/// must be that of adding them.
#[test]
fn random_life() {
    let b = base();
    let from: u64 = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let messy = std::env::var_os("MESSY").is_some();
    for seed in from..from + 100 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut rnd = move |n: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x % n };
        let (d, tmp) = (dir(&format!("life{from}{messy}")), dir(&format!("life-tmp{from}{messy}")));
        let mut t = 1000_u64;
        let mut serial = 0.0_f64;
        let mut old: Vec<Snapshot> = Vec::new();
        let mut all: Vec<Snapshot> = Vec::new();
        let mut make = |rnd: &mut dyn FnMut(u64) -> u64| {
            t = if rnd(5) == 0 { t.saturating_sub(rnd(900)).max(1) } else { t + 1 + rnd(50) };
            if rnd(6) == 0 { t = t.saturating_sub(1).max(1); }
            let mut s = at(&b, t);
            serial += 1.0;
            s.snap.total_chaos = if messy { serial * 1234.567 / 7.3 + 0.1 / serial } else { serial };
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
            let of = |s: &Snapshot| (s.snap.taken_at, s.snap.league.clone(), s.snap.account.clone(), (s.snap.total_chaos * 1000.0).round() as u64);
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


fn labels(h: &History) -> Vec<u64> { times(h) }
fn setup(name: &str, n: u64) -> (PathBuf, Snapshot, Vec<Snapshot>) {
    let (d, b) = (dir(name), base());
    let old: Vec<Snapshot> = (1..=n).map(|t| at(&b, t * 1000)).collect();
    write_whole(&d, &old);
    let mut h = History::load(d.clone());
    h.push(Arc::new(at(&b, 50_000)));
    assert!(h.save());
    (d, b, old)
}
fn again(d: &Path) -> Vec<u64> { let mut h = History::load(d.to_owned()); h.save(); labels(&History::load(d.to_owned())) }

/// Real amounts are not whole numbers.
#[test]
fn float_conversion_cut_short_makes_no_duplicates() {
    let b = base();
    let mut dup = Vec::new();
    let old: Vec<Snapshot> = (1..=30u64).map(|n| { let mut s = at(&b, n * 1000); s.snap.total_chaos = n as f64 * 1234.567 / 7.3 + 0.1 / n as f64; s.snap.chaos_per_divine = Some(200.0 + n as f64 / 7.0); s }).collect();
    let full = dir("float-full");
    write_whole(&full, &old);
    assert!(History::load(full.clone()).save());
    for k in [1, 10, 30u64] {
        let d = dir("float-cut");
        write_whole(&d, &old);
        std::fs::create_dir_all(d.join(ITEMS)).unwrap();
        for id in 1..=k { std::fs::copy(item_path(&full, id), item_path(&d, id)).unwrap(); }
        let n = again(&d).len();
        if n != 30 { dup.push((k, n)); }
    }
    assert!(dup.is_empty(), "(lists written, readings after; 30 expected): {dup:?}");
}
/// A list written at last after its totals were saved without it.
#[test]
fn float_late_list_makes_no_duplicate() {
    let mut bad = 0;
    for n in 1..=60u64 {
        let (d, b) = (dir("float-late"), base());
        let mut s = at(&b, n * 1000);
        s.snap.total_chaos = n as f64 * 1234.567 / 7.3 + 0.1 / n as f64;
        let mut h = History::load(d.clone());
        let block = item_path(&d, 1).with_extension("json.tmp");
        std::fs::create_dir_all(&block).unwrap();
        h.push(Arc::new(s));
        assert!(!h.save());
        std::fs::remove_dir(&block).unwrap();
        store::save(&item_path(&d, 1), &*h.readings[0], true).unwrap();
        if History::load(d).readings.len() != 1 { bad += 1; }
    }
    assert_eq!(bad, 0, "duplicated in {bad} of 60");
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
fn old_file_damaged_or_empty_without_bak() {
    for junk in ["", "[{", "[]"] {
        let (d, b, mut old) = setup("junk", 3);
        std::fs::write(d.join(WHOLE), junk).unwrap();
        assert_eq!(again(&d), [1000, 2000, 3000, 50_000], "{junk}");
        old = vec![at(&b, 60_000)];
        write_whole(&d, &old);
        assert_eq!(again(&d), [1000, 2000, 3000, 50_000, 60_000], "{junk}");
    }
}
#[test]
fn marker_trimmed_away_by_the_older_version() {
    // Another series keeps early readings in front; the marker's own series ran past 400.
    let (d, b) = (dir("gone"), base());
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
#[test]
fn old_file_recreated_or_of_other_accounts() {
    let (d, b, _) = setup("fresh", 3);
    let other = |t| { let mut s = at(&b, t); s.snap.account = Some("Other#1".into()); s };
    std::fs::remove_file(d.join(WHOLE)).unwrap();
    assert_eq!(again(&d).len(), 4);
    let mut old = vec![other(1000), other(2000), other(3000)];
    write_whole(&d, &old);
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000, 1000, 2000, 3000]);
    old.push(at(&b, 70_000));
    write_whole(&d, &old);
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000, 1000, 2000, 3000, 70_000]);
}
#[test]
fn totals_of_da2c6da_have_no_marker() {
    let (d, b, mut old) = setup("nomark", 3);
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join(TOTALS)).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("last_taken").unwrap();
    std::fs::write(d.join(TOTALS), v.to_string()).unwrap();
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000]);
    for t in [60_000, 40_000] {
        old.push(at(&b, t));
        write_whole(&d, &old);
        again(&d);
    }
    assert_eq!(again(&d), [1000, 2000, 3000, 50_000, 60_000, 40_000]);
}
/// Both versions in turn, past the 400 limit, each with its own limits.
#[test]
fn long_life_past_the_limit() {
    let (d, b) = (dir("long"), base());
    let (mut all, mut old): (Vec<Snapshot>, Vec<Snapshot>) = (Vec::new(), Vec::new());
    let mut t = 500_000u64;
    let mut n = 0u64;
    let mut next = |all: &mut Vec<Snapshot>| { n += 1; t = if n % 37 == 0 { t - 3000 } else { t + (n % 3) * 60 }; let mut s = at(&b, t); s.snap.total_chaos = n as f64; s.snap.items[0].count = n as u32; all.push(s.clone()); s };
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
/// Both versions in turn, past the 400 limit, each with its own limits.
#[test]
fn long_life_past_the_limit_no_second_twice() {
    let (d, b) = (dir("long-u"), base());
    let (mut all, mut old): (Vec<Snapshot>, Vec<Snapshot>) = (Vec::new(), Vec::new());
    let mut t = 500_000u64;
    let mut n = 0u64;
    let mut used = std::collections::HashSet::new();
    let mut next = |all: &mut Vec<Snapshot>| { n += 1; t = if n % 37 == 0 { t - 3000 } else { t + (n % 3) * 60 }; while !used.insert(t) { t += 1; } let mut s = at(&b, t); s.snap.total_chaos = n as f64; s.snap.items[0].count = n as u32; all.push(s.clone()); s };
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

/// The older file is at its limit, so its count no longer says where the marker was.
#[test]
fn second_repeated_at_the_old_limit_hides_a_reading() {
    let (d, b) = (dir("rep"), base());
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
fn second_repeated_without_a_marker_hides_a_reading() {
    let (d, b) = (dir("rep2"), base());
    let mut h = History::load(d.clone());
    h.push(Arc::new(at(&b, 1000)));
    assert!(h.save());
    let mut twin = at(&b, 1000);
    twin.snap.total_chaos = 77.0;
    write_whole(&d, &[at(&b, 900), twin]);
    assert_eq!(again(&d), [1000, 900, 1000]);
}
/// Long use of this version, then a trip to the older one whose damaged file came back from its
/// backup, which lacks the marker.
#[test]
fn backup_without_the_marker_after_the_limit_brings_nothing_back() {
    let (d, b) = (dir("res"), base());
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
