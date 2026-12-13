//! Saved searches as a line of text, to pass to someone else or to another computer.
//!
//! `sextant-search:1:` and then the searches as JSON in URL-safe base64. Nothing about the
//! player is in it: only the game, and each search's name and query.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sextant_core::Game;

use super::extra::Saved;

const PREFIX: &str = "sextant-search:";
const VERSION: &str = "1";
/// A chat message or a forum post holds this; anything larger was not made by Sextant.
const MAX_CODE: usize = 256 * 1024;
const MAX_SEARCHES: usize = 100;
const MAX_NAME: usize = 80;

#[derive(Debug, Serialize, Deserialize)]
struct Shared {
    game: String,
    searches: Vec<SharedSearch>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SharedSearch {
    name: String,
    #[serde(default)]
    exchange: bool,
    body: Value,
}

/// A search read from a code.
#[derive(Clone, Debug, PartialEq)]
pub struct Import {
    pub name: String,
    pub exchange: bool,
    pub body: Value,
}

/// Whether a text looks like one of these codes at all.
pub fn is_code(text: &str) -> bool {
    text.trim().get(..PREFIX.len()).is_some_and(|p| p.eq_ignore_ascii_case(PREFIX))
}

pub fn encode(game: Game, searches: &[&Saved]) -> String {
    let shared = Shared { game: game.short().to_owned(), searches: searches.iter().map(|s| SharedSearch { name: s.name.clone(), exchange: s.exchange, body: s.body.clone() }).collect() };
    format!("{PREFIX}{VERSION}:{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(&shared).unwrap_or_default()))
}

/// A code of as many of `searches`, from the first, as one code may hold (the number
/// [`decode`] reads and its size), and how many that is. `None` when not even the first fits.
pub fn encode_fitting(game: Game, searches: &[&Saved]) -> Option<(String, usize)> {
    let mut n = searches.len().min(MAX_SEARCHES);
    while n > 0 {
        let code = encode(game, &searches[..n]);
        if code.len() <= MAX_CODE {
            return Some((code, n));
        }
        // Base64 of JSON grows about as the searches do: start near the size that fits.
        // At least the first is tried, however far over the code was.
        n = (n * MAX_CODE / code.len()).max(1).min(n - 1);
    }
    None
}

/// Reads a code, and says how many of its searches were left out (unreadable, or past the
/// number one code may hold). The text comes from somewhere else, so everything about it is
/// checked; the queries themselves are only ever sent to the trade site, which checks them again.
pub fn decode(text: &str) -> Result<(Game, Vec<Import>, usize), String> {
    let text = text.trim();
    // A code that went through chat or e-mail comes back with line breaks in it, which do not
    // count; a text much longer than a code is not read at all.
    let too_long = || Err("That code is too long to be a saved search code.".to_owned());
    if text.len() > 2 * MAX_CODE {
        return too_long();
    }
    let rest = text.get(PREFIX.len()..).filter(|_| is_code(text)).ok_or("That is not a saved search code; valid codes start with “sextant-search:”.")?;
    let (version, packed) = rest.split_once(':').ok_or("That search code is incomplete.")?;
    if version != VERSION {
        return Err("That search code uses an unsupported format version (it may require a newer version of Sextant).".into());
    }
    let packed: String = packed.chars().filter(|c| !c.is_whitespace()).collect();
    if PREFIX.len() + version.len() + 1 + packed.len() > MAX_CODE {
        return too_long();
    }
    let bytes = URL_SAFE_NO_PAD.decode(packed.trim_end_matches('=')).map_err(|_| "That search code is invalid or incomplete.")?;
    let shared: Shared = serde_json::from_slice(&bytes).map_err(|_| "That search code is invalid or incomplete.")?;
    let game = Game::ALL.into_iter().find(|g| g.short() == shared.game).ok_or("That search code is for an unrecognised game.")?;
    let total = shared.searches.len();
    let searches: Vec<Import> = shared
        .searches
        .into_iter()
        .filter(|s| s.body.get(if s.exchange { "exchange" } else { "query" }).or_else(|| s.body.get("query")).is_some_and(Value::is_object))
        .take(MAX_SEARCHES)
        .map(|s| {
            let name: String = s.name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
            let name = name.trim();
            Import { name: if name.is_empty() { "Shared search".to_owned() } else { name.to_owned() }, exchange: s.exchange, body: s.body }
        })
        .collect();
    if searches.is_empty() {
        return Err("That search code contains no valid searches.".into());
    }
    let left_out = total - searches.len();
    Ok((game, searches, left_out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn saved(name: &str) -> Saved {
        Saved { id: 1, game: "poe2".into(), name: name.into(), exchange: false, body: json!({"query": {"status": {"option": "online"}, "name": "Headhunter"}, "sort": {"price": "asc"}}) }
    }

    #[test]
    fn a_code_comes_back_as_it_was() {
        let (a, b) = (saved("Ünïque “belt”"), Saved { exchange: true, body: json!({"query": {"have": ["chaos"], "want": ["divine"]}}), ..saved("Divines") });
        let code = encode(Game::Poe2, &[&a, &b]);
        assert!(is_code(&code) && code.starts_with("sextant-search:1:"));
        assert!(code.bytes().all(|c| c.is_ascii_graphic()), "safe to paste anywhere");
        let (game, back, left_out) = decode(&code).unwrap();
        assert_eq!((game, left_out), (Game::Poe2, 0));
        assert_eq!(back, [Import { name: a.name, exchange: false, body: a.body }, Import { name: b.name, exchange: true, body: b.body }]);
        // Line breaks from a chat window, and spaces around it.
        let (head, tail) = code.split_at(60);
        assert!(decode(&format!("  {head}\r\n{tail}  ")).is_ok());
    }

    #[test]
    fn anything_else_is_refused_in_words() {
        let pack = |v: Value| format!("sextant-search:1:{}", URL_SAFE_NO_PAD.encode(v.to_string()));
        for bad in [
            "".to_owned(),
            "hello".into(),
            "sextant-search:".into(),
            "sextant-search:1".into(),
            "sextant-search:1:".into(),
            "sextant-search:1:***".into(),
            "sextant-search:2:e30".into(),
            pack(json!([])),
            pack(json!({"game": "poe3", "searches": []})),
            pack(json!({"game": "poe1", "searches": []})),
            pack(json!({"game": "poe1", "searches": [{"name": "x", "body": "not a query"}]})),
            pack(json!({"game": "poe1", "searches": [{"name": "x", "body": {"query": 7}}]})),
            "sextant-search:1:".to_owned() + &"A".repeat(MAX_CODE),
        ] {
            let e = decode(&bad).expect_err(&bad.chars().take(80).collect::<String>());
            assert!(!e.is_empty());
        }
        let (_, got, left_out) = decode(&pack(json!({"game": "poe1", "searches": [{"name": format!("a\u{7}b{}", "x".repeat(500)), "body": {"query": {}}}, {"name": " ", "body": {"query": {}}}, {"name": "y", "body": 1}]}))).unwrap();
        assert!(got[0].name.starts_with("abx") && got[0].name.chars().count() == MAX_NAME);
        assert_eq!((got[1].name.as_str(), left_out), ("Shared search", 1));
    }

    #[test]
    fn a_code_never_holds_more_than_can_be_read_back() {
        let many: Vec<Saved> = (0..150).map(|i| saved(&format!("search {i}"))).collect();
        let refs: Vec<&Saved> = many.iter().collect();
        let (code, n) = encode_fitting(Game::Poe2, &refs).unwrap();
        assert_eq!(n, MAX_SEARCHES);
        let (_, back, left_out) = decode(&code).unwrap();
        assert_eq!((back.len(), left_out, back[0].name.as_str()), (MAX_SEARCHES, 0, "search 0"));
        // Big queries: as many as fit in a code's size.
        let big: Vec<Saved> = (0..100).map(|i| Saved { body: json!({"query": {"name": "x".repeat(4000)}}), ..saved(&format!("big {i}")) }).collect();
        let refs: Vec<&Saved> = big.iter().collect();
        let (code, n) = encode_fitting(Game::Poe2, &refs).unwrap();
        assert!(n > 1 && n < 100 && code.len() <= MAX_CODE, "{n} {}", code.len());
        assert_eq!(decode(&code).unwrap().1.len(), n);
        // Line breaks added on the way do not make a full code too long.
        let wrapped: String = code.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\r\n");
        assert_eq!(decode(&wrapped).unwrap().1.len(), n);
        // One search too large for any code is not made into one.
        let huge = Saved { body: json!({"query": {"name": "x".repeat(MAX_CODE)}}), ..saved("huge") };
        assert!(encode_fitting(Game::Poe2, &[&huge]).is_none());
        // A small search before one far too large still makes a code of its own.
        let enormous = Saved { body: json!({"query": {"name": "x".repeat(3 * MAX_CODE)}}), ..saved("enormous") };
        let small = saved("small");
        let (code, n) = encode_fitting(Game::Poe2, &[&small, &enormous]).unwrap();
        assert_eq!((n, decode(&code).unwrap().1[0].name.as_str()), (1, "small"));
    }
}
