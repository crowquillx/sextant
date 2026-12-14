//! Networking for Sextant: the official trade API of both games, poe.ninja
//! prices and the poeprices.info estimator.
//!
//! Everything is blocking and meant to be called from worker threads.
//!
//! ```no_run
//! use sextant_core::game::Game;
//! use sextant_net::{ClientConfig, TradeClient, simple_search_body};
//!
//! let client = TradeClient::new(Game::Poe1, ClientConfig::default())?;
//! let found = client.search("Standard", &simple_search_body(Some("Tabula Rasa"), Some("Simple Robe"), true))?;
//! let listings = client.fetch(&found.result[..found.result.len().min(10)], &found.id)?;
//! for l in &listings {
//!     println!("{:?} from {} — {:?}", l.price, l.account, l.whisper);
//! }
//! # Ok::<(), sextant_net::NetError>(())
//! ```

pub mod builds;
pub mod cache;
pub mod error;
pub mod http;
pub mod icons;
pub mod live;
pub mod merchant;
pub mod ninja;
pub mod poeprices;
pub mod ratelimit;
pub mod repoe;
pub mod secrets;
pub mod stash;
pub mod trade;
pub mod treedata;

pub use builds::{
    BuildFetcher, LeagueMeta, MAX_BUILD_BYTES, MAX_BUILD_FILE_BYTES, MetaBuilds, MetaEntry, build_planner_dirs, build_planner_dirs_in, list_build_files,
    ninja_builds_url, parse_build_index, write_build_file,
};
pub use builds::{CharacterImporter, PlannerBuildFile, PlannerDir, PlannerOrigin, find_build_planner_dirs, find_build_planner_dirs_for_user, planner_build_files, write_build_file_with};
pub use cache::{Cached, DEFAULT_DATA_MAX_AGE, DataCache};
pub use error::NetError;
pub use http::{DEFAULT_USER_AGENT, HttpBytes, HttpRequest, HttpResponse, Method, Transport, UreqTransport};
pub use icons::{ICON_CDN, ICON_HOSTS, IconCache, MAX_ICON_BYTES, static_icon_url};
pub use live::{LiveEnd, LiveEvent, LiveTarget};
pub use merchant::{
    ConvertedIncome, DEFAULT_SALE_CAP, DayIncome, MERCHANT_ASSUMED_POLICY, MERCHANT_ENDPOINT, MERCHANT_MIN_POLL, MERCHANT_ORIGIN, MerchantClient, Sale,
    SaleLog, csv_field, merchant_limiter, parse_history, seed_merchant_defaults,
};
pub use ninja::{
    Confidence, Conversion, DEFAULT_PRICE_MAX_AGE, LookupHints, NinjaClient, NinjaLeague, NinjaTypes, POE1_EXCHANGE_TYPES, POE1_HEAVY_ITEM_TYPES,
    POE1_ITEM_TYPES, POE2_EXCHANGE_TYPES, POE2_ITEM_TYPES, PriceEntry, PriceIndex, PriceMatch, PriceValue, PricedItem, Rates, TradeStat, Unpriced, template_matches,
};
pub use poeprices::{PoePricesClient, PriceEstimate, SERVICE_GONE, parse_estimate, plain_item_text};
pub use ratelimit::{Clock, FakeClock, LimitMode, LimiterConfig, PolicySnapshot, RateLimitHeaders, RateLimiter, RateRule, SystemClock};
pub use repoe::{CachedModTable, DEFAULT_REPOE_MAX_AGE, REPOE_ORIGIN, RepoeClient, RepoeFiles};
pub use secrets::{POESESSID_KEY, SECRET_APPLICATION, Secret, SecretBackend, SecretStore, extract_poesessid, valid_poesessid};
pub use stash::{
    CHARACTER_ENDPOINT, CHARACTER_TAB, Character, CharacterInventory, LayoutSlot, STASH_ENDPOINT, STASH_ORIGIN, SnapshotChange, StashClient, StashFetch, StashItem,
    StashPage, StashProgress, StashSnapshot, StashStop, StashTab, TabLayout, UNREADABLE_TAB_KINDS, UnvaluedItem, Valuation, ValuedItem,
    cap_history_per_series, comparable_snapshots, normalize_account_name, parse_account_name, parse_character_items, parse_characters, parse_stash_page, seed_stash_defaults,
    stash_limiter, tab_subtotals, value_items,
};
pub use trade::{
    ClientConfig, DataKind, ExchangeListing, ExchangeOffer, ExchangeResult, FETCH_BATCH, FetchMany, ItemEntry, ItemExtended, ItemFlags, ItemGroup,
    ItemProperty, ItemSocket, League, LeagueInfo, ListedItem, ListedMod, Listing, ListingAction, ModKind, ModMagnitude, ModTier, OnlineStatus, Price,
    SearchResult, StatEntry, StatGroup, StaticEntry, StaticGroup, TRADE_ORIGIN, TradeClient, TravelOutcome, current_challenge_league, exchange_body,
    exchange_body_with, is_permanent_league, is_private_league, is_variant_league, parse_exchange, parse_fetch, parse_items, parse_league_list,
    parse_leagues, parse_listed_item, parse_listing, parse_static, parse_stats, pick_challenge_league, simple_search_body, strip_markup, token_expiry,
};
pub use treedata::{MAX_TREE_ART_BYTES, MAX_TREE_BYTES, POE1_KNOWN_TAGS, POE2_KNOWN_VERSIONS, TREE_API_ORIGIN, TREE_MAX_AGE, TREE_RAW_ORIGIN, TREE_VERSIONS_MAX_AGE, TreeClient};
pub use sextant_core::game::Game;
