//! Writes a builds.json like the app's, COPIES of each PoB build in testdata: `hunt_library OUT COPIES READER`.
use sextant_core::build::{encode_pob_code, parse_pob_code};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (copies, reader): (u64, u32) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/builds");
    let (mut builds, mut active, mut id) = (Vec::new(), [None, None], 0);
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "xml")).collect();
    files.sort();
    for _ in 0..copies {
        for f in &files {
            let Ok(b) = parse_pob_code(&encode_pob_code(&std::fs::read_to_string(f).unwrap()).unwrap()) else { continue };
            id += 1;
            active[b.game as usize].get_or_insert(id);
            builds.push(serde_json::json!({ "id": id, "build": b, "origin": format!("bench {id}"), "added": 1_790_000_000u64 + id, "reader": reader }));
        }
    }
    let n = builds.len();
    std::fs::write(&a[1], serde_json::to_string(&serde_json::json!({ "builds": builds, "active": active, "last_id": id })).unwrap()).unwrap();
    println!("{n} builds, {} bytes", std::fs::metadata(&a[1]).unwrap().len());
}
