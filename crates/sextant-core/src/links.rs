//! Helper links to external sites for an item, and reading the trade site's own.

use std::io::Read;

use base64::Engine;
use serde_json::{Value, json};

use crate::Game;
use crate::item::{ParsedItem, Rarity};

fn encode(s: &str, space: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'(' | b')' | b',' | b':' => out.push(b as char),
            b' ' => out.push_str(space),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn subject(item: &ParsedItem) -> &str {
    match item.rarity {
        Rarity::Unique => item.name.as_deref().unwrap_or(&item.base_type),
        _ => &item.base_type,
    }
}

/// Community wiki page for the item (its unique name, or its base type).
pub fn wiki_url(item: &ParsedItem) -> String {
    let host = match item.game {
        Game::Poe1 => "https://www.poewiki.net/wiki/",
        Game::Poe2 => "https://www.poe2wiki.net/wiki/",
    };
    format!("{host}{}", encode(subject(item), "_"))
}

/// The item's page on PoEDB: its name without apostrophes, with `_` for spaces. The site's search
/// sends most names to its front page, so it is only asked for the names no page goes by
/// (contracts and captured beasts, with a `:` or a `,` in them).
pub fn poedb_url(item: &ParsedItem) -> String {
    let (host, maps) = match item.game {
        Game::Poe1 => ("https://poedb.tw/us/", "Maps"),
        Game::Poe2 => ("https://poe2db.tw/us/", "Waystones"),
    };
    if item.map.is_some() && item.rarity != Rarity::Unique {
        return format!("{host}{maps}");
    }
    let name = subject(item);
    if name.contains([':', ',']) {
        return format!("{host}search?q={}", encode(name, "+"));
    }
    // All levels of an uncut gem share a page.
    let name = name.split(" (").next().unwrap_or(name);
    format!("{host}{}", encode(&name.replace('\'', ""), "_"))
}

/// Craft of Exile entry point for the game. Only meaningful for craftable (non-unique gear) items.
pub fn craft_of_exile_url(item: &ParsedItem) -> Option<String> {
    if !matches!(item.rarity, Rarity::Normal | Rarity::Magic | Rarity::Rare) || item.category.is_none() {
        return None;
    }
    Some(match item.game {
        Game::Poe1 => "https://www.craftofexile.com/?game=poe1".to_string(),
        Game::Poe2 => "https://www.craftofexile.com/?game=poe2".to_string(),
    })
}

/// Trade site page of a finished search (`id` from the search response).
pub fn trade_site_url(game: Game, league: &str, search_id: &str) -> String {
    match game {
        Game::Poe1 => format!("https://www.pathofexile.com/trade/search/{}/{}", encode(league, "%20"), search_id),
        Game::Poe2 => format!("https://www.pathofexile.com/trade2/search/poe2/{}/{}", encode(league, "%20"), search_id),
    }
}

/// Trade site bulk exchange page of a finished exchange query.
pub fn trade_exchange_url(game: Game, league: &str, search_id: &str) -> String {
    match game {
        Game::Poe1 => format!("https://www.pathofexile.com/trade/exchange/{}/{}", encode(league, "%20"), search_id),
        Game::Poe2 => format!("https://www.pathofexile.com/trade2/exchange/poe2/{}/{}", encode(league, "%20"), search_id),
    }
}

/// API path (relative to `https://www.pathofexile.com`) to POST a search body to.
pub fn trade_search_path(game: Game, league: &str) -> String {
    match game {
        Game::Poe1 => format!("/api/trade/search/{}", encode(league, "%20")),
        Game::Poe2 => format!("/api/trade2/search/poe2/{}", encode(league, "%20")),
    }
}

/// API path (relative to `https://www.pathofexile.com`) to POST a bulk exchange body to.
pub fn trade_exchange_path(game: Game, league: &str) -> String {
    match game {
        Game::Poe1 => format!("/api/trade/exchange/{}", encode(league, "%20")),
        Game::Poe2 => format!("/api/trade2/exchange/poe2/{}", encode(league, "%20")),
    }
}

/// A search copied from the trade site's address bar.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeLink {
    pub game: Game,
    /// The league in the link.
    pub league: String,
    /// The search itself: the `query` part of a search request.
    pub query: Value,
}

impl TradeLink {
    /// What the search is for, as far as it says.
    pub fn title(&self) -> String {
        let text = |key: &str| {
            let v = self.query.get(key)?;
            v.as_str().or_else(|| v.get("option")?.as_str()).map(str::to_owned)
        };
        let parts: Vec<String> = ["name", "type", "term"].into_iter().filter_map(text).collect();
        if parts.is_empty() { "Search from the trade site".to_owned() } else { parts.join(" ") }
    }

    /// Body for the trade API's search.
    pub fn to_trade_json(&self) -> Value {
        json!({ "query": self.query, "sort": { "price": "asc" } })
    }
}

/// Why a trade site link cannot be searched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeLinkError {
    /// A bulk exchange, or another page of the trade site.
    NotASearch,
    /// The link only holds a number the trade site looks the search up by.
    Opaque,
}

/// Reads a trade site link (`https://www.pathofexile.com/trade/search/Covens/H4sI…`). `None` when
/// the text is not one. Nothing is looked up: the site's search ids are the search itself,
/// compressed, and `?q=` links spell it out.
pub fn parse_trade_link(text: &str) -> Option<Result<TradeLink, TradeLinkError>> {
    let text = text.trim();
    let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
    let (host, path) = rest.split_once('/')?;
    if host != "pathofexile.com" && !host.ends_with(".pathofexile.com") {
        return None;
    }
    let path = path.split('#').next().unwrap_or("");
    let (path, params) = path.split_once('?').unwrap_or((path, ""));
    let parts: Vec<String> = path.split('/').filter(|p| !p.is_empty()).map(decode).collect();
    let mut parts = parts.iter().map(String::as_str);
    let game = match parts.next()? {
        "trade" => Game::Poe1,
        "trade2" => Game::Poe2,
        _ => return None,
    };
    if parts.next() != Some("search") {
        return Some(Err(TradeLinkError::NotASearch));
    }
    let mut league = parts.next().unwrap_or("");
    // The realm comes before the league: always in the second game, on consoles in the first.
    if matches!(league, "poe2" | "xbox" | "sony") {
        league = parts.next().unwrap_or("");
    }
    let spelled = params.split('&').find_map(|p| p.strip_prefix("q=")).map(|q| decode(&q.replace('+', " ")));
    let query = match (parts.next(), spelled) {
        (Some(id), _) => unpack_search_id(id),
        (None, Some(q)) => serde_json::from_str::<Value>(&q).ok().map(|mut v| v.get_mut("query").map(Value::take).unwrap_or(v)),
        (None, None) => return Some(Err(TradeLinkError::NotASearch)),
    };
    Some(match query.filter(Value::is_object) {
        Some(query) => Ok(TradeLink { game, league: league.to_owned(), query }),
        None => Err(TradeLinkError::Opaque),
    })
}

/// The search a trade site search id stands for: gzipped JSON in URL-safe base64.
fn unpack_search_id(id: &str) -> Option<Value> {
    /// Far more than any search; a link is not to be trusted to unpack to something small.
    const MAX: u64 = 256 * 1024;
    let packed = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(id.trim_end_matches('=')).ok()?;
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(packed.as_slice()).take(MAX).read_to_end(&mut json).ok()?;
    serde_json::from_slice(&json).ok()
}

/// Undoes percent-encoding; what is not valid stays as it is.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3)).flatten().and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_link_holds_its_search() {
        // The id the trade site gave for a Headhunter search on 10 December 2026.
        let id = "H4sIAAAAAAAAAzXMMQ6AIBBE0auYqT0BpZWFNzAUa1gjCaKBxcQQ7u5S2L6fmYosJCXDVFy3-CvCgB7ygbbAaCMinaw2M7mjROGEEfLe3RYmOTgNEwdR7U96tNa_U3TKuw-66sE22z7S7TUccQAAAA";
        let link = parse_trade_link(&format!(" https://www.pathofexile.com/trade/search/Hardcore%20Covens/{id} ")).unwrap().unwrap();
        assert_eq!((link.game, link.league.as_str(), link.title().as_str()), (Game::Poe1, "Hardcore Covens", "Headhunter Leather Belt"));
        let body = link.to_trade_json();
        assert_eq!(body["query"]["status"]["option"], "available");
        assert_eq!(body["sort"]["price"], "asc");
        // Live pages, other languages and the second game's realm.
        for url in [format!("https://de.pathofexile.com/trade/search/Covens/{id}/live"), format!("pathofexile.com/trade/search/Covens/{id}#top")] {
            assert_eq!(parse_trade_link(&url).unwrap().unwrap().league, "Covens");
        }
        let two = parse_trade_link(&format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{id}")).unwrap().unwrap();
        assert_eq!((two.game, two.league.as_str()), (Game::Poe2, "Standard"));
        // A link that spells the search out.
        let q = parse_trade_link("https://www.pathofexile.com/trade/search/Covens?q=%7B%22query%22:%7B%22type%22:%7B%22option%22:%22Vaal%20Regalia%22%7D%7D%7D").unwrap().unwrap();
        assert_eq!(q.title(), "Vaal Regalia");
    }

    #[test]
    fn other_text_and_other_links_are_not_searches() {
        for text in ["Headhunter", "", "a/b", "https://example.com/trade/search/Covens/H4sI", "https://www.pathofexile.com/forum", "https://notpathofexile.com/trade/search/Covens/x"] {
            assert_eq!(parse_trade_link(text), None, "{text}");
        }
        let err = |url: &str| parse_trade_link(url).unwrap().unwrap_err();
        assert_eq!(err("https://www.pathofexile.com/trade/search/Covens/Xe3LkJqt5"), TradeLinkError::Opaque, "the short ids of old");
        assert_eq!(err("https://www.pathofexile.com/trade/search/Covens/%E2%9C%93%zz"), TradeLinkError::Opaque);
        assert_eq!(err("https://www.pathofexile.com/trade/exchange/Covens/abc"), TradeLinkError::NotASearch);
        assert_eq!(err("https://www.pathofexile.com/trade/search/Covens"), TradeLinkError::NotASearch);
        // Something that unpacks to endless zeros is cut off, and then is no JSON.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut gz, &vec![b' '; 8 << 20]).unwrap();
        let bomb = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
        assert_eq!(err(&format!("https://www.pathofexile.com/trade/search/Covens/{bomb}")), TradeLinkError::Opaque);
    }
}
