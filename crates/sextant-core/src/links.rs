//! Helper links to external sites for an item.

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

/// poedb search page for the item.
pub fn poedb_url(item: &ParsedItem) -> String {
    let host = match item.game {
        Game::Poe1 => "https://poedb.tw/us/search?q=",
        Game::Poe2 => "https://poe2db.tw/us/search?q=",
    };
    format!("{host}{}", encode(subject(item), "+"))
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
