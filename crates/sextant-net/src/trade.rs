//! Client for the official trade API of Path of Exile 1 and 2.
//!
//! All calls are blocking and meant to run on a worker thread. Every request goes
//! through a shared [`RateLimiter`]; a 429 is never retried automatically.

use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, HttpResponse, Transport, UreqTransport, url_encode};
use crate::ratelimit::RateLimiter;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sextant_core::game::Game;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

/// Maximum number of listing ids accepted by one `fetch` call.
pub const FETCH_BATCH: usize = 10;

/// Connection settings shared by the clients in this crate.
#[derive(Clone)]
pub struct ClientConfig {
    /// `User-Agent` header value.
    pub user_agent: String,
    /// Optional `POESESSID` cookie value. Only needed for [`TradeClient::whisper`]
    /// and for seeing whisper/hideout tokens in listings. Never logged.
    pub poesessid: Option<String>,
    /// Optional proxy URL (`http://`, `socks5://`).
    pub proxy: Option<String>,
    /// Whole-request timeout.
    pub timeout: Duration,
    /// Scheme + host, overridable for tests.
    pub base_url: String,
    /// Realm for PoE1 (`None` = PC). PoE2 always uses `poe2`.
    pub realm: Option<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_USER_AGENT.to_string(),
            poesessid: None,
            proxy: None,
            timeout: Duration::from_secs(20),
            base_url: "https://www.pathofexile.com".to_string(),
            realm: None,
        }
    }
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("user_agent", &self.user_agent)
            .field("poesessid", &self.poesessid.as_ref().map(|_| "<redacted>"))
            .field("proxy", &self.proxy)
            .field("timeout", &self.timeout)
            .field("base_url", &self.base_url)
            .field("realm", &self.realm)
            .finish()
    }
}

/// The large reference documents under `/data/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DataKind {
    /// Trade leagues.
    Leagues,
    /// Searchable stats (mods).
    Stats,
    /// Searchable item names and base types.
    Items,
    /// Static entries: currencies, fragments, … with their exchange ids.
    Static,
}

impl DataKind {
    /// Path segment and cache-key suffix.
    pub fn as_str(self) -> &'static str {
        match self {
            DataKind::Leagues => "leagues",
            DataKind::Stats => "stats",
            DataKind::Items => "items",
            DataKind::Static => "static",
        }
    }
}

/// A trade league.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct League {
    /// Id used in URLs.
    pub id: String,
    /// Realm (`pc`, `xbox`, `sony`, `poe2`).
    #[serde(default)]
    pub realm: Option<String>,
    /// Display text.
    #[serde(default)]
    pub text: String,
}

/// Generic `{ "result": [...] }` envelope of the data documents.
#[derive(Clone, Debug, Deserialize)]
pub struct DataDocument<T> {
    /// Groups.
    pub result: Vec<T>,
}

/// A group of stats (`Pseudo`, `Explicit`, …).
#[derive(Clone, Debug, Deserialize)]
pub struct StatGroup {
    /// Group id.
    pub id: String,
    /// Display label.
    #[serde(default)]
    pub label: String,
    /// Stats in the group.
    #[serde(default)]
    pub entries: Vec<StatEntry>,
}

/// One searchable stat.
#[derive(Clone, Debug, Deserialize)]
pub struct StatEntry {
    /// Id such as `explicit.stat_3299347043`.
    pub id: String,
    /// Template text with `#` placeholders.
    #[serde(default)]
    pub text: String,
    /// Stat type (`explicit`, `implicit`, `pseudo`, …).
    #[serde(default, rename = "type")]
    pub kind: String,
    /// Raw option list for enumerated stats.
    #[serde(default)]
    pub option: Option<Value>,
}

/// A group of items (`Accessories`, `Armour`, …).
#[derive(Clone, Debug, Deserialize)]
pub struct ItemGroup {
    /// Group id.
    pub id: String,
    /// Display label.
    #[serde(default)]
    pub label: String,
    /// Items in the group.
    #[serde(default)]
    pub entries: Vec<ItemEntry>,
}

/// One searchable item: a base type, or a unique (`name` + `type`).
#[derive(Clone, Debug, Deserialize)]
pub struct ItemEntry {
    /// Base type.
    #[serde(default, rename = "type")]
    pub base_type: String,
    /// Unique name.
    #[serde(default)]
    pub name: Option<String>,
    /// Display text.
    #[serde(default)]
    pub text: Option<String>,
    /// Discriminator for variants (`legacy`, …).
    #[serde(default)]
    pub disc: Option<String>,
    /// Raw flags (`{"unique": true}`).
    #[serde(default)]
    pub flags: Option<Value>,
}

impl ItemEntry {
    /// Whether this entry is a unique item.
    pub fn is_unique(&self) -> bool {
        self.flags.as_ref().and_then(|f| f.get("unique")).and_then(Value::as_bool).unwrap_or(false)
    }
}

/// A group of static entries (`Currency`, `Fragments`, …).
#[derive(Clone, Debug, Deserialize)]
pub struct StaticGroup {
    /// Group id.
    pub id: String,
    /// Display label (may be null for separators).
    #[serde(default)]
    pub label: Option<String>,
    /// Entries in the group.
    #[serde(default)]
    pub entries: Vec<StaticEntry>,
}

/// A currency-like entry usable in bulk exchange queries.
#[derive(Clone, Debug, Deserialize)]
pub struct StaticEntry {
    /// Exchange id (`chaos`, `divine`, …).
    pub id: String,
    /// Full item name.
    #[serde(default)]
    pub text: String,
    /// Icon path relative to the CDN.
    #[serde(default)]
    pub image: Option<String>,
}

/// Parses the leagues document.
pub fn parse_leagues(json: &str) -> Result<Vec<League>, NetError> {
    Ok(serde_json::from_str::<DataDocument<League>>(json)?.result)
}
/// Parses the stats document.
pub fn parse_stats(json: &str) -> Result<Vec<StatGroup>, NetError> {
    Ok(serde_json::from_str::<DataDocument<StatGroup>>(json)?.result)
}
/// Parses the items document.
pub fn parse_items(json: &str) -> Result<Vec<ItemGroup>, NetError> {
    Ok(serde_json::from_str::<DataDocument<ItemGroup>>(json)?.result)
}
/// Parses the static document.
pub fn parse_static(json: &str) -> Result<Vec<StaticGroup>, NetError> {
    Ok(serde_json::from_str::<DataDocument<StaticGroup>>(json)?.result)
}

/// Result of a search: the query id and matching listing ids (fetch them in batches).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct SearchResult {
    /// Query id; also the last path segment of the trade-site URL.
    pub id: String,
    /// Total number of matches on the server.
    #[serde(default)]
    pub total: u64,
    /// Listing ids, best match first (at most 100).
    #[serde(default)]
    pub result: Vec<String>,
    /// `true` when the server relaxed the query.
    #[serde(default)]
    pub inexact: bool,
}

/// Online state of the seller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnlineStatus {
    /// Online and available.
    Online,
    /// Online but AFK.
    Afk,
    /// Not online (always the case for instant-buyout listings).
    Offline,
}

/// Asking price of a listing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Price {
    /// Amount.
    pub amount: f64,
    /// Currency id (`chaos`, `divine`, `exalted`, …).
    pub currency: String,
    /// Price note type (`~price` = fixed, `~b/o` = buyout).
    pub kind: String,
}

/// The item part of a listing.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ListedItem {
    /// Rare/unique name (empty for normal/magic items).
    pub name: String,
    /// Type line.
    pub type_line: String,
    /// Base type.
    pub base_type: String,
    /// Rarity (`Normal`, `Magic`, `Rare`, `Unique`, …).
    pub rarity: Option<String>,
    /// Item level.
    pub ilvl: Option<u32>,
    /// Icon URL.
    pub icon: Option<String>,
    /// Corrupted flag.
    pub corrupted: bool,
    /// Identified flag.
    pub identified: bool,
    /// Stack size for stackables.
    pub stack_size: Option<u32>,
    /// Seller's price note.
    pub note: Option<String>,
    /// Enchant mod lines.
    pub enchant_mods: Vec<String>,
    /// Implicit mod lines.
    pub implicit_mods: Vec<String>,
    /// Explicit mod lines.
    pub explicit_mods: Vec<String>,
    /// Crafted mod lines.
    pub crafted_mods: Vec<String>,
    /// Fractured mod lines.
    pub fractured_mods: Vec<String>,
    /// Rune / socketed-augment mod lines (PoE2).
    pub rune_mods: Vec<String>,
}

impl ListedItem {
    /// `name typeLine` without a leading space when the name is empty.
    pub fn full_name(&self) -> String {
        if self.name.is_empty() { self.type_line.clone() } else { format!("{} {}", self.name, self.type_line) }
    }
}

/// One fetched trade listing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Listing {
    /// Listing id.
    pub id: String,
    /// Asking price, absent for unpriced listings.
    pub price: Option<Price>,
    /// Seller account name (`name#1234`).
    pub account: String,
    /// Seller's last character name (whisper target).
    pub character: Option<String>,
    /// Seller's online state.
    pub status: OnlineStatus,
    /// When the listing was indexed (RFC 3339).
    pub indexed: Option<String>,
    /// Ready-made whisper text to paste into game chat.
    pub whisper: Option<String>,
    /// Token for [`TradeClient::whisper`]; only present with a logged-in session.
    pub whisper_token: Option<String>,
    /// Token for the "travel to hideout" action; only present with a logged-in session.
    pub hideout_token: Option<String>,
    /// Stash tab name.
    pub stash_name: Option<String>,
    /// Zero-based stash position.
    pub stash_pos: Option<(u32, u32)>,
    /// Gold fee for buying through the merchant (async trade); present on instant-buyout listings.
    pub gold_fee: Option<u64>,
    /// `true` when the listing can be bought without the seller being online
    /// (PoE1 merchant tabs / PoE2 instant buyout). Derived from the presence of a fee or hideout token.
    pub instant_buyout: bool,
    /// The item.
    pub item: ListedItem,
}

impl Listing {
    /// Whether a direct-whisper token is available.
    pub fn has_whisper_token(&self) -> bool {
        self.whisper_token.is_some()
    }
}

/// Converts PoE2 rich-text markup (`[Resistances|Cold Resistance]`, `[Cold]`) to plain text.
pub fn strip_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find(']') {
            Some(close) => {
                let inner = &after[..close];
                out.push_str(inner.rsplit('|').next().unwrap_or(inner));
                rest = &after[close + 1..];
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn mod_lines(item: &Value, key: &str) -> Vec<String> {
    item.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|m| match m {
                    Value::String(s) => Some(strip_markup(s)),
                    Value::Object(o) => o.get("description").and_then(Value::as_str).map(strip_markup),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn status_of(account: &Value) -> OnlineStatus {
    match account.get("online") {
        Some(Value::Object(o)) => match o.get("status").and_then(Value::as_str) {
            Some("afk") => OnlineStatus::Afk,
            _ => OnlineStatus::Online,
        },
        Some(Value::Bool(true)) => OnlineStatus::Online,
        _ => OnlineStatus::Offline,
    }
}

/// Parses one element of a fetch response's `result` array. Returns `None` for
/// `null` entries (listings that vanished between search and fetch).
pub fn parse_listing(v: &Value) -> Option<Listing> {
    let listing = v.get("listing")?;
    let item = v.get("item").filter(|i| i.is_object())?;
    let account = listing.get("account").cloned().unwrap_or(Value::Null);
    let price = listing.get("price").filter(|p| p.is_object()).and_then(|p| {
        Some(Price {
            amount: p.get("amount").and_then(Value::as_f64)?,
            currency: str_of(p, "currency")?,
            kind: str_of(p, "type").unwrap_or_default(),
        })
    });
    let stash = listing.get("stash").filter(|s| s.is_object());
    let gold_fee = listing.get("fee").and_then(Value::as_u64);
    let hideout_token = str_of(listing, "hideout_token");
    Some(Listing {
        id: str_of(v, "id").unwrap_or_default(),
        price,
        account: str_of(&account, "name").unwrap_or_default(),
        character: str_of(&account, "lastCharacterName"),
        status: status_of(&account),
        indexed: str_of(listing, "indexed"),
        whisper: str_of(listing, "whisper"),
        whisper_token: str_of(listing, "whisper_token"),
        stash_name: stash.and_then(|s| str_of(s, "name")),
        stash_pos: stash.and_then(|s| Some((s.get("x")?.as_u64()? as u32, s.get("y")?.as_u64()? as u32))),
        instant_buyout: gold_fee.is_some() || hideout_token.is_some(),
        gold_fee,
        hideout_token,
        item: ListedItem {
            name: str_of(item, "name").unwrap_or_default(),
            type_line: str_of(item, "typeLine").unwrap_or_default(),
            base_type: str_of(item, "baseType").unwrap_or_default(),
            rarity: str_of(item, "rarity"),
            ilvl: item.get("ilvl").and_then(Value::as_u64).map(|n| n as u32),
            icon: str_of(item, "icon"),
            corrupted: item.get("corrupted").and_then(Value::as_bool).unwrap_or(false),
            identified: item.get("identified").and_then(Value::as_bool).unwrap_or(true),
            stack_size: item.get("stackSize").and_then(Value::as_u64).map(|n| n as u32),
            note: str_of(item, "note"),
            enchant_mods: mod_lines(item, "enchantMods"),
            implicit_mods: mod_lines(item, "implicitMods"),
            explicit_mods: mod_lines(item, "explicitMods"),
            crafted_mods: mod_lines(item, "craftedMods"),
            fractured_mods: mod_lines(item, "fracturedMods"),
            rune_mods: mod_lines(item, "runeMods"),
        },
    })
}

/// Parses a whole fetch response body.
pub fn parse_fetch(json: &str) -> Result<Vec<Listing>, NetError> {
    let v: Value = serde_json::from_str(json)?;
    let arr = v.get("result").and_then(Value::as_array).ok_or_else(|| NetError::Decode("fetch: missing result".into()))?;
    Ok(arr.iter().filter_map(parse_listing).collect())
}

/// One side-by-side offer inside a bulk-exchange listing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExchangeOffer {
    /// Currency the buyer pays.
    pub pay_currency: String,
    /// Amount the buyer pays per lot.
    pub pay_amount: f64,
    /// Currency/item the buyer receives.
    pub get_currency: String,
    /// Amount the buyer receives per lot.
    pub get_amount: f64,
    /// Seller's stock of the received item.
    pub stock: Option<u64>,
    /// Whisper fragment for the paid side (`{0} Chaos Orb`).
    pub pay_whisper: Option<String>,
    /// Whisper fragment for the received side (`{0} Divine Orb`).
    pub get_whisper: Option<String>,
}

impl ExchangeOffer {
    /// Price of one received unit in the paid currency.
    pub fn unit_price(&self) -> f64 {
        if self.get_amount > 0.0 { self.pay_amount / self.get_amount } else { f64::INFINITY }
    }
}

/// One seller in a bulk-exchange result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExchangeListing {
    /// Listing id.
    pub id: String,
    /// Seller account name.
    pub account: String,
    /// Seller's last character name.
    pub character: Option<String>,
    /// Seller's online state.
    pub status: OnlineStatus,
    /// When the listing was indexed.
    pub indexed: Option<String>,
    /// Whisper template with `{0}` (what you get) and `{1}` (what you pay).
    pub whisper: Option<String>,
    /// Token for direct whispers (session only).
    pub whisper_token: Option<String>,
    /// Offers (usually one).
    pub offers: Vec<ExchangeOffer>,
}

impl ExchangeListing {
    /// Builds the whisper for buying `lots` multiples of offer `offer_index`.
    pub fn whisper_text(&self, offer_index: usize, lots: f64) -> Option<String> {
        let offer = self.offers.get(offer_index)?;
        let fmt_amount = |a: f64| if a.fract() == 0.0 { format!("{a:.0}") } else { format!("{a}") };
        let get = offer.get_whisper.as_ref()?.replace("{0}", &fmt_amount(offer.get_amount * lots));
        let pay = offer.pay_whisper.as_ref()?.replace("{0}", &fmt_amount(offer.pay_amount * lots));
        Some(self.whisper.as_ref()?.replace("{0}", &get).replace("{1}", &pay))
    }
}

/// Result of a bulk-exchange query, cheapest first as returned by the server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExchangeResult {
    /// Query id.
    pub id: String,
    /// Total number of matching sellers.
    pub total: u64,
    /// Sellers in server order.
    pub listings: Vec<ExchangeListing>,
}

/// JSON object that keeps its key order (the exchange result is an ordered map).
struct OrderedEntries(Vec<Value>);

impl<'de> Deserialize<'de> for OrderedEntries {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = OrderedEntries;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map or array of exchange listings")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some((_, v)) = map.next_entry::<String, Value>()? {
                    out.push(v);
                }
                Ok(OrderedEntries(out))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = seq.next_element::<Value>()? {
                    out.push(v);
                }
                Ok(OrderedEntries(out))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OrderedEntries(Vec::new()))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Deserialize)]
struct RawExchange {
    #[serde(default)]
    id: String,
    #[serde(default)]
    total: Option<u64>,
    result: OrderedEntries,
}

/// Parses an exchange response body.
pub fn parse_exchange(json: &str) -> Result<ExchangeResult, NetError> {
    let raw: RawExchange = serde_json::from_str(json)?;
    let listings: Vec<ExchangeListing> = raw
        .result
        .0
        .iter()
        .filter_map(|v| {
            let listing = v.get("listing")?;
            let account = listing.get("account").cloned().unwrap_or(Value::Null);
            let offers = listing
                .get("offers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            let pay = o.get("exchange")?;
                            let get = o.get("item")?;
                            Some(ExchangeOffer {
                                pay_currency: str_of(pay, "currency")?,
                                pay_amount: pay.get("amount")?.as_f64()?,
                                get_currency: str_of(get, "currency")?,
                                get_amount: get.get("amount")?.as_f64()?,
                                stock: get.get("stock").and_then(Value::as_u64),
                                pay_whisper: str_of(pay, "whisper"),
                                get_whisper: str_of(get, "whisper"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(ExchangeListing {
                id: str_of(v, "id").unwrap_or_default(),
                account: str_of(&account, "name").unwrap_or_default(),
                character: str_of(&account, "lastCharacterName"),
                status: status_of(&account),
                indexed: str_of(listing, "indexed"),
                whisper: str_of(listing, "whisper"),
                whisper_token: str_of(listing, "whisper_token"),
                offers,
            })
        })
        .collect();
    Ok(ExchangeResult { id: raw.id, total: raw.total.unwrap_or(listings.len() as u64), listings })
}

/// Blocking client for one game's trade API.
#[derive(Clone)]
pub struct TradeClient {
    game: Game,
    cfg: ClientConfig,
    transport: Arc<dyn Transport>,
    limiter: Arc<RateLimiter>,
}

impl TradeClient {
    /// Creates a client using the real network and the process-wide limiter.
    pub fn new(game: Game, cfg: ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::new(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_parts(game, cfg, transport, RateLimiter::global()))
    }

    /// Creates a client from explicit parts (custom limiter, mock transport).
    pub fn with_parts(game: Game, cfg: ClientConfig, transport: Arc<dyn Transport>, limiter: Arc<RateLimiter>) -> Self {
        Self { game, cfg, transport, limiter }
    }

    /// The game this client talks to.
    pub fn game(&self) -> Game {
        self.game
    }

    /// The limiter in use (for status display via [`RateLimiter::snapshot`]).
    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Replaces the session cookie.
    pub fn set_poesessid(&mut self, id: Option<String>) {
        self.cfg.poesessid = id.filter(|s| !s.trim().is_empty());
    }

    fn api(&self) -> String {
        format!("{}/api/{}", self.cfg.base_url.trim_end_matches('/'), self.game.trade_api_segment())
    }

    fn realm(&self) -> Option<&str> {
        match self.game {
            Game::Poe2 => Some("poe2"),
            Game::Poe1 => self.cfg.realm.as_deref().filter(|r| !r.is_empty() && *r != "pc"),
        }
    }

    /// `/{realm}/{league}` or `/{league}` for search and exchange paths.
    fn league_path(&self, league: &str) -> String {
        match self.realm() {
            Some(r) => format!("{}/{}", url_encode(r), url_encode(league)),
            None => url_encode(league),
        }
    }

    /// URL of the trade-site page for a query id, for "open in browser".
    pub fn site_url(&self, league: &str, query_id: &str) -> String {
        format!(
            "{}/{}/search/{}/{}",
            self.cfg.base_url.trim_end_matches('/'),
            self.game.trade_site_segment(),
            self.league_path(league),
            url_encode(query_id)
        )
    }

    fn send(&self, endpoint: &str, mut req: HttpRequest) -> Result<HttpResponse, NetError> {
        req = req.header("User-Agent", self.cfg.user_agent.clone()).header("Accept", "application/json");
        if let Some(id) = &self.cfg.poesessid {
            req = req.header("Cookie", format!("POESESSID={id}"));
        }
        self.limiter.acquire(endpoint)?;
        let resp = self.transport.execute(&req)?;
        let blocked = self.limiter.update(endpoint, &resp);
        if resp.status == 429 {
            return Err(NetError::RateLimited {
                retry_after: blocked.unwrap_or(Duration::from_secs(60)),
                policy: resp.header("x-rate-limit-policy").map(str::to_string),
                local: false,
            });
        }
        if !resp.is_success() {
            return Err(http_error(&resp));
        }
        Ok(resp)
    }

    /// Downloads one of the reference documents as raw JSON text.
    pub fn data_raw(&self, kind: DataKind) -> Result<String, NetError> {
        Ok(self.send("data", HttpRequest::get(format!("{}/data/{}", self.api(), kind.as_str())))?.body)
    }

    /// Trade leagues of this game.
    pub fn leagues(&self) -> Result<Vec<League>, NetError> {
        parse_leagues(&self.data_raw(DataKind::Leagues)?)
    }

    /// Stats document: raw JSON plus parsed groups.
    pub fn data_stats(&self) -> Result<(String, Vec<StatGroup>), NetError> {
        let raw = self.data_raw(DataKind::Stats)?;
        let parsed = parse_stats(&raw)?;
        Ok((raw, parsed))
    }

    /// Items document: raw JSON plus parsed groups.
    pub fn data_items(&self) -> Result<(String, Vec<ItemGroup>), NetError> {
        let raw = self.data_raw(DataKind::Items)?;
        let parsed = parse_items(&raw)?;
        Ok((raw, parsed))
    }

    /// Static document: raw JSON plus parsed groups.
    pub fn data_static(&self) -> Result<(String, Vec<StaticGroup>), NetError> {
        let raw = self.data_raw(DataKind::Static)?;
        let parsed = parse_static(&raw)?;
        Ok((raw, parsed))
    }

    /// Runs an item search. `body` is the trade-site query object (`{"query": …, "sort": …}`).
    pub fn search(&self, league: &str, body: &Value) -> Result<SearchResult, NetError> {
        let url = format!("{}/search/{}", self.api(), self.league_path(league));
        let resp = self.send("search", HttpRequest::post_json(url, body.to_string()))?;
        Ok(serde_json::from_str(&resp.body)?)
    }

    /// Fetches up to [`FETCH_BATCH`] listings of a search result.
    pub fn fetch(&self, ids: &[String], query_id: &str) -> Result<Vec<Listing>, NetError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if ids.len() > FETCH_BATCH {
            return Err(NetError::InvalidInput(format!("fetch accepts at most {FETCH_BATCH} ids, got {}", ids.len())));
        }
        let joined = ids.iter().map(|i| url_encode(i)).collect::<Vec<_>>().join(",");
        let mut url = format!("{}/fetch/{}?query={}", self.api(), joined, url_encode(query_id));
        if let Some(r) = self.realm() {
            url.push_str(&format!("&realm={}", url_encode(r)));
        }
        parse_fetch(&self.send("fetch", HttpRequest::get(url))?.body)
    }

    /// Runs a bulk (currency) exchange query (`{"query": {"have": [...], "want": [...]}, …}`).
    pub fn exchange(&self, league: &str, body: &Value) -> Result<ExchangeResult, NetError> {
        let url = format!("{}/exchange/{}", self.api(), self.league_path(league));
        let resp = self.send("exchange", HttpRequest::post_json(url, body.to_string()))?;
        parse_exchange(&resp.body)
    }

    /// Sends the listing's whisper through the website ("direct whisper").
    ///
    /// **Requires a logged-in session** ([`ClientConfig::poesessid`]) and acts on the
    /// user's account, so it must only be triggered by an explicit user action. The
    /// application's default path is pasting [`Listing::whisper`] into game chat instead.
    pub fn whisper(&self, token: &str) -> Result<(), NetError> {
        if self.cfg.poesessid.is_none() {
            return Err(NetError::SessionRequired);
        }
        let body = serde_json::json!({ "token": token }).to_string();
        let req = HttpRequest::post_json(format!("{}/whisper", self.api()), body).header("X-Requested-With", "XMLHttpRequest");
        let resp = self.send("whisper", req)?;
        let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        if v.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(api_error(&v).unwrap_or(NetError::Api { code: 0, message: "whisper was not sent".into() }));
        }
        Ok(())
    }
}

fn api_error(v: &Value) -> Option<NetError> {
    let e = v.get("error")?;
    Some(NetError::Api {
        code: e.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: e.get("message").and_then(Value::as_str).unwrap_or("unknown error").to_string(),
    })
}

/// Builds a [`NetError::Http`] from a non-2xx response, using the API's error message when present.
pub(crate) fn http_error(resp: &HttpResponse) -> NetError {
    let message = serde_json::from_str::<Value>(&resp.body)
        .ok()
        .and_then(|v| v.get("error")?.get("message")?.as_str().map(str::to_string))
        .unwrap_or_else(|| resp.body.chars().take(200).collect());
    NetError::Http { status: resp.status, message }
}

/// Convenience builder for the most common search body: by name and/or base type,
/// online sellers only, cheapest first.
pub fn simple_search_body(name: Option<&str>, base_type: Option<&str>, online_only: bool) -> Value {
    let mut query = serde_json::json!({
        "status": { "option": if online_only { "online" } else { "any" } },
        "stats": [{ "type": "and", "filters": [] }],
    });
    if let Some(n) = name {
        query["name"] = Value::String(n.to_string());
    }
    if let Some(t) = base_type {
        query["type"] = Value::String(t.to_string());
    }
    serde_json::json!({ "query": query, "sort": { "price": "asc" } })
}

/// Convenience builder for a bulk exchange body.
pub fn exchange_body(have: &[&str], want: &[&str], online_only: bool) -> Value {
    serde_json::json!({
        "query": {
            "status": { "option": if online_only { "online" } else { "any" } },
            "have": have,
            "want": want,
        },
        "sort": { "have": "asc" },
        "engine": "new",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;
    use crate::ratelimit::{FakeClock, LimitMode, LimiterConfig};

    const POE1_SEARCH: &str = include_str!("../../../testdata/net/poe1_search.json");
    const POE1_FETCH: &str = include_str!("../../../testdata/net/poe1_fetch.json");
    const POE1_EXCHANGE: &str = include_str!("../../../testdata/net/poe1_exchange.json");
    const POE2_SEARCH: &str = include_str!("../../../testdata/net/poe2_search.json");
    const POE2_FETCH: &str = include_str!("../../../testdata/net/poe2_fetch.json");
    const POE2_EXCHANGE: &str = include_str!("../../../testdata/net/poe2_exchange.json");

    const SEARCH_HEADERS: [(&str, &str); 4] = [
        ("x-rate-limit-policy", "trade-search-request-limit"),
        ("x-rate-limit-rules", "Ip"),
        ("x-rate-limit-ip", "5:10:60,15:60:300,30:300:1800,600:21600:3600"),
        ("x-rate-limit-ip-state", "1:10:0,1:60:0,1:300:0,1:21600:0"),
    ];

    fn client(game: Game, session: Option<&str>) -> (Arc<MockTransport>, TradeClient) {
        let t = Arc::new(MockTransport::default());
        let limiter = Arc::new(RateLimiter::with_clock(
            LimiterConfig { mode: LimitMode::Refuse, ..Default::default() },
            Arc::new(FakeClock::default()),
        ));
        let cfg = ClientConfig { poesessid: session.map(str::to_string), ..Default::default() };
        (t.clone(), TradeClient::with_parts(game, cfg, t, limiter))
    }

    #[test]
    fn parses_reference_documents_of_both_games() {
        for prefix in ["trade", "trade2"] {
            let read = |k: &str| {
                std::fs::read_to_string(format!("{}/../../testdata/api/{prefix}_data_{k}.json", env!("CARGO_MANIFEST_DIR"))).unwrap()
            };
            let leagues = parse_leagues(&read("leagues")).unwrap();
            assert!(leagues.iter().any(|l| l.id == "Standard"));
            let stats = parse_stats(&read("stats")).unwrap();
            assert!(stats.iter().map(|g| g.entries.len()).sum::<usize>() > 1000);
            assert!(stats.iter().any(|g| g.entries.iter().any(|e| e.kind == "explicit")));
            let items = parse_items(&read("items")).unwrap();
            assert!(items.iter().any(|g| g.entries.iter().any(|e| e.is_unique() && e.name.is_some())));
            let stat = parse_static(&read("static")).unwrap();
            assert!(stat.iter().any(|g| g.entries.iter().any(|e| e.id == "chaos" && e.text == "Chaos Orb")));
        }
    }

    #[test]
    fn poe1_search_and_fetch() {
        let (t, c) = client(Game::Poe1, None);
        t.push(200, &SEARCH_HEADERS, POE1_SEARCH);
        t.push(200, &[], POE1_FETCH);
        let body = simple_search_body(Some("Tabula Rasa"), Some("Simple Robe"), true);
        let res = c.search("Standard", &body).unwrap();
        assert_eq!(res.total, 83);
        assert_eq!(res.result.len(), 20);
        assert!(!res.inexact);
        let listings = c.fetch(&res.result[..5], &res.id).unwrap();
        assert_eq!(listings.len(), 5);
        let l = &listings[0];
        assert_eq!(l.item.name, "Tabula Rasa");
        assert_eq!(l.item.type_line, "Simple Robe");
        assert_eq!(l.item.full_name(), "Tabula Rasa Simple Robe");
        assert_eq!(l.item.ilvl, Some(83));
        assert!(l.item.identified && !l.item.corrupted);
        assert!(l.item.icon.as_deref().unwrap().starts_with("https://web.poecdn.com/"));
        let p = l.price.as_ref().unwrap();
        assert_eq!((p.amount, p.currency.as_str(), p.kind.as_str()), (15.0, "chaos", "~price"));
        assert_eq!(l.status, OnlineStatus::Online);
        assert_eq!(l.stash_name.as_deref(), Some("HANDEL"));
        assert_eq!(l.stash_pos, Some((4, 0)));
        assert!(l.whisper.as_deref().unwrap().contains("Hi, I would like to buy your Tabula Rasa Simple Robe listed for 15 chaos"));
        assert!(l.character.is_some() && l.account.contains('#'));
        assert!(!l.has_whisper_token() && !l.instant_buyout && l.gold_fee.is_none());
        assert_eq!(l.indexed.as_deref(), Some("2026-10-30T17:41:42Z"));
        // Second listing is corrupted with an implicit delivered as an object.
        assert!(listings[1].item.corrupted);
        assert_eq!(listings[1].item.implicit_mods, vec!["6% increased maximum Life"]);

        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade/search/Standard");
        assert_eq!(sent[0].method, crate::http::Method::Post);
        assert!(sent[0].headers.iter().any(|(k, v)| k == "User-Agent" && v.starts_with("sextant-overlay/")));
        assert!(!sent[0].headers.iter().any(|(k, _)| k == "Cookie"));
        assert!(sent[1].url.starts_with("https://www.pathofexile.com/api/trade/fetch/6f1ef2e9"));
        assert!(sent[1].url.contains("?query=") && !sent[1].url.contains("realm="));
        assert_eq!(sent[1].url.matches(',').count(), 4);
    }

    #[test]
    fn poe2_search_and_fetch_instant_buyout() {
        let (t, c) = client(Game::Poe2, None);
        t.push(200, &SEARCH_HEADERS, POE2_SEARCH);
        t.push(200, &[], POE2_FETCH);
        let res = c.search("Runes of Aldur", &simple_search_body(None, Some("Sapphire Ring"), false)).unwrap();
        assert_eq!(res.total, 10000);
        let listings = c.fetch(&res.result[..5], &res.id).unwrap();
        assert_eq!(listings.len(), 5);
        let l = &listings[0];
        assert_eq!(l.item.name, "Rift Grip");
        assert_eq!(l.item.rarity.as_deref(), Some("Rare"));
        assert_eq!(l.status, OnlineStatus::Offline);
        assert!(l.instant_buyout);
        assert_eq!(l.gold_fee, Some(8179));
        assert_eq!(l.price.as_ref().unwrap().kind, "~b/o");
        assert!(l.whisper.is_none());
        assert_eq!(l.item.implicit_mods, vec!["+27% to Cold Resistance"]);
        assert_eq!(l.item.explicit_mods[0], "27% increased Cold Damage");
        assert_eq!(l.item.explicit_mods.len(), 3);

        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/search/poe2/Runes%20of%20Aldur");
        assert!(sent[1].url.contains("/api/trade2/fetch/") && sent[1].url.ends_with("&realm=poe2"));
        assert_eq!(
            c.site_url("Standard", "abc"),
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc"
        );
    }

    #[test]
    fn exchange_keeps_server_order_and_builds_whispers() {
        let r = parse_exchange(POE1_EXCHANGE).unwrap();
        assert_eq!(r.total, 8);
        assert_eq!(r.listings.len(), 6);
        let first = &r.listings[0];
        assert_eq!(first.character.as_deref(), Some("Pikininny"));
        assert_eq!(first.status, OnlineStatus::Afk);
        let o = &first.offers[0];
        assert_eq!((o.pay_currency.as_str(), o.pay_amount, o.get_currency.as_str(), o.get_amount), ("chaos", 899.0, "divine", 1.0));
        assert_eq!(o.stock, Some(216));
        assert_eq!(o.unit_price(), 899.0);
        assert_eq!(
            first.whisper_text(0, 2.0).unwrap(),
            "@Pikininny Hi, I'd like to buy your 2 Divine Orb for my 1798 Chaos Orb in Standard"
        );
        // Server order (cheapest first) survives parsing even though keys are not sorted.
        let prices: Vec<f64> = r.listings.iter().map(|l| l.offers[0].unit_price()).collect();
        assert!(prices.windows(2).all(|w| w[0] <= w[1]), "{prices:?}");

        let r2 = parse_exchange(POE2_EXCHANGE).unwrap();
        assert_eq!(r2.total, 923);
        assert_eq!(r2.listings[0].status, OnlineStatus::Offline);
        assert!(r2.listings[0].whisper.is_none());
        assert_eq!(r2.listings[0].offers[0].get_currency, "chaos");

        let empty = parse_exchange(r#"{"id":"x","complexity":null,"result":[],"total":0}"#).unwrap();
        assert!(empty.listings.is_empty());
    }

    #[test]
    fn exchange_url_has_realm_for_poe2() {
        let (t, c) = client(Game::Poe2, None);
        t.push(200, &[], POE2_EXCHANGE);
        c.exchange("Standard", &exchange_body(&["exalted"], &["chaos"], false)).unwrap();
        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/exchange/poe2/Standard");
        let body: Value = serde_json::from_str(sent[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(body["query"]["have"][0], "exalted");
    }

    #[test]
    fn fetch_rejects_more_than_ten_ids_without_sending() {
        let (t, c) = client(Game::Poe1, None);
        let ids: Vec<String> = (0..11).map(|i| i.to_string()).collect();
        assert!(matches!(c.fetch(&ids, "q"), Err(NetError::InvalidInput(_))));
        assert!(c.fetch(&[], "q").unwrap().is_empty());
        assert!(t.sent().is_empty());
    }

    #[test]
    fn fetch_skips_null_results() {
        let l = parse_fetch(r#"{"result":[null,{"id":"a","listing":{"account":{"name":"x","online":null}},"item":{"typeLine":"Gold Ring","identified":false}}]}"#).unwrap();
        assert_eq!(l.len(), 1);
        assert!(l[0].price.is_none() && !l[0].item.identified);
    }

    #[test]
    fn http_429_is_reported_and_blocks_following_calls_locally() {
        let (t, c) = client(Game::Poe1, None);
        t.push(
            429,
            &[
                ("x-rate-limit-policy", "trade-search-request-limit"),
                ("x-rate-limit-rules", "Ip"),
                ("x-rate-limit-ip", "5:10:60"),
                ("x-rate-limit-ip-state", "6:10:60"),
                ("retry-after", "60"),
            ],
            r#"{"error":{"code":3,"message":"Rate limit exceeded"}}"#,
        );
        let body = simple_search_body(None, Some("Gold Ring"), true);
        match c.search("Standard", &body).unwrap_err() {
            NetError::RateLimited { retry_after, local, policy } => {
                assert_eq!(retry_after, Duration::from_secs(60));
                assert!(!local);
                assert_eq!(policy.as_deref(), Some("trade-search-request-limit"));
            }
            e => panic!("unexpected {e:?}"),
        }
        // The next call is refused locally: nothing reaches the transport.
        match c.search("Standard", &body).unwrap_err() {
            NetError::RateLimited { local, retry_after, .. } => {
                assert!(local);
                assert!(retry_after >= Duration::from_secs(60));
            }
            e => panic!("unexpected {e:?}"),
        }
        assert_eq!(t.sent().len(), 1);
    }

    #[test]
    fn api_errors_surface_message() {
        let (t, c) = client(Game::Poe1, None);
        t.push(400, &[], r#"{"error":{"code":2,"message":"Invalid query"}}"#);
        match c.search("Standard", &Value::Null).unwrap_err() {
            NetError::Http { status, message } => {
                assert_eq!(status, 400);
                assert_eq!(message, "Invalid query");
            }
            e => panic!("unexpected {e:?}"),
        }
        t.push_err(NetError::Offline("dns".into()));
        assert!(c.leagues().unwrap_err().is_offline());
    }

    #[test]
    fn whisper_requires_session_and_sends_cookie() {
        let (t, c) = client(Game::Poe1, None);
        assert!(matches!(c.whisper("tok"), Err(NetError::SessionRequired)));
        assert!(t.sent().is_empty());

        let (t, c) = client(Game::Poe2, Some("0123456789abcdef"));
        t.push(200, &[], r#"{"success":true}"#);
        c.whisper("tok").unwrap();
        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/whisper");
        assert_eq!(sent[0].body.as_deref(), Some(r#"{"token":"tok"}"#));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "Cookie" && v == "POESESSID=0123456789abcdef"));
        // Neither the request nor the config leak the cookie through Debug.
        assert!(!format!("{:?}", sent[0]).contains("0123456789abcdef"));
        assert!(!format!("{:?}", c.cfg).contains("0123456789abcdef"));

        t.push(200, &[], r#"{"success":false,"error":{"code":8,"message":"Player is offline"}}"#);
        assert!(matches!(c.whisper("tok"), Err(NetError::Api { code: 8, .. })));
    }

    #[test]
    fn strips_poe2_markup() {
        assert_eq!(strip_markup("+27% to [Resistances|Cold Resistance]"), "+27% to Cold Resistance");
        assert_eq!(strip_markup("Adds 8 to 17 [Physical|Physical] Damage to [Attack|Attacks]"), "Adds 8 to 17 Physical Damage to Attacks");
        assert_eq!(strip_markup("27% increased [Cold] Damage"), "27% increased Cold Damage");
        assert_eq!(strip_markup("odd [bracket"), "odd [bracket");
    }
}
