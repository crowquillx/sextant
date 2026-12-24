//! Path of Building's Lua code running in LuaJIT, inside the worker process.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};

use crate::stats::{Baseline, Comparison};

const HOST: &str = include_str!("lua/host.lua");
const SEXTANT: &str = include_str!("lua/sextant.lua");

/// Where PoB is, and the folder it may treat as its user folder (never created or written).
pub struct Paths<'a> {
    pub script_dir: &'a Path,
    pub lua_dir: Option<&'a Path>,
    pub user_dir: &'a Path,
}

/// A started Path of Building.
pub struct Engine {
    lua: Lua,
    version: String,
}

fn path_text(p: &Path) -> String {
    // PoB joins paths with `/`, which Windows also accepts.
    p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_owned()
}

fn inflate(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if data.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(data).read_to_end(&mut out)?;
    } else {
        flate2::read::ZlibDecoder::new(data).read_to_end(&mut out)?;
    }
    Ok(out)
}

fn deflate(data: &[u8], gzip: bool) -> std::io::Result<Vec<u8>> {
    let level = flate2::Compression::default();
    if gzip {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), level);
        e.write_all(data)?;
        e.finish()
    } else {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), level);
        e.write_all(data)?;
        e.finish()
    }
}

/// A Lua value as JSON: tables with keys 1..n become arrays, other tables objects.
fn to_json(v: Value, depth: usize) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Value::Nil => J::Null,
        Value::Boolean(b) => J::Bool(b),
        Value::Integer(i) => J::from(i),
        Value::Number(n) => serde_json::Number::from_f64(n).map_or(J::Null, J::Number),
        Value::String(s) => J::String(s.to_string_lossy()),
        Value::Table(t) if depth < 16 => {
            let n = t.raw_len();
            if n > 0 {
                J::Array((1..=n).map(|i| to_json(t.raw_get(i).unwrap_or(Value::Nil), depth + 1)).collect())
            } else {
                let mut m = serde_json::Map::new();
                for (k, v) in t.pairs::<Value, Value>().flatten() {
                    let key = match k {
                        Value::String(s) => s.to_string_lossy(),
                        Value::Integer(i) => i.to_string(),
                        Value::Number(n) => n.to_string(),
                        _ => continue,
                    };
                    m.insert(key, to_json(v, depth + 1));
                }
                J::Object(m)
            }
        }
        _ => J::Null,
    }
}

impl Engine {
    /// Starts PoB: loads its data, passive trees and mod cache. Takes a few seconds.
    pub fn start(paths: &Paths) -> Result<Engine, String> {
        // DEBUG for debug.traceback, which PoB passes to xpcall. No FFI.
        let lua = unsafe { Lua::unsafe_new_with(StdLib::ALL_SAFE | StdLib::DEBUG, LuaOptions::default()) };
        let setup = || -> mlua::Result<()> {
            let host = lua.create_table()?;
            host.set("scriptDir", path_text(paths.script_dir))?;
            if let Some(d) = paths.lua_dir {
                host.set("luaDir", path_text(d))?;
            }
            host.set("userDir", path_text(paths.user_dir))?;
            host.set("nullDevice", if cfg!(windows) { "NUL" } else { "/dev/null" })?;
            host.set(
                "eprint",
                lua.create_function(|_, s: mlua::LuaString| {
                    let mut err = std::io::stderr().lock();
                    let _ = err.write_all(&s.as_bytes());
                    let _ = err.write_all(b"\n");
                    Ok(())
                })?,
            )?;
            host.set(
                "inflate",
                lua.create_function(|lua, data: mlua::LuaString| match inflate(&data.as_bytes()) {
                    Ok(out) => Ok((Some(lua.create_string(&out)?), None)),
                    Err(e) => Ok((None, Some(e.to_string()))),
                })?,
            )?;
            host.set(
                "deflate",
                lua.create_function(|lua, (data, gzip): (mlua::LuaString, Option<bool>)| match deflate(&data.as_bytes(), gzip.unwrap_or(false)) {
                    Ok(out) => Ok((Some(lua.create_string(&out)?), None)),
                    Err(e) => Ok((None, Some(e.to_string()))),
                })?,
            )?;
            let t0 = Instant::now();
            host.set("timeMs", lua.create_function(move |_, ()| Ok(t0.elapsed().as_millis() as i64))?)?;
            lua.globals().set("__sextant", host)?;
            crate::utf8::install(&lua)?;
            lua.load(HOST).set_name("=sextant host.lua").exec()?;
            lua.load(SEXTANT).set_name("=sextant.lua").exec()
        };
        setup().map_err(|e| format!("Path of Building did not start: {}", first_line(&e.to_string())))?;
        let version: String = lua.globals().get::<Function>("sextant_version").and_then(|f| f.call(())).unwrap_or_default();
        Ok(Engine { lua, version })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    fn call(&self, name: &str, args: impl mlua::IntoLuaMulti) -> Result<serde_json::Value, String> {
        let f: Function = self.lua.globals().get(name).map_err(|e| e.to_string())?;
        let t: Table = f.call(args).map_err(|e| format!("Path of Building failed: {}", first_line(&e.to_string())))?;
        let json = to_json(Value::Table(t), 0);
        if let Some(e) = json.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_owned());
        }
        // PoB's tables keep growing garbage between calls; collect it while idle.
        let _ = self.lua.gc_collect();
        Ok(json)
    }

    /// Loads a build from its PoB XML and returns its numbers.
    pub fn load(&self, xml: &str) -> Result<Baseline, String> {
        Ok(self.baseline(&self.call("sextant_load", xml)?))
    }

    /// Loads a character of the official site (the JSON [`sextant_core::build::BuildExtras::site`]
    /// holds) as PoB's own import does. Returns its numbers and the PoB document made of it.
    pub fn import(&self, character: &str) -> Result<(Baseline, String), String> {
        let j = self.call("sextant_import", character)?;
        let xml = j.get("xml").and_then(|x| x.as_str()).ok_or("Path of Building gave no build for the character")?.to_owned();
        Ok((self.baseline(&j), xml))
    }

    fn baseline(&self, j: &serde_json::Value) -> Baseline {
        let s = |k: &str| j.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        Baseline {
            pob_version: self.version.clone(),
            level: j.get("level").and_then(|v| v.as_f64()).map(|v| v as u32),
            class: s("className"),
            ascendancy: s("ascendancy").filter(|a| a != "None"),
            main_skill: s("mainSkill"),
            stats: serde_json::from_value(j.get("stats").cloned().unwrap_or_default()).unwrap_or_default(),
        }
    }

    /// Compares an item, as copied from the game, with the loaded build's gear.
    pub fn compare(&self, item: &str, slot: Option<&str>) -> Result<Comparison, String> {
        let j = self.call("sextant_compare", (item, slot))?;
        let c: Comparison = serde_json::from_value(serde_json::json!({
            "item": j.get("name").cloned().unwrap_or_default(),
            "before": j.get("before").cloned().unwrap_or_default(),
            "slots": j.get("slots").cloned().filter(|s| s.is_array()).unwrap_or_default(),
        }))
        .map_err(|e| format!("Path of Building's answer was not understood: {e}"))?;
        Ok(c)
    }
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflate_reads_both_headers_and_deflate_round_trips() {
        let text = b"<PathOfBuilding>something</PathOfBuilding>".repeat(20);
        for gzip in [false, true] {
            let packed = deflate(&text, gzip).unwrap();
            assert_eq!(packed.starts_with(&[0x1f, 0x8b]), gzip);
            assert_eq!(inflate(&packed).unwrap(), text);
        }
        assert!(inflate(b"not deflate").is_err());
    }

    #[test]
    fn lua_tables_become_json() {
        let lua = Lua::new();
        let v: Value = lua.load(r#"return { a = 1.5, b = { 1, 2 }, c = "x", d = 0/0, e = { } }"#).eval().unwrap();
        let j = to_json(v, 0);
        assert_eq!(j["a"], 1.5);
        assert_eq!(j["b"], serde_json::json!([1, 2]));
        assert_eq!(j["c"], "x");
        assert!(j["d"].is_null());
        assert_eq!(j["e"], serde_json::json!({}));
    }
}
