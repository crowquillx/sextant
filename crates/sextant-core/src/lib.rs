//! Pure game logic of Sextant: clipboard item parsing, trade stat matching and trade query building
//! for Path of Exile 1 and 2.
//!
//! ```no_run
//! use sextant_core::{Game, GameData, PriceQuery, Profile, QueryDefaults, parse_item};
//!
//! # fn demo(stats: &str, items: &str, statics: &str, clipboard: &str) -> Result<(), Box<dyn std::error::Error>> {
//! let data = GameData::from_json(Game::Poe2, stats, items, statics)?;
//! let item = parse_item(clipboard, Game::Poe2, &data)?;
//! let query = PriceQuery::suggest(&item, Profile::QuickPrice, &QueryDefaults::default());
//! let body = match query.to_exchange_json() {
//!     Some(exchange) => exchange, // POST /api/trade2/exchange/poe2/{league}
//!     None => query.to_trade_json(), // POST /api/trade2/search/poe2/{league}
//! };
//! # let _ = body;
//! # Ok(())
//! # }
//! ```

pub mod category;
pub mod data;
pub mod game;
pub mod item;
pub mod links;
pub mod map_danger;
pub mod pseudo;
pub mod query;
pub mod stats;

pub use category::{category_table, trade_category};
pub use data::{DataError, GameData, ItemEntry, StatEntry, StaticEntry};
pub use game::Game;
pub use item::{
    Affix, ClusterJewelInfo, DamageRange, Defences, DpsSummary, FlaskInfo, FlaskKind, GemInfo, HeistInfo, Influence, ItemFlags, LogbookArea, MapInfo,
    ModInfo, ModKind, Modifier, ParseError, ParsedItem, PriceNote, Property, Rarity, Requirements, RollRange, Sockets, StackSize, WeaponStats,
    parse_item,
};
pub use links::{craft_of_exile_url, poedb_url, trade_exchange_path, trade_exchange_url, trade_search_path, trade_site_url, wiki_url};
pub use map_danger::{DangerRule, MapModWarning, Severity, analyze_map_mods, default_danger_rules};
pub use pseudo::{PseudoStat, compute_pseudos};
pub use query::{
    ExchangeQuery, ListedWithin, ListingStatus, MiscFilters, PriceFilter, PriceQuery, Profile, QueryDefaults, RangeFilter, StatFilter, StatSource,
};
pub use stats::{MatchContext, StatMatch, match_stat};
