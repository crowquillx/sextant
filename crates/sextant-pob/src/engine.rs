//! Path of Building's Lua code running in LuaJIT, inside the worker process.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use mlua::{Function, Lua, LuaOptions, StdLib, Table, Value};

use crate::stats::{Baseline, Comparison};

const HOST: &str = include_str!("lua/host.lua");
const SEXTANT: &str = include_str!("lua/sextant.lua");

/// Prototype: modifiers PoB had to parse itself are kept beside its shipped cache.
fn host_cache(lua: &Lua, file: &str) -> mlua::Result<()> {
    lua.globals().set("__hunt_cache_file", file)?;
    lua.load(HUNT_CACHE).set_name("=huntcache").exec()
}
const HUNT_CACHE: &str = r#"
local open = io.open
local own = { }
local f = open(__hunt_cache_file, "rb")
if f then
  local text = f:read("*a") f:close()
  own = load(text, "@cache")()
end
local shipped
function __hunt_modcache(c)
  shipped = c
  local n = 0
  for k, v in pairs(own) do if c[k] == nil then c[k] = v n = n + 1 end end
  __sextant.eprint("HUNT own cache entries used: " .. n)
  return c
end
local function plain(v, depth)
  if type(v) == "function" or type(v) == "userdata" or depth > 12 then return false end
  if type(v) == "table" then
    if getmetatable(v) then return false end
    for k, x in pairs(v) do if type(k) == "table" or not plain(x, depth + 1) then return false end end
  end
  return true
end
local function write(out, v)
  if type(v) == "table" then
    out[#out + 1] = "{"
    for k, x in pairs(v) do
      out[#out + 1] = "[" .. (type(k) == "string" and ("%q"):format(k) or tostring(k)) .. "]="
      write(out, x)
      out[#out + 1] = ","
    end
    out[#out + 1] = "}"
  elseif type(v) == "string" then out[#out + 1] = ("%q"):format(v)
  elseif type(v) == "number" then out[#out + 1] = v == math.huge and "math.huge" or v == -math.huge and "-math.huge" or ("%.17g"):format(v)
  else out[#out + 1] = tostring(v) end
end
function __hunt_savecache()
  local out, n, skipped = { "local c={}\n(function()\n" }, 0, 0
  for k, v in pairs(modLib.parseModCache) do
    if shipped[k] == nil or own[k] then
      if plain(v, 0) then
        n = n + 1
        out[#out + 1] = "c[" .. ("%q"):format(k) .. "]="
        write(out, v)
        out[#out + 1] = "\n"
        if n % 2000 == 0 then out[#out + 1] = "end)();(function()\n" end
      else skipped = skipped + 1 end
    end
  end
  out[#out + 1] = "end)()\nreturn c\n"
  local f = open(__hunt_cache_file, "wb") f:write(table.concat(out)) f:close()
  __sextant.eprint("HUNT cache saved: " .. n .. " entries, not plain: " .. skipped)
end
"#;

const HUNT_PROF: &str = r#"
local profile = require("jit.profile")
local states, spots, n = { }, { }, 0
function __hunt_start()
  states, spots, n = { }, { }, 0
  profile.start("li5", function(th, samples, vm)
    n = n + samples
    states[vm] = (states[vm] or 0) + samples
    local s = profile.dumpstack(th, "pF;", -7)
    spots[s] = (spots[s] or 0) + samples
    local top = profile.dumpstack(th, "pl", 1)
    spots["TOP " .. top] = (spots["TOP " .. top] or 0) + samples
  end)
end
function __hunt_report(what)
  profile.stop()
  local out = { }
  for k, v in pairs(spots) do out[#out + 1] = { k, v } end
  table.sort(out, function(a, b) return a[2] > b[2] end)
  __sextant.eprint("HUNT profile " .. what .. ": samples " .. n .. " jit " .. tostring(jit.status()))
  for k, v in pairs(states) do __sextant.eprint(("  vm state %s %.0f%%"):format(k, v * 100 / n)) end
  for _, kind in ipairs{ true, false } do
    local shown = 0
    for _, e in ipairs(out) do
      if (e[1]:sub(1, 4) == "TOP ") == kind and shown < 14 then
        shown = shown + 1
        __sextant.eprint(("  %5.1f%% %s"):format(e[2] * 100 / n, e[1]))
      end
    end
  end
end
__hunt_start()
"#;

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
            if std::env::var_os("HUNT_NOGC").is_some() {
                lua.gc_stop();
            }
            if std::env::var_os("HUNT_PROF").is_some() {
                lua.load(HUNT_PROF).set_name("=hunt").exec()?;
            }
            if let Ok(file) = std::env::var("HUNT_CACHE") {
                host_cache(&lua, &file)?;
            }
            lua.load(HOST).set_name("=sextant host.lua").exec()?;
            if std::env::var_os("HUNT_PROF").is_some() {
                lua.load("__hunt_report('start')").exec()?;
            }
            lua.gc_restart();
            lua.load(SEXTANT).set_name("=sextant.lua").exec()?;
            Ok(())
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
        let hunt = Instant::now();
        let t: Table = f.call(args).map_err(|e| format!("Path of Building failed: {}", first_line(&e.to_string())))?;
        let json = to_json(Value::Table(t), 0);
        let ran = hunt.elapsed().as_secs_f64() * 1e3;
        if let Some(e) = json.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_owned());
        }
        // PoB's tables keep growing garbage between calls; collect it while idle.
        let used = self.lua.used_memory() / 1_000_000;
        // Prototype: collected when garbage has piled up, not before every reply.
        if std::env::var_os("HUNT_LAZYGC").is_none() {
            let _ = self.lua.gc_collect();
        }
        if std::env::var_os("HUNT_PROF").is_some() {
            eprintln!("HUNT {name}: ran {ran:.0} ms, then gc {:.0} ms ({used} -> {} MB)", hunt.elapsed().as_secs_f64() * 1e3 - ran, self.lua.used_memory() / 1_000_000);
        }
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

    /// Prototype of "while idle": called by the worker after a reply is out.
    pub fn tidy(&self, floor: &mut usize) {
        if *floor == 0 || self.lua.used_memory() > *floor + 100_000_000 {
            let _ = self.lua.gc_collect();
            *floor = self.lua.used_memory();
        }
    }

    pub fn hunt_exec(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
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
