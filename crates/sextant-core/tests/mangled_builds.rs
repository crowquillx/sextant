//! Builds arrive as pasted codes and links to sites anyone can write to: a cut-off code, a
//! Path of Building file with numbers past anything real or a planner file with fields of
//! the wrong type must give an error or a partial build, never stop the overlay. Each build
//! in `testdata/builds` is cut, renumbered and garbled, and every build that still parses
//! is exported again and fingerprinted.

use serde_json::Value;
use sextant_core::build::{Build, decode_pob_code, encode_pob_code, parse_build_file, parse_pob_xml, parse_solved_exile_page, title_level_ranges, to_build_file};

fn read(name: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds").join(name)).unwrap()
}

/// Every run of digits in `text` replaced by `with`.
fn renumbered(text: &str, with: &str) -> String {
    let mut out = String::new();
    let mut in_number = false;
    for c in text.chars() {
        if c.is_ascii_digit() {
            if !in_number {
                out.push_str(with);
            }
            in_number = true;
        } else {
            in_number = false;
            out.push(c);
        }
    }
    out
}

/// What the app does with a build once it has one.
fn exercise(build: &Build) {
    let _ = build.fingerprint();
    let _ = to_build_file(build);
    for set in &build.extras.skill_sets {
        let _ = title_level_ranges(&[set.title.as_str()], build.game);
    }
}

fn check(name: &str, what: &str, parse: impl Fn() -> Option<Build>) {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(b) = parse() {
            exercise(&b);
        }
    }));
    assert!(r.is_ok(), "{name}: {what}");
}

/// The text cut at `cuts` points, each line in turn (up to `lines` of them, spread over the
/// file) renumbered or dropped, and every number made huge, negative or fractional.
fn variants(text: &str, cuts: usize, lines: usize) -> Vec<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    for i in 1..cuts {
        let at = chars.len() * i / cuts;
        out.push((format!("cut at {at}"), chars[..at].iter().collect()));
    }
    let all: Vec<&str> = text.lines().collect();
    for i in (0..all.len()).step_by(all.len().div_ceil(lines).max(1)) {
        for with in ["99999999999999999999", "-1", "1e309"] {
            let mut v = all.clone();
            let changed = renumbered(v[i], with);
            v[i] = &changed;
            out.push((format!("line {i} numbers {with}"), v.join("\n")));
        }
        let mut v = all.clone();
        v.remove(i);
        out.push((format!("without line {i}"), v.join("\n")));
    }
    for with in ["4294967296", "-2147483649", "0", "0.5"] {
        out.push((format!("every number {with}"), renumbered(text, with)));
    }
    out
}

#[test]
fn mangled_path_of_building_files() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/builds");
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".xml")).collect();
    names.sort();
    assert!(names.len() >= 5);
    let mut xmls: Vec<(String, String)> = names.iter().map(|n| (n.clone(), read(n))).collect();
    xmls.push(("pob_poe2.code.txt".into(), decode_pob_code(read("pob_poe2.code.txt").trim()).unwrap()));
    for (name, xml) in xmls {
        for (what, text) in variants(&xml, 40, 120) {
            check(&name, &what, || parse_pob_xml(&text).ok());
        }
        // The same as a code: one with its last characters cut off, or a character changed.
        let code = encode_pob_code(&xml).unwrap();
        for at in [code.len() / 2, code.len() - 3, code.len() - 1] {
            check(&name, &format!("code cut at {at}"), || sextant_core::build::parse_pob_code(&code[..at]).ok());
        }
        let mut bytes = code.clone().into_bytes();
        let mid = bytes.len() / 2;
        bytes[mid] = if bytes[mid] == b'A' { b'B' } else { b'A' };
        check(&name, "code with a character changed", || sextant_core::build::parse_pob_code(std::str::from_utf8(&bytes).unwrap()).ok());
    }
}

#[test]
fn mangled_planner_files_and_pages() {
    let file = read("titan_warrior.build");
    for (what, text) in variants(&file, 40, 80) {
        check("titan_warrior.build", &what, || parse_build_file(&text).ok());
    }
    // Every value of the planner file, in turn, of the wrong type.
    let doc: Value = serde_json::from_str(&file).unwrap();
    let mut places = Vec::new();
    fn pointers(v: &Value, at: String, out: &mut Vec<String>) {
        match v {
            Value::Object(map) => map.iter().for_each(|(k, c)| {
                let p = format!("{at}/{}", k.replace('~', "~0").replace('/', "~1"));
                out.push(p.clone());
                pointers(c, p, out);
            }),
            Value::Array(list) => list.iter().enumerate().for_each(|(i, c)| {
                let p = format!("{at}/{i}");
                out.push(p.clone());
                pointers(c, p, out);
            }),
            _ => {}
        }
    }
    pointers(&doc, String::new(), &mut places);
    let step = places.len().div_ceil(200).max(1);
    for place in places.iter().step_by(step) {
        for wrong in [Value::Null, serde_json::json!(-1), serde_json::json!(1e300), serde_json::json!(u64::MAX), serde_json::json!(""), serde_json::json!([]), serde_json::json!({})] {
            let mut d = doc.clone();
            if let Some(slot) = d.pointer_mut(place) {
                *slot = wrong.clone();
            }
            let text = d.to_string();
            check("titan_warrior.build", &format!("{place} = {wrong}"), || parse_build_file(&text).ok());
        }
    }
    let page = read("solved_exile_share.html");
    for (what, text) in variants(&page, 40, 60) {
        check("solved_exile_share.html", &what, || parse_solved_exile_page(&text, Some("https://solved-exile.example/share/x")).ok());
    }
}
