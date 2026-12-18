//! The `lua-utf8` module Path of Building requires, which its Windows program loads from
//! `lua-utf8.dll`. PoB uses `find`, `gsub`, `match`, `next`, `reverse` and `sub`: to format
//! numbers with thousands separators and to move the caret in text boxes.
//!
//! Positions follow lua-utf8: `sub` counts characters, `next` and `len`'s range count bytes.
//! Patterns are Lua's own and match bytes, which is what PoB needs: its patterns are ASCII
//! (`%d`, `%w`, `[%s%p]`) applied to numbers and names. `find` and `match` take and give
//! character positions, as lua-utf8's do.

use mlua::{Lua, Result, Table, Value, Variadic};

/// Byte offsets (0-based) where each character of `s` starts, invalid bytes counting as one
/// character each.
fn starts(s: &[u8]) -> Vec<usize> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        out.push(i);
        let len = match s[i] {
            b if b < 0x80 => 1,
            b if b >> 5 == 0b110 => 2,
            b if b >> 4 == 0b1110 => 3,
            b if b >> 3 == 0b11110 => 4,
            _ => 1,
        };
        let end = (i + len).min(s.len());
        // A truncated or malformed sequence: one byte, so nothing is skipped.
        i = if s[i + 1..end].iter().all(|b| b >> 6 == 0b10) { end } else { i + 1 };
    }
    out
}

fn decode(s: &[u8], at: usize) -> u32 {
    let end = starts(&s[at..]).get(1).map_or(s.len(), |n| at + n);
    std::str::from_utf8(&s[at..end]).ok().and_then(|c| c.chars().next()).map_or(u32::from(s[at]), u32::from)
}

/// Lua's `string.sub` rule for a 1-based index that may be negative, over `n` items.
fn index(i: i64, n: usize) -> i64 {
    if i < 0 { (n as i64 + i + 1).max(0) } else { i }
}

pub fn module(lua: &Lua) -> Result<Table> {
    let m = lua.create_table()?;
    m.set("charpattern", lua.create_string(b"[\0-\x7F\xC2-\xFD][\x80-\xBF]*")?)?;

    m.set(
        "len",
        lua.create_function(|_, (s, i, j): (mlua::LuaString, Option<i64>, Option<i64>)| {
            let b = s.as_bytes();
            let (i, j) = (index(i.unwrap_or(1), b.len()).max(1) as usize, index(j.unwrap_or(-1), b.len()).min(b.len() as i64));
            if j < i as i64 {
                return Ok(0);
            }
            Ok(starts(&b[i - 1..j as usize]).len() as i64)
        })?,
    )?;

    m.set(
        "sub",
        lua.create_function(|lua, (s, i, j): (mlua::LuaString, i64, Option<i64>)| {
            let b = s.as_bytes();
            let st = starts(&b);
            let n = st.len();
            let i = index(i, n).max(1);
            let j = index(j.unwrap_or(-1), n).min(n as i64);
            if i > j {
                return lua.create_string("");
            }
            let from = st[i as usize - 1];
            let to = st.get(j as usize).copied().unwrap_or(b.len());
            lua.create_string(&b[from..to])
        })?,
    )?;

    m.set(
        "reverse",
        lua.create_function(|lua, s: mlua::LuaString| {
            let b = s.as_bytes();
            let st = starts(&b);
            let mut out = Vec::with_capacity(b.len());
            for (k, &from) in st.iter().enumerate().rev() {
                out.extend_from_slice(&b[from..st.get(k + 1).copied().unwrap_or(b.len())]);
            }
            lua.create_string(&out)
        })?,
    )?;

    m.set(
        "char",
        lua.create_function(|lua, cps: Variadic<u32>| {
            let s: String = cps.iter().map(|&c| char::from_u32(c).unwrap_or('\u{FFFD}')).collect();
            lua.create_string(&s)
        })?,
    )?;

    m.set(
        "codepoint",
        lua.create_function(|_, (s, i, j): (mlua::LuaString, Option<i64>, Option<i64>)| {
            let b = s.as_bytes();
            let i = index(i.unwrap_or(1), b.len()).max(1) as usize;
            let j = index(j.unwrap_or(i as i64), b.len()).min(b.len() as i64);
            let mut out = Variadic::new();
            if (i as i64) <= j {
                for at in starts(&b) {
                    if at + 1 >= i && at < j as usize {
                        out.push(decode(&b, at));
                    }
                }
            }
            Ok(out)
        })?,
    )?;

    // next(s [, pos [, offset]]): the byte position of the character `offset` (1 by default)
    // characters away from the one at byte `pos`, and its code point. Without `pos`, the first.
    m.set(
        "next",
        lua.create_function(|_, (s, pos, offset): (mlua::LuaString, Option<i64>, Option<i64>)| {
            let b = s.as_bytes();
            let st = starts(&b);
            let offset = offset.unwrap_or(1);
            let here: i64 = match pos {
                None | Some(0) => -1,
                Some(p) => {
                    let p = (p - 1).max(0) as usize;
                    st.iter().rposition(|&at| at <= p).map_or(-1, |k| k as i64)
                }
            };
            let target = if pos.is_none() || pos == Some(0) { offset - 1 } else { here + offset };
            match usize::try_from(target).ok().and_then(|k| st.get(k)) {
                Some(&at) => Ok((Some(at as i64 + 1), Some(decode(&b, at)))),
                None => Ok((None, None)),
            }
        })?,
    )?;

    // Character position <-> byte position, for the pattern functions written in Lua below.
    let to_byte = lua.create_function(|_, (s, i): (mlua::LuaString, i64)| {
        let b = s.as_bytes();
        let st = starts(&b);
        let i = index(i, st.len()).max(1) as usize;
        Ok(st.get(i - 1).map_or(b.len() as i64 + 1, |&at| at as i64 + 1))
    })?;
    let to_char = lua.create_function(|_, (s, at): (mlua::LuaString, i64)| {
        let b = s.as_bytes();
        Ok(starts(&b).iter().take_while(|&&x| (x as i64) < at).count() as i64)
    })?;
    let patterns: Table = lua
        .load(
            r#"
            local m, toByte, toChar = ...
            local s_find, s_match = string.find, string.match
            m.gsub, m.gmatch = string.gsub, string.gmatch
            function m.find(s, p, init, plain)
                local r = { s_find(s, p, init and toByte(s, init) or 1, plain) }
                if r[1] then
                    r[1], r[2] = toChar(s, r[1]), toChar(s, r[2])
                end
                return unpack(r)
            end
            function m.match(s, p, init)
                return s_match(s, p, init and toByte(s, init) or 1)
            end
            return m
        "#,
        )
        .set_name("=lua-utf8")
        .call((m, to_byte, to_char))?;
    Ok(patterns)
}

/// Installs the module so `require("lua-utf8")` finds it.
pub fn install(lua: &Lua) -> Result<()> {
    let m = module(lua)?;
    let loaded: Table = lua.globals().get::<Table>("package")?.get("loaded")?;
    loaded.set("lua-utf8", Value::Table(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval<T: mlua::FromLuaMulti>(lua: &Lua, code: &str) -> T {
        lua.load(code).eval().unwrap()
    }

    fn lua() -> Lua {
        let lua = Lua::new();
        install(&lua).unwrap();
        lua.load("utf8 = require('lua-utf8')").exec().unwrap();
        lua
    }

    #[test]
    fn character_functions() {
        let lua = lua();
        assert_eq!(eval::<String>(&lua, "return utf8.reverse('añb€')"), "€bña");
        assert_eq!(eval::<String>(&lua, "return utf8.sub('añb€x', 2, 4)"), "ñb€");
        assert_eq!(eval::<String>(&lua, "return utf8.sub('añb€x', -2)"), "€x");
        assert_eq!(eval::<String>(&lua, "return utf8.sub('abc', 2)"), "bc");
        assert_eq!(eval::<i64>(&lua, "return utf8.len('añb€')"), 4);
        assert_eq!(eval::<String>(&lua, "return utf8.char(72, 8364)"), "H€");
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.codepoint('a€', 1, -1)"), (97, 8364));
    }

    #[test]
    fn next_walks_characters_both_ways() {
        let lua = lua();
        // 'a' at 1, '€' at 2..4, 'b' at 5.
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.next('a€b')"), (1, 97));
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.next('a€b', 1)"), (2, 8364));
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.next('a€b', 2, 1)"), (5, 98));
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.next('a€b', 5, -1)"), (2, 8364));
        assert_eq!(eval::<Option<i64>>(&lua, "return utf8.next('a€b', 5)"), None);
        assert_eq!(eval::<Option<i64>>(&lua, "return utf8.next('a€b', 1, -1)"), None);
    }

    #[test]
    fn pob_number_formatting() {
        // Modules/Common.lua's thousands separators, as PoB writes them.
        let lua = lua();
        let code = r#"
            local integer, rev1kSep = "1234567", ","
            integer = utf8.reverse((utf8.gsub(utf8.reverse(integer), "(%d%d%d)", "%1" .. rev1kSep)))
            local at = utf8.find(integer, rev1kSep, 1, 2)
            if at == 1 then integer = utf8.sub(integer, 2) end
            return integer
        "#;
        assert_eq!(eval::<String>(&lua, code), "1,234,567");
        assert_eq!(eval::<(i64, i64)>(&lua, "return utf8.find('€ab', 'b')"), (3, 3));
        assert_eq!(eval::<String>(&lua, "return utf8.match('ab12', '%d+$')"), "12");
    }
}
