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

pub mod cache;
pub mod error;
pub mod http;
pub mod icons;
pub mod ninja;
pub mod poeprices;
pub mod ratelimit;
pub mod secrets;
pub mod stash;
pub mod trade;

pub use cache::{Cached, DEFAULT_DATA_MAX_AGE, DataCache};
pub use error::NetError;
pub use http::{DEFAULT_USER_AGENT, HttpBytes, HttpRequest, HttpResponse, Method, Transport, UreqTransport};
pub use icons::{ICON_CDN, ICON_HOSTS, IconCache, MAX_ICON_BYTES, static_icon_url};
pub use ninja::{Confidence, DEFAULT_PRICE_MAX_AGE, LookupHints, NinjaClient, NinjaLeague, NinjaTypes, PriceEntry, PriceIndex, PriceValue, Rates};
pub use poeprices::{PoePricesClient, PriceEstimate};
pub use ratelimit::{Clock, FakeClock, LimitMode, LimiterConfig, PolicySnapshot, RateLimitHeaders, RateLimiter, RateRule, SystemClock};
pub use secrets::{POESESSID_KEY, SECRET_APPLICATION, Secret, SecretBackend, SecretStore, valid_poesessid};
pub use stash::{
    STASH_ENDPOINT, STASH_ORIGIN, StashClient, StashFetch, StashItem, StashPage, StashProgress, StashSnapshot, StashStop, StashTab, Valuation,
    ValuedItem, normalize_account_name, parse_account_name, parse_stash_page, seed_stash_defaults, stash_limiter, tab_subtotals, value_items,
};
pub use trade::{
    ClientConfig, DataKind, ExchangeListing, ExchangeOffer, ExchangeResult, FETCH_BATCH, ItemEntry, ItemGroup, League, ListedItem, Listing,
    OnlineStatus, Price, SearchResult, StatEntry, StatGroup, StaticEntry, StaticGroup, TradeClient, exchange_body, parse_exchange,
    parse_fetch, parse_items, parse_leagues, parse_listing, parse_static, parse_stats, simple_search_body, strip_markup,
};
pub use sextant_core::game::Game;
