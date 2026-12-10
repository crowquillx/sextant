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

/// Reads a code. The text comes from somewhere else, so everything about it is checked; the
/// queries themselves are only ever sent to the trade site, which checks them again.
pub fn decode(text: &str) -> Result<(Game, Vec<Import>), String> {
    let text = text.trim();
    if text.len() > MAX_CODE {
        return Err("That code is too long to be saved searches".into());
    }
    let rest = text.get(PREFIX.len()..).filter(|_| is_code(text)).ok_or("That is not a saved search code; it would start with “sextant-search:”")?;
    let (version, packed) = rest.split_once(':').ok_or("That search code is cut short")?;
    if version != VERSION {
        return Err("That search code was made by a newer Sextant".into());
    }
    // A code that went through chat or e-mail comes back with line breaks in it.
    let packed: String = packed.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = URL_SAFE_NO_PAD.decode(packed.trim_end_matches('=')).map_err(|_| "That search code is damaged or cut short")?;
    let shared: Shared = serde_json::from_slice(&bytes).map_err(|_| "That search code is damaged or cut short")?;
    let game = Game::ALL.into_iter().find(|g| g.short() == shared.game).ok_or("That search code is for a game Sextant does not know")?;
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
        return Err("There is no search in that code".into());
    }
    Ok((game, searches))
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
        let (game, back) = decode(&code).unwrap();
        assert_eq!(game, Game::Poe2);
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
        let (_, got) = decode(&pack(json!({"game": "poe1", "searches": [{"name": format!("a\u{7}b{}", "x".repeat(500)), "body": {"query": {}}}, {"name": " ", "body": {"query": {}}}]}))).unwrap();
        assert!(got[0].name.starts_with("abx") && got[0].name.chars().count() == MAX_NAME);
        assert_eq!(got[1].name, "Shared search");
    }
}
