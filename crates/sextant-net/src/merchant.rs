//! Merchant-tab ("async trade") sale history of the logged-in user, and a local,
//! mergeable log of it. The trade site only shows the most recent sales, so the
//! overlay polls the endpoint now and then and keeps what it saw in a [`SaleLog`].
//!
//! Endpoint, authenticated by the `POESESSID` cookie:
//!
//! * `GET /api/trade2/history/{league}` (Path of Exile 2; `/api/trade/history/{league}`
//!   for Path of Exile 1), no query parameters. It answers
//!   `{ "result": [ { "time", "item_id", "price": { "amount", "currency" }, "item": {…} | null, … } ] }`.
//!
//! What is known and how:
//!
//! * Checked without a session in December 2026: both paths answer `401` with
//!   `{"error":{"code":8,"message":"Unauthorized"}}` and **no** rate-limit headers.
//! * The path, the absence of parameters and the response field names were learned by
//!   reading how the GPL-3.0 overlay [XileHUD](https://github.com/XileHUD/poe_overlay)
//!   (commit `179c514c`) consumes the endpoint. No code was taken from it. That reader
//!   accepts several spellings (`time`/`listedAt`/`date`, `result`/`entries`,
//!   `item`/`data.item`), which suggests the shape has changed over time, so the parser
//!   here accepts all of them too.
//! * The rate-limit policy could not be observed. XileHUD assumes an `Account` rule of
//!   `5:60:60,10:600:120,15:10800:3600` until headers say otherwise and polls at most
//!   every 15 minutes; the limiter here is seeded with the same numbers and refuses
//!   rather than waits. Real headers replace the seed on the first authenticated answer.
//! * XileHUD treats `410 Gone` as "this league has ended"; here that surfaces as
//!   [`NetError::Http`] with status 410.
//! * No buyer field is known. [`Sale::buyer`] is filled only if the entry carries one
//!   under an obvious name, which is a guess.
//! * XileHUD's `src/main/network/poeSession.ts` sends `Accept`, a `Referer` of
//!   `https://www.pathofexile.com/{trade|trade2}` and `X-Requested-With: XMLHttpRequest`;
//!   the same headers are sent here. Its `isAuthenticatedProbe` uses this very
//!   endpoint to decide whether a session is valid, which is what
//!   [`MerchantClient::validate_session`] does: it works for an account that only
//!   plays Path of Exile 2, where the PoE1 stash endpoints say nothing useful.
//! * Entry fields this module has no name for are kept in [`Sale::extra`], and the
//!   whole item (modifiers, corruption, sockets, quality) in [`Sale::item`], read by
//!   the same parser as trade listings.
//!
//! The session cookie is attached only to requests for `https://www.pathofexile.com`,
//! redirects are never followed, and the cookie never appears in an error or in `Debug`.

use crate::error::NetError;
use crate::http::{HttpRequest, HttpResponse, Transport, UreqTransport, url_encode};
use crate::ratelimit::{LimitMode, LimiterConfig, RateLimiter, RateRule};
use crate::secrets::{Secret, valid_poesessid};
use crate::ninja::Rates;
use crate::trade::{ClientConfig, ListedItem, session_error, parse_listed_item, strip_markup};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sextant_core::game::Game;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The only origin the session cookie is ever sent to.
pub const MERCHANT_ORIGIN: &str = "https://www.pathofexile.com";

/// Rate-limiter endpoint key of the history endpoint.
pub const MERCHANT_ENDPOINT: &str = "merchant-history";

/// Name the seeded default policy is filed under until the server announces the real one.
pub const MERCHANT_ASSUMED_POLICY: &str = "merchant-history (assumed)";

/// Shortest sensible interval between two polls of one league. The history changes
/// only when something sells, and the endpoint's budget is small.
pub const MERCHANT_MIN_POLL: Duration = Duration::from_secs(15 * 60);

/// Default number of sales a [`SaleLog`] keeps.
pub const DEFAULT_SALE_CAP: usize = 5000;

/// The limiter shared by every [`MerchantClient`] created with [`MerchantClient::new`].
///
/// It never blocks: a request that would exceed the budget fails at once with
/// [`NetError::RateLimited`] (`local: true`), because a history poll can simply be
/// skipped.
pub fn merchant_limiter() -> Arc<RateLimiter> {
    static LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();
    LIMITER
        .get_or_init(|| {
            let l = RateLimiter::new(LimiterConfig { mode: LimitMode::Refuse, hit_margin: 1, time_margin: Duration::from_secs(1) });
            seed_merchant_defaults(&l);
            Arc::new(l)
        })
        .clone()
}

/// Registers the assumed default policy of the history endpoint on a limiter (see the
/// module documentation: the numbers are not observed, they are the ones XileHUD assumes).
pub fn seed_merchant_defaults(limiter: &RateLimiter) {
    limiter.set_default_policy(
        MERCHANT_ENDPOINT,
        MERCHANT_ASSUMED_POLICY,
        &[RateRule::new("Account", 5, 60, 60), RateRule::new("Account", 10, 600, 120), RateRule::new("Account", 15, 10_800, 3600)],
    );
}

/// How far in time exchange rates may lie from a sale to stand for those it was made at.
const RATES_WITHIN: u64 = 86_400;

/// Exchange rates kept with a sale; see [`SaleLog::keep_rates`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RatesThen {
    /// When these rates were read (Unix seconds).
    pub at: u64,
    /// The rates of the sale's currency and of those a total is likely to be wanted in.
    pub rates: Rates,
}

/// One sale through a merchant tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sale {
    /// Stable id used to recognise the same sale again: `<item id>@<sold_at>`, or a
    /// digest of name, price and time when the entry has no item id.
    pub id: String,
    /// When it sold (Unix seconds).
    pub sold_at: u64,
    /// The item's id, when the entry has one.
    pub item_id: Option<String>,
    /// Rare/unique name, or the type line for everything else. Empty while the site
    /// has not attached the item yet (see [`Sale::has_item`]).
    pub item_name: String,
    /// Base type.
    pub base_type: String,
    /// `Normal`, `Magic`, `Rare`, `Unique`, `Currency`, `Gem`, … or empty when unknown.
    pub rarity: String,
    /// Icon URL.
    pub icon: Option<String>,
    /// Item level.
    pub ilvl: Option<u32>,
    /// Stack size of stackables.
    pub stack_size: Option<u32>,
    /// Price paid.
    pub price_amount: f64,
    /// Currency id of the price as the trade site spells it (`exalted`, `divine`, …).
    pub price_currency: String,
    /// Buyer, if the entry names one (no such field is known; see the module docs).
    pub buyer: Option<String>,
    /// Price note of the listing (`~price 5 exalted`), when present.
    pub note: Option<String>,
    /// Whether the entry carried the item. The site sometimes answers `item: null`
    /// first and the full item on a later poll.
    pub has_item: bool,
    /// League the sale was read from (stamped by [`MerchantClient::history`]).
    pub league: Option<String>,
    /// Game the sale was read from (stamped by [`MerchantClient::history`]).
    pub game: Option<Game>,
    /// The sold item in full: modifiers of every kind, corruption and other flags,
    /// sockets, quality, properties, requirements.
    pub item: Option<Box<ListedItem>>,
    /// Entry fields this struct has no name for, exactly as sent.
    pub extra: BTreeMap<String, Value>,
    /// Exchange rates from around the time of the sale, when they were known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rates_then: Option<RatesThen>,
}

impl Sale {
    /// Name to show: the item name, else the base type, else a placeholder.
    pub fn display_name(&self) -> &str {
        if !self.item_name.is_empty() {
            &self.item_name
        } else if !self.base_type.is_empty() {
            &self.base_type
        } else {
            "(item details pending)"
        }
    }

    /// Every modifier line of the sold item (empty while the item is pending).
    pub fn mod_lines(&self) -> Vec<&str> {
        self.item.as_ref().map(|i| i.all_mod_lines()).unwrap_or_default()
    }

    /// Whether the sold item was corrupted.
    pub fn corrupted(&self) -> bool {
        self.item.as_ref().is_some_and(|i| i.corrupted)
    }

    /// Quality of the sold item in percent.
    pub fn quality(&self) -> Option<u32> {
        self.item.as_ref().and_then(|i| i.quality())
    }

    /// Socket groups of the sold item (`R-G-B W`), empty when it has none.
    pub fn sockets(&self) -> String {
        self.item.as_ref().map(|i| i.socket_string()).unwrap_or_default()
    }

    /// The price in another currency (trade ids) at the rates kept from the time of the sale.
    pub fn price_then(&self, currency: &str) -> Option<f64> {
        if self.price_currency == currency {
            return Some(self.price_amount);
        }
        self.rates_then.as_ref()?.rates.convert(self.price_amount, &self.price_currency, currency)
    }

    /// The price in another currency (trade ids): at the rates of the time of the sale, or at
    /// `rates` when those are not known.
    pub fn price_in(&self, rates: &Rates, currency: &str) -> Option<f64> {
        self.price_then(currency).or_else(|| rates.convert(self.price_amount, &self.price_currency, currency))
    }
}

/// Income converted into one currency; see [`SaleLog::converted_between`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConvertedIncome {
    /// Currency everything was converted into (trade id).
    pub currency: String,
    /// Sum of the sales that could be converted.
    pub total: f64,
    /// Number of sales in `total`.
    pub sales: usize,
    /// How many of those were converted at the rates passed in, for want of the rates of their
    /// own time. Say so next to the total: currencies move a lot over a league.
    pub at_current: usize,
    /// What could not be converted, as `(currency, amount, number of sales)` ordered by
    /// currency id. Show it next to the total: it is income the total leaves out.
    pub unconverted: Vec<(String, f64, usize)>,
}

/// Income of one day; see [`SaleLog::daily_income`].
#[derive(Clone, Debug, PartialEq)]
pub struct DayIncome {
    /// Start of the day (Unix seconds, in the caller's time zone offset).
    pub day_start: u64,
    /// The day as `YYYY-MM-DD`.
    pub date: String,
    /// Converted income of the day.
    pub income: ConvertedIncome,
}

/// `YYYY-MM-DD` and `hh:mm:ss` of a Unix time (UTC).
pub(crate) fn civil(secs: u64) -> (String, String) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Inverse of `days_from_civil` (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (format!("{year:04}-{month:02}-{day:02}"), format!("{:02}:{:02}:{:02}", rem / 3600, rem % 3600 / 60, rem % 60))
}

/// One CSV field: quoted when it holds a comma, a quote or a line break, and with text a
/// spreadsheet would run as a formula made plain.
pub fn csv_field(s: &str) -> String {
    // Leading =, +, -, @, a tab or a carriage return would be run as a formula by spreadsheet programs.
    let risky = s.starts_with(['=', '+', '-', '@', '\t', '\r']) && s.parse::<f64>().is_err();
    let s = if risky { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).map(|s| strip_markup(s.trim())).unwrap_or_default()
}

fn opt_text(v: &Value, key: &str) -> Option<String> {
    Some(text(v, key)).filter(|s| !s.is_empty())
}

fn number(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Parses `YYYY-MM-DDTHH:MM:SS[.fff][Z|±HH:MM]` (a space instead of `T` is accepted,
/// a missing zone means UTC) into Unix seconds.
pub(crate) fn parse_iso8601(s: &str) -> Option<u64> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 19 || !s.is_ascii() || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        zone => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();
            if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            sign * (digits[..2].parse::<i64>().ok()? * 3600 + digits[2..].parse::<i64>().ok()? * 60)
        }
    };
    let secs = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    u64::try_from(secs).ok()
}

/// Reads a timestamp given as Unix seconds, Unix milliseconds or an ISO 8601 string.
/// Nothing past the year 9999 is a time a sale was made.
fn parse_time(v: &Value) -> Option<u64> {
    const LAST: u64 = 253_402_300_799;
    let secs = match v {
        Value::Number(n) => {
            let f = n.as_f64().filter(|f| f.is_finite() && *f > 0.0)?;
            // Anything this large can only be milliseconds.
            (if f >= 100_000_000_000.0 { f / 1000.0 } else { f }) as u64
        }
        Value::String(s) => match s.trim().parse::<f64>() {
            Ok(f) if f.is_finite() && f > 0.0 => (if f >= 100_000_000_000.0 { f / 1000.0 } else { f }) as u64,
            _ => parse_iso8601(s)?,
        },
        _ => return None,
    };
    (secs > 0 && secs <= LAST).then_some(secs)
}

fn rarity_of(item: &Value) -> String {
    if let Some(r) = opt_text(item, "rarity") {
        return r;
    }
    match number(item, "frameType") {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3) => "Unique",
        Some(4) => "Gem",
        Some(5) => "Currency",
        Some(6) => "Divination Card",
        Some(9) => "Relic",
        _ => "",
    }
    .to_string()
}

fn amount_of(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|a| a.is_finite() && *a >= 0.0)
}

/// A buyer name under one of the obvious keys, as a string or as `{ "name": … }`.
fn buyer_of(entry: &Value) -> Option<String> {
    ["buyer", "buyer_name", "buyerName"].iter().find_map(|key| {
        let v = entry.get(key)?;
        let name = v.as_str().or_else(|| v.get("name")?.as_str())?.trim();
        (!name.is_empty()).then(|| name.to_string())
    })
}

fn parse_sale(entry: &Value) -> Option<Sale> {
    if !entry.is_object() {
        return None;
    }
    let sold_at = ["time", "listedAt", "date"].iter().find_map(|k| parse_time(entry.get(k)?))?;
    let item = entry.get("item").filter(|i| i.is_object()).or_else(|| entry.get("data")?.get("item").filter(|i| i.is_object()));
    let item_id = opt_text(entry, "item_id").or_else(|| opt_text(entry, "itemId")).or_else(|| item.and_then(|i| opt_text(i, "id")));

    let price = entry.get("price").filter(|p| p.is_object());
    let price_amount = amount_of(price.and_then(|p| p.get("amount"))).or_else(|| amount_of(entry.get("amount"))).unwrap_or(0.0);
    let price_currency = price.map(|p| text(p, "currency")).filter(|c| !c.is_empty()).unwrap_or_else(|| text(entry, "currency"));

    let (item_name, base_type) = match item {
        Some(i) => {
            let type_line = text(i, "typeLine");
            let base = match text(i, "baseType") {
                b if b.is_empty() => type_line.clone(),
                b => b,
            };
            let name = match text(i, "name") {
                n if n.is_empty() => type_line,
                n => n,
            };
            (name, base)
        }
        None => (String::new(), String::new()),
    };
    let note = opt_text(entry, "note").or_else(|| price.and_then(|p| opt_text(p, "raw"))).or_else(|| item.and_then(|i| opt_text(i, "note")));
    const KNOWN: &[&str] = &[
        "time", "listedAt", "date", "item_id", "itemId", "price", "amount", "currency", "item", "data", "note", "buyer", "buyer_name", "buyerName",
    ];
    let extra: BTreeMap<String, Value> = entry
        .as_object()
        .map(|o| o.iter().filter(|(k, _)| !KNOWN.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    let id = match &item_id {
        Some(item_id) => format!("{item_id}@{sold_at}"),
        None => {
            let digest = blake3::hash(format!("{item_name}\n{base_type}\n{price_amount}\n{price_currency}\n{sold_at}").as_bytes());
            format!("anon-{}@{sold_at}", &digest.to_hex()[..16])
        }
    };
    Some(Sale {
        id,
        sold_at,
        item_id,
        item_name,
        base_type,
        rarity: item.map(rarity_of).unwrap_or_default(),
        icon: item.and_then(|i| opt_text(i, "icon")),
        ilvl: item.and_then(|i| number(i, "ilvl")).filter(|n| *n > 0),
        stack_size: item.and_then(|i| number(i, "stackSize")).filter(|n| *n > 1),
        price_amount,
        price_currency,
        buyer: buyer_of(entry),
        note,
        has_item: item.is_some(),
        league: None,
        game: None,
        item: item.map(|i| Box::new(parse_listed_item(i))),
        extra,
        rates_then: None,
    })
}

/// Parses a history body into sales, newest first.
///
/// Unknown fields are ignored; entries that are not objects or carry no usable time
/// are skipped. An `{"error": …}` body is [`NetError::Api`].
pub fn parse_history(json: &str) -> Result<Vec<Sale>, NetError> {
    let v: Value = serde_json::from_str(json)?;
    if let Some(err) = v.get("error") {
        return Err(NetError::Api {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err.get("message").and_then(Value::as_str).unwrap_or("the history request was refused").to_string(),
        });
    }
    let rows = v
        .as_array()
        .or_else(|| v.get("result")?.as_array())
        .or_else(|| v.get("entries")?.as_array())
        .ok_or_else(|| NetError::Decode("the history answer has no list of sales".into()))?;
    let mut sales: Vec<Sale> = rows.iter().filter_map(parse_sale).collect();
    sort_newest_first(&mut sales);
    Ok(sales)
}

fn sort_newest_first(sales: &mut [Sale]) {
    sales.sort_by(|a, b| b.sold_at.cmp(&a.sold_at).then_with(|| a.id.cmp(&b.id)));
}

/// Whether `url` is an HTTPS URL on exactly the official website host.
fn is_official_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .is_some_and(|host| host == &MERCHANT_ORIGIN["https://".len()..])
}

/// Blocking client for the logged-in user's merchant sale history.
#[derive(Clone)]
pub struct MerchantClient {
    session: Secret,
    user_agent: String,
    game: Game,
    transport: Arc<dyn Transport>,
    limiter: Arc<RateLimiter>,
}

impl fmt::Debug for MerchantClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MerchantClient").field("session", &self.session).field("game", &self.game).finish_non_exhaustive()
    }
}

impl MerchantClient {
    /// Path of Exile 2 client on the real network with the shared [`merchant_limiter`].
    ///
    /// `session` is the `POESESSID` value; `cfg.poesessid` is not used. Fails with
    /// [`NetError::InvalidInput`] when `cfg.base_url` is not the official HTTPS site
    /// (the cookie is never sent anywhere else) or the session id is malformed.
    pub fn new(cfg: &ClientConfig, session: Secret) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Self::with_parts(cfg, session, transport, merchant_limiter())
    }

    /// Client from explicit parts (mock transport, custom limiter). The same checks as
    /// [`MerchantClient::new`] apply; the transport should not follow redirects.
    pub fn with_parts(
        cfg: &ClientConfig,
        session: Secret,
        transport: Arc<dyn Transport>,
        limiter: Arc<RateLimiter>,
    ) -> Result<Self, NetError> {
        if cfg.base_url.trim_end_matches('/') != MERCHANT_ORIGIN {
            return Err(NetError::InvalidInput(
                "the sale history can only be read from https://www.pathofexile.com; refusing to send the session elsewhere".into(),
            ));
        }
        if !valid_poesessid(session.expose()) {
            return Err(NetError::InvalidInput("POESESSID must be 32 hexadecimal characters".into()));
        }
        Ok(Self { session, user_agent: cfg.user_agent.clone(), game: Game::Poe2, transport, limiter })
    }

    /// Client for one game on the real network: `Game::Poe1` reads
    /// `/api/trade/history/{league}`, `Game::Poe2` reads `/api/trade2/history/{league}`.
    pub fn new_for(game: Game, cfg: &ClientConfig, session: Secret) -> Result<Self, NetError> {
        Ok(Self::new(cfg, session)?.for_game(game))
    }

    /// The same client for another game (the default is Path of Exile 2).
    pub fn for_game(mut self, game: Game) -> Self {
        self.game = game;
        self
    }

    /// Game whose history is read.
    pub fn game(&self) -> Game {
        self.game
    }

    /// The limiter in use (for status display via [`RateLimiter::snapshot`]).
    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Sends an authenticated `GET` for `path` on [`MERCHANT_ORIGIN`].
    fn send(&self, path: &str) -> Result<HttpResponse, NetError> {
        let url = format!("{MERCHANT_ORIGIN}{path}");
        // The cookie goes to the official HTTPS host or nowhere.
        if !path.starts_with('/') || !is_official_url(&url) {
            return Err(NetError::InvalidInput("refusing to send the session to a non-official URL".into()));
        }
        let req = HttpRequest::get(url)
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", "application/json")
            .header("Referer", format!("{MERCHANT_ORIGIN}/{}", self.game.trade_api_segment()))
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Cookie", format!("POESESSID={}", self.session.expose()));
        let resp = self.limiter.run(MERCHANT_ENDPOINT, || self.transport.execute(&req))?;
        let blocked = self.limiter.update(MERCHANT_ENDPOINT, &resp);
        match resp.status {
            429 => Err(NetError::RateLimited {
                retry_after: blocked.unwrap_or(Duration::from_secs(60)),
                policy: resp.header("x-rate-limit-policy").map(str::to_string),
                local: false,
            }),
            _ if !resp.is_success() => Err(session_error(&resp)),
            _ => Ok(resp),
        }
    }

    /// Downloads the recent sales of `league`, newest first.
    ///
    /// The site returns only its most recent sales; feed the result to
    /// [`SaleLog::merge`] to build a lasting history. A 401/403 or a redirect is
    /// [`NetError::SessionExpired`]; a league that has ended answers
    /// [`NetError::Http`] with status 410. Poll no more often than [`MERCHANT_MIN_POLL`].
    pub fn history(&self, league: &str) -> Result<Vec<Sale>, NetError> {
        let league = league.trim();
        if league.is_empty() {
            return Err(NetError::InvalidInput("a league is required".into()));
        }
        let path = format!("/api/{}/history/{}", self.game.trade_api_segment(), url_encode(league));
        let mut sales = parse_history(&self.send(&path)?.body)?;
        for s in &mut sales {
            s.league = Some(league.to_string());
            s.game = Some(self.game);
        }
        Ok(sales)
    }

    /// Checks that the site accepts the session for this client's game, by asking for
    /// the history of `league` (a current league of that game). This is the check to
    /// use for an account that only plays Path of Exile 2.
    ///
    /// `Ok(())` when the request is answered; [`NetError::SessionExpired`] when the
    /// cookie is refused. Other errors mean the check could not be made (offline,
    /// rate limited, status 410 for a league that has ended) and say nothing about
    /// the session. It costs one request of the history budget.
    pub fn validate_session(&self, league: &str) -> Result<(), NetError> {
        self.history(league).map(|_| ())
    }
}

/// A local, mergeable sale history: newest first, without duplicates, capped.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SaleLog {
    /// Sales, newest first.
    #[serde(default)]
    sales: Vec<Sale>,
    /// Largest number of sales kept; the oldest are dropped first.
    #[serde(default = "default_cap")]
    cap: usize,
    /// Account the sales belong to, when the app recorded it.
    #[serde(default)]
    account: Option<String>,
}

fn default_cap() -> usize {
    DEFAULT_SALE_CAP
}

impl Default for SaleLog {
    fn default() -> Self {
        Self::new()
    }
}

/// PROTOTYPE switch for the scaling benchmark: 0 today's code, 1 indexed merge, 2 also no merge in the view.
pub static PROTO: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

impl SaleLog {
    /// Empty log keeping up to [`DEFAULT_SALE_CAP`] sales.
    pub fn new() -> Self {
        Self::with_cap(DEFAULT_SALE_CAP)
    }

    /// Empty log keeping up to `cap` sales (at least one).
    pub fn with_cap(cap: usize) -> Self {
        Self { sales: Vec::new(), cap: cap.max(1), account: None }
    }

    /// Reads a log written by [`SaleLog::to_json`]; the content is deduplicated,
    /// sorted and capped again, so a hand-edited file is fine.
    pub fn from_json(json: &str) -> Result<Self, NetError> {
        let raw: SaleLog = serde_json::from_str(json)?;
        let mut log = Self::with_cap(raw.cap);
        log.account = raw.account;
        log.merge(raw.sales);
        Ok(log)
    }

    /// Serialises the log.
    pub fn to_json(&self) -> Result<String, NetError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Account the log belongs to (`Name#1234`), when one was recorded.
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }

    /// Records whose sales these are. Returns `false` and changes nothing when the
    /// log already belongs to a different account: start a new log for that account
    /// instead of mixing two people's sales.
    pub fn set_account(&mut self, account: &str) -> bool {
        let account = account.trim();
        match &self.account {
            Some(a) if !a.eq_ignore_ascii_case(account) && !self.sales.is_empty() => false,
            _ => {
                self.account = Some(account.to_string()).filter(|a| !a.is_empty());
                true
            }
        }
    }

    /// Sales, newest first.
    pub fn sales(&self) -> &[Sale] {
        &self.sales
    }

    /// Number of sales.
    pub fn len(&self) -> usize {
        self.sales.len()
    }

    /// Whether the log is empty.
    pub fn is_empty(&self) -> bool {
        self.sales.is_empty()
    }

    /// Largest number of sales kept.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Adds the sales that are not in the log yet and returns how many were new.
    ///
    /// Sales are recognised by [`Sale::id`]. A known sale that so far lacked its item
    /// is updated when the new copy has it; that does not count as new. Without a
    /// top-level item id the id of a sale changes once its item is attached, so a sale
    /// with its item also fills in a pending one of the same time and price. Sales that
    /// fall off the end of the cap straight away are not counted either.
    pub fn merge(&mut self, new: Vec<Sale>) -> usize {
        self.merge_added(new).len()
    }

    /// [`merge`](Self::merge), returning the ids of the sales the log did not have (a sale it
    /// held without its item details is not one of them when the details arrive).
    pub fn merge_added(&mut self, new: Vec<Sale>) -> Vec<String> {
        if PROTO.load(std::sync::atomic::Ordering::Relaxed) > 0 {
            return self.merge_added_indexed(new);
        }
        let mut index: HashMap<String, usize> = self.sales.iter().enumerate().map(|(i, s)| (s.id.clone(), i)).collect();
        let mut added: Vec<String> = Vec::new();
        for sale in new {
            if sale.id.is_empty() {
                continue;
            }
            match index.get(&sale.id) {
                Some(&i) => {
                    if sale.has_item && !self.sales[i].has_item {
                        let then = self.sales[i].rates_then.take();
                        self.sales[i] = Sale { rates_then: then.or(sale.rates_then), ..sale };
                    }
                }
                None => {
                    let same = |s: &Sale| s.sold_at == sale.sold_at && s.price_amount == sale.price_amount && s.price_currency == sale.price_currency;
                    // An incomplete copy of a sale already filled in under its new id.
                    if !sale.has_item && sale.item_id.is_none() && self.sales.iter().any(|s| s.has_item && same(s)) {
                        continue;
                    }
                    let pending = if sale.has_item { self.sales.iter().position(|s| !s.has_item && s.item_id.is_none() && same(s)) } else { None };
                    match pending {
                        Some(i) => {
                            let then = self.sales[i].rates_then.take();
                            let old = std::mem::replace(&mut self.sales[i], Sale { rates_then: then.or(sale.rates_then), ..sale });
                            index.remove(&old.id);
                            index.insert(self.sales[i].id.clone(), i);
                            if let Some(a) = added.iter_mut().find(|a| **a == old.id) {
                                a.clone_from(&self.sales[i].id);
                            }
                        }
                        None => {
                            index.insert(sale.id.clone(), self.sales.len());
                            added.push(sale.id.clone());
                            self.sales.push(sale);
                        }
                    }
                }
            }
        }
        sort_newest_first(&mut self.sales);
        self.sales.truncate(self.cap);
        if self.sales.len() == self.cap {
            let kept: std::collections::HashSet<&str> = self.sales.iter().map(|s| s.id.as_str()).collect();
            added.retain(|id| kept.contains(id.as_str()));
        }
        added
    }

    pub fn merge_added_indexed(&mut self, new: Vec<Sale>) -> Vec<String> {
        let mut index: HashMap<String, usize> = self.sales.iter().enumerate().map(|(i, s)| (s.id.clone(), i)).collect();
        // Where the sales of each second are: only those can be the same sale under another id.
        let mut by_time: HashMap<u64, Vec<usize>> = HashMap::new();
        for (i, s) in self.sales.iter().enumerate() {
            by_time.entry(s.sold_at).or_default().push(i);
        }
        let mut added: Vec<String> = Vec::new();
        for sale in new {
            if sale.id.is_empty() {
                continue;
            }
            match index.get(&sale.id) {
                Some(&i) => {
                    if sale.has_item && !self.sales[i].has_item {
                        if self.sales[i].sold_at != sale.sold_at {
                            by_time.entry(self.sales[i].sold_at).or_default().retain(|x| *x != i);
                            let v = by_time.entry(sale.sold_at).or_default();
                            v.push(i);
                            v.sort_unstable();
                        }
                        let then = self.sales[i].rates_then.take();
                        self.sales[i] = Sale { rates_then: then.or(sale.rates_then), ..sale };
                    }
                }
                None => {
                    let near: &[usize] = by_time.get(&sale.sold_at).map_or(&[], Vec::as_slice);
                    let same = |s: &Sale| s.sold_at == sale.sold_at && s.price_amount == sale.price_amount && s.price_currency == sale.price_currency;
                    // An incomplete copy of a sale already filled in under its new id.
                    if !sale.has_item && sale.item_id.is_none() && near.iter().map(|i| &self.sales[*i]).any(|s| s.has_item && same(s)) {
                        continue;
                    }
                    let pending = if sale.has_item { near.iter().copied().find(|i| { let s = &self.sales[*i]; !s.has_item && s.item_id.is_none() && same(s) }) } else { None };
                    match pending {
                        Some(i) => {
                            let then = self.sales[i].rates_then.take();
                            let old = std::mem::replace(&mut self.sales[i], Sale { rates_then: then.or(sale.rates_then), ..sale });
                            index.remove(&old.id);
                            index.insert(self.sales[i].id.clone(), i);
                            if let Some(a) = added.iter_mut().find(|a| **a == old.id) {
                                a.clone_from(&self.sales[i].id);
                            }
                        }
                        None => {
                            index.insert(sale.id.clone(), self.sales.len());
                            by_time.entry(sale.sold_at).or_default().push(self.sales.len());
                            added.push(sale.id.clone());
                            self.sales.push(sale);
                        }
                    }
                }
            }
        }
        sort_newest_first(&mut self.sales);
        self.sales.truncate(self.cap);
        if self.sales.len() == self.cap {
            let kept: std::collections::HashSet<&str> = self.sales.iter().map(|s| s.id.as_str()).collect();
            added.retain(|id| kept.contains(id.as_str()));
        }
        added
    }

    /// PROTOTYPE: the sales `keep` picks, as a log of their own. They are unique, in order and
    /// within the cap already, so nothing is merged.
    pub fn picked(&self, keep: impl Fn(&Sale) -> bool) -> SaleLog {
        SaleLog { sales: self.sales.iter().filter(|s| keep(s)).cloned().collect(), cap: self.cap, account: None }
    }

    /// Keeps exchange rates read at `at` with every sale made within a day of it, unless the sale
    /// has some from nearer its own time. `currency` is the one totals are wanted in. Returns how
    /// many sales changed: save the log when any did.
    pub fn keep_rates(&mut self, rates: &Rates, at: u64, currency: &str) -> usize {
        let mut changed = 0;
        for s in &mut self.sales {
            let apart = s.sold_at.abs_diff(at);
            if apart > RATES_WITHIN || !rates.knows(&s.price_currency) || s.rates_then.as_ref().is_some_and(|t| s.sold_at.abs_diff(t.at) <= apart) {
                continue;
            }
            let per_primary = [s.price_currency.as_str(), currency, "divine", "chaos", "exalted"].into_iter().filter_map(|c| Some((c.to_string(), *rates.per_primary.get(c)?))).collect();
            s.rates_then = Some(RatesThen { at, rates: Rates { primary: rates.primary.clone(), per_primary } });
            changed += 1;
        }
        changed
    }

    /// Sales with `since <= sold_at <= until` (Unix seconds), newest first.
    pub fn between(&self, since: u64, until: u64) -> impl Iterator<Item = &Sale> {
        self.sales.iter().filter(move |s| s.sold_at >= since && s.sold_at <= until)
    }

    /// Income per currency for the sales with `since <= sold_at <= until`, as
    /// `(currency, total amount, number of sales)` ordered by currency id.
    pub fn totals_between(&self, since: u64, until: u64) -> Vec<(String, f64, usize)> {
        let mut sums: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
        for s in self.between(since, until).filter(|s| !s.price_currency.is_empty()) {
            let e = sums.entry(&s.price_currency).or_default();
            e.0 += s.price_amount;
            e.1 += 1;
        }
        sums.into_iter().map(|(c, (amount, count))| (c.to_string(), amount, count)).collect()
    }

    /// Income per currency over the `window` that ends at `now` (Unix seconds).
    pub fn totals_in_last(&self, window: Duration, now: u64) -> Vec<(String, f64, usize)> {
        self.totals_between(now.saturating_sub(window.as_secs()), now)
    }

    /// Income per currency over the whole log.
    pub fn totals(&self) -> Vec<(String, f64, usize)> {
        self.totals_between(0, u64::MAX)
    }

    /// Sales of one game and league (sales stored before those were recorded match any).
    pub fn of(&self, game: Game, league: &str) -> impl Iterator<Item = &Sale> {
        self.sales.iter().filter(move |s| s.game.is_none_or(|g| g == game) && s.league.as_deref().is_none_or(|l| l == league))
    }

    /// Income for `since <= sold_at <= until` converted into `currency`, each sale at the
    /// rates kept from its own time ([`keep_rates`](Self::keep_rates)) or else with `rates`
    /// (the price index's [`Rates`] of the same game and league). Sales in a currency
    /// the rates do not know are not dropped silently: they are listed in
    /// [`ConvertedIncome::unconverted`].
    pub fn converted_between(&self, rates: &Rates, currency: &str, since: u64, until: u64) -> ConvertedIncome {
        Self::convert(self.between(since, until), rates, currency)
    }

    /// Converted income over the whole log.
    pub fn converted_total(&self, rates: &Rates, currency: &str) -> ConvertedIncome {
        self.converted_between(rates, currency, 0, u64::MAX)
    }

    fn convert<'a>(sales: impl Iterator<Item = &'a Sale>, rates: &Rates, currency: &str) -> ConvertedIncome {
        let mut out = ConvertedIncome { currency: currency.to_string(), ..Default::default() };
        let mut left: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
        for s in sales {
            match s.price_in(rates, currency).filter(|_| !s.price_currency.is_empty()) {
                Some(v) => {
                    out.total += v;
                    out.sales += 1;
                    out.at_current += usize::from(s.price_then(currency).is_none());
                }
                None => {
                    let e = left.entry(&s.price_currency).or_default();
                    e.0 += s.price_amount;
                    e.1 += 1;
                }
            }
        }
        out.unconverted = left.into_iter().map(|(c, (a, n))| (c.to_string(), a, n)).collect();
        out
    }

    /// Converted income per calendar day, oldest day first (days without sales are
    /// left out). `utc_offset_at` gives the user's offset from UTC at a Unix time, in
    /// seconds, which places the day boundaries (it may differ in summer and winter).
    pub fn daily_income(&self, rates: &Rates, currency: &str, utc_offset_at: impl Fn(u64) -> i64) -> Vec<DayIncome> {
        let mut days: BTreeMap<u64, (i64, Vec<&Sale>)> = BTreeMap::new();
        for s in &self.sales {
            let offset = utc_offset_at(s.sold_at);
            let local = (s.sold_at as i64 + offset).max(0) as u64;
            days.entry(local / 86_400).or_insert_with(|| (offset, Vec::new())).1.push(s);
        }
        days.into_iter()
            .map(|(day, (offset, sales))| DayIncome {
                day_start: (day as i64 * 86_400 - offset).max(0) as u64,
                date: civil(day * 86_400).0,
                income: Self::convert(sales.into_iter(), rates, currency),
            })
            .collect()
    }

    /// The whole log as CSV (RFC 4180, header row first, newest sale first), for
    /// spreadsheets. Times are UTC. Modifiers are joined with ` | `.
    pub fn to_csv(&self) -> String {
        let mut out = String::from(
            "sold_at_utc,sold_at_unix,game,league,item,base_type,rarity,item_level,stack_size,quality,corrupted,sockets,price_amount,price_currency,buyer,note,item_id,modifiers\r\n",
        );
        for s in &self.sales {
            let (date, time) = civil(s.sold_at);
            let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
            let fields = [
                format!("{date}T{time}Z"),
                s.sold_at.to_string(),
                s.game.map(|g| g.short().to_string()).unwrap_or_default(),
                s.league.clone().unwrap_or_default(),
                s.item_name.clone(),
                s.base_type.clone(),
                s.rarity.clone(),
                num(s.ilvl),
                num(s.stack_size),
                num(s.quality()),
                if s.has_item { s.corrupted().to_string() } else { String::new() },
                s.sockets(),
                s.price_amount.to_string(),
                s.price_currency.clone(),
                s.buyer.clone().unwrap_or_default(),
                s.note.clone().unwrap_or_default(),
                s.item_id.clone().unwrap_or_default(),
                s.mod_lines().join(" | "),
            ];
            out.push_str(&fields.iter().map(|f| csv_field(f)).collect::<Vec<_>>().join(","));
            out.push_str("\r\n");
        }
        out
    }

    /// Sales matching every whitespace-separated word of `query`, ignoring case, in
    /// the item name, base type, rarity, price currency, buyer, note or any modifier
    /// line of the item. An empty query matches everything.
    pub fn search(&self, query: &str) -> Vec<&Sale> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.sales
            .iter()
            .filter(|s| {
                let hay = format!(
                    "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                    s.mod_lines().join("\n"),
                    s.item_name,
                    s.base_type,
                    s.rarity,
                    s.price_currency,
                    s.buyer.as_deref().unwrap_or_default(),
                    s.note.as_deref().unwrap_or_default()
                )
                .to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;
    use crate::ratelimit::FakeClock;

    // Hand-written from the shape described in the module docs; not captured from a real account.
    const PAGE1: &str = include_str!("../../../testdata/merchant/history_poe2_page1.json");
    const PAGE2: &str = include_str!("../../../testdata/merchant/history_poe2_page2.json");
    const LEGACY: &str = include_str!("../../../testdata/merchant/history_legacy_shapes.json");

    // Not a real session id.
    const SESSION: &str = "00112233445566778899aabbccddeeff";

    fn limiter(rules: &[RateRule]) -> (Arc<RateLimiter>, Arc<FakeClock>) {
        let clock = Arc::new(FakeClock::default());
        let l = RateLimiter::with_clock(LimiterConfig { mode: LimitMode::Refuse, hit_margin: 0, time_margin: Duration::ZERO }, clock.clone());
        if !rules.is_empty() {
            l.set_default_policy(MERCHANT_ENDPOINT, MERCHANT_ASSUMED_POLICY, rules);
        }
        (Arc::new(l), clock)
    }

    fn client(mock: &Arc<MockTransport>, limiter: Arc<RateLimiter>) -> MerchantClient {
        MerchantClient::with_parts(&ClientConfig::default(), Secret::new(SESSION), mock.clone(), limiter).unwrap()
    }

    #[test]
    fn parses_iso_and_numeric_times() {
        assert_eq!(parse_iso8601("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601("2024-12-07T12:34:56Z"), Some(1_733_574_896));
        assert_eq!(parse_iso8601("2024-12-07T12:34:56.789Z"), Some(1_733_574_896));
        assert_eq!(parse_iso8601("2024-12-07 12:34:56"), Some(1_733_574_896));
        assert_eq!(parse_iso8601("2024-12-07T14:34:56+02:00"), Some(1_733_574_896));
        assert_eq!(parse_iso8601("2024-12-07T07:04:56-0530"), Some(1_733_574_896));
        assert_eq!(parse_iso8601("2024-02-29T00:00:00Z"), Some(1_709_164_800));
        for bad in ["", "yesterday", "2024-13-07T12:34:56Z", "2024-12-07T12:34:56+2", "2024-12-07T12:34:56 UTC", "1969-12-31T23:59:59Z", "2024-12-07T12:34:5é", "2024-12-07T12:34:56+0é0", "2024-12-07T12:34:56+é00"] {
            assert_eq!(parse_iso8601(bad), None, "{bad}");
        }
        assert_eq!(parse_time(&serde_json::json!(1_733_574_896u64)), Some(1_733_574_896));
        assert_eq!(parse_time(&serde_json::json!(1_733_574_896_123u64)), Some(1_733_574_896));
        assert_eq!(parse_time(&serde_json::json!("1733574896")), Some(1_733_574_896));
        assert_eq!(parse_time(&serde_json::json!(0)), None);
        assert_eq!(parse_time(&serde_json::json!(null)), None);
        // A time no sale was made at is no time, not one that stays "today" forever.
        assert_eq!(parse_time(&serde_json::json!(1e30)), None);
        assert_eq!(parse_time(&serde_json::json!("1e30")), None);
    }

    #[test]
    fn parses_a_history_page() {
        let sales = parse_history(PAGE1).unwrap();
        assert_eq!(sales.len(), 5);
        assert!(sales.windows(2).all(|w| w[0].sold_at >= w[1].sold_at));
        let ring = &sales[0];
        assert_eq!(ring.id, "a3f1c2d4e5b60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f01@1796235761");
        assert_eq!((ring.item_name.as_str(), ring.base_type.as_str(), ring.rarity.as_str()), ("Dread Loop", "Sapphire Ring", "Rare"));
        assert_eq!((ring.price_amount, ring.price_currency.as_str(), ring.ilvl), (12.0, "exalted", Some(78)));
        assert_eq!(ring.note.as_deref(), Some("~price 12 exalted"));
        assert!(ring.icon.as_deref().unwrap().starts_with("https://web.poecdn.com/"));
        assert!(ring.has_item && ring.buyer.is_none());

        // A unique has both names; currency keeps its stack size.
        let unique = sales.iter().find(|s| s.rarity == "Unique").unwrap();
        assert_eq!((unique.item_name.as_str(), unique.base_type.as_str()), ("Ghostwrithe", "Silk Robe"));
        let stack = sales.iter().find(|s| s.rarity == "Currency").unwrap();
        assert_eq!((stack.item_name.as_str(), stack.stack_size, stack.price_amount), ("Greater Jeweller's Orb", Some(4), 1.5));
        // frameType is the fallback when there is no rarity string.
        assert_eq!(sales.iter().find(|s| s.base_type == "Advanced Dualstring Bow").unwrap().rarity, "Magic");

        // An entry whose item is still null is kept for its price and time.
        let pending = sales.iter().find(|s| !s.has_item).unwrap();
        assert_eq!((pending.item_name.as_str(), pending.price_amount, pending.price_currency.as_str()), ("", 3.0, "divine"));
        assert_eq!(pending.display_name(), "(item details pending)");
        assert!(pending.id.starts_with("0b7d") && pending.id.ends_with("@1796150000"));
    }

    #[test]
    fn accepts_older_spellings_and_skips_junk() {
        let sales = parse_history(LEGACY).unwrap();
        // Two non-objects and one entry without a time are skipped.
        assert_eq!(sales.len(), 4);
        let by_name = |n: &str| sales.iter().find(|s| s.item_name == n).unwrap_or_else(|| panic!("{n} missing"));
        // `listedAt` in milliseconds, item under `data`, price at the root.
        let a = by_name("Uncut Skill Gem");
        assert_eq!((a.sold_at, a.price_amount, a.price_currency.as_str()), (1_796_000_000, 2.0, "chaos"));
        assert_eq!(a.id, "legacy-item-1@1796000000");
        // No item id anywhere: the id is a digest and stays the same on every parse.
        let b = by_name("Emerald");
        assert!(b.id.starts_with("anon-") && b.item_id.is_none());
        assert_eq!(b.id, parse_history(LEGACY).unwrap().iter().find(|s| s.item_name == "Emerald").unwrap().id);
        // A buyer, should the site ever send one.
        assert_eq!(by_name("Iron Rune").buyer.as_deref(), Some("SomeBuyer#1234"));
        assert_eq!(by_name("Lesser Jeweller's Orb").buyer.as_deref(), Some("Other#0002"));
        assert_eq!(by_name("Iron Rune").price_amount, 0.5);

        assert_eq!(parse_history("[]").unwrap(), vec![]);
        assert_eq!(parse_history(r#"{"result":[]}"#).unwrap(), vec![]);
        assert!(matches!(parse_history(r#"{"error":{"code":8,"message":"Unauthorized"}}"#), Err(NetError::Api { code: 8, .. })));
        assert!(matches!(parse_history("{}"), Err(NetError::Decode(_))));
        assert!(matches!(parse_history("<html>"), Err(NetError::Decode(_))));
    }

    #[test]
    fn requests_carry_the_cookie_to_the_official_host_only() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[]).0);
        mock.push(200, &[], PAGE1);
        assert_eq!(c.history(" Runes of Aldur ").unwrap().len(), 5);
        mock.push(200, &[], "[]");
        assert!(c.clone().for_game(Game::Poe1).history("Hardcore Mirage").unwrap().is_empty());
        let sent = mock.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/history/Runes%20of%20Aldur");
        assert_eq!(sent[1].url, "https://www.pathofexile.com/api/trade/history/Hardcore%20Mirage");
        assert!(sent[0].headers.contains(&("Cookie".to_string(), format!("POESESSID={SESSION}"))));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "User-Agent" && v == crate::http::DEFAULT_USER_AGENT));
        // The trade site's own page headers, as XileHUD sends them, and nothing else.
        assert!(sent[0].headers.contains(&("Referer".to_string(), "https://www.pathofexile.com/trade2".to_string())));
        assert!(sent[1].headers.contains(&("Referer".to_string(), "https://www.pathofexile.com/trade".to_string())));
        assert!(sent[0].headers.contains(&("X-Requested-With".to_string(), "XMLHttpRequest".to_string())));
        assert_eq!(sent[0].headers.len(), 5);
        assert!(!format!("{:?}", sent[0]).contains(SESSION));
        assert!(!format!("{c:?}").contains(SESSION));
        assert_eq!(c.game(), Game::Poe2);

        assert!(matches!(c.history("  "), Err(NetError::InvalidInput(_))));
        // A league name cannot escape the path.
        mock.push(200, &[], "[]");
        c.history("../../evil?x=1#y").unwrap();
        assert_eq!(mock.sent()[2].url, "https://www.pathofexile.com/api/trade2/history/..%2F..%2Fevil%3Fx%3D1%23y");
    }

    #[test]
    fn refuses_any_other_base_url_and_malformed_sessions() {
        let mock = Arc::new(MockTransport::default());
        for bad in [
            "http://www.pathofexile.com",
            "https://pathofexile.com",
            "https://www.pathofexile.com.evil.example",
            "https://www.pathofexile.com@evil.example",
            "https://www.pathofexile.com:8443",
            "https://evil.example",
            "",
        ] {
            let cfg = ClientConfig { base_url: bad.into(), ..Default::default() };
            let err = MerchantClient::with_parts(&cfg, Secret::new(SESSION), mock.clone(), limiter(&[]).0).unwrap_err();
            assert!(matches!(err, NetError::InvalidInput(_)), "{bad}");
            assert!(!err.to_string().contains(SESSION));
            assert!(MerchantClient::new(&cfg, Secret::new(SESSION)).is_err(), "{bad}");
        }
        for bad in ["", "short", "00112233445566778899aabbccddeef\n", "00112233445566778899aabbccddeeff; x=y"] {
            let err = MerchantClient::with_parts(&ClientConfig::default(), Secret::new(bad), mock.clone(), limiter(&[]).0).unwrap_err();
            assert!(matches!(&err, NetError::InvalidInput(m) if !m.contains("x=y")), "{bad:?}");
        }
        assert!(mock.sent().is_empty());
        assert!(is_official_url("https://www.pathofexile.com/api/trade2/history/Standard"));
        assert!(!is_official_url("https://www.pathofexile.com.evil.example/"));
        assert!(!is_official_url("https://user@www.pathofexile.com/"));
    }

    #[test]
    fn refused_session_and_other_statuses() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[]).0);
        // 401 is what the endpoint answers without a session (checked December 2026).
        mock.push(401, &[], r#"{"error":{"code":8,"message":"Unauthorized"}}"#);
        mock.push(403, &[], &format!("<html>Forbidden POESESSID={SESSION}</html>"));
        mock.push(302, &[("Location", "https://www.pathofexile.com/login")], "");
        for _ in 0..3 {
            let err = c.history("Standard").unwrap_err();
            assert!(matches!(err, NetError::SessionExpired));
            assert!(!err.to_string().contains(SESSION) && !format!("{err:?}").contains(SESSION));
        }
        mock.push(410, &[], r#"{"error":{"code":1,"message":"Resource not found"}}"#);
        assert!(matches!(c.history("Old League"), Err(NetError::Http { status: 410, .. })));
        mock.push(200, &[], r#"{"error":{"code":2,"message":"Invalid query"}}"#);
        assert!(matches!(c.history("Standard"), Err(NetError::Api { code: 2, .. })));
        mock.push_err(NetError::Offline("down".into()));
        assert!(c.history("Standard").unwrap_err().is_offline());
    }

    #[test]
    fn the_local_budget_refuses_without_sending() {
        let mock = Arc::new(MockTransport::default());
        let (lim, clock) = limiter(&[RateRule::new("Account", 2, 60, 60)]);
        let c = client(&mock, lim);
        mock.push(200, &[], PAGE1);
        mock.push(200, &[], PAGE1);
        mock.push(200, &[], PAGE2);
        c.history("Standard").unwrap();
        c.history("Standard").unwrap();
        let err = c.history("Standard").unwrap_err();
        assert!(matches!(err, NetError::RateLimited { local: true, .. }));
        assert_eq!(err.retry_after(), Some(Duration::from_secs(60)));
        assert_eq!(mock.sent().len(), 2);
        clock.advance(Duration::from_secs(61));
        assert_eq!(c.history("Standard").unwrap().len(), 4);
    }

    #[test]
    fn a_429_blocks_and_real_headers_replace_the_seed() {
        let mock = Arc::new(MockTransport::default());
        let (lim, _clock) = limiter(&[RateRule::new("Account", 5, 60, 60)]);
        let c = client(&mock, lim.clone());
        // The header values are invented; only their format is the trade API's.
        mock.push(
            200,
            &[
                ("X-Rate-Limit-Policy", "some-real-policy"),
                ("X-Rate-Limit-Rules", "Account"),
                ("X-Rate-Limit-Account", "3:60:120"),
                ("X-Rate-Limit-Account-State", "1:60:0"),
            ],
            PAGE1,
        );
        mock.push(
            429,
            &[
                ("X-Rate-Limit-Policy", "some-real-policy"),
                ("X-Rate-Limit-Rules", "Account"),
                ("X-Rate-Limit-Account", "3:60:120"),
                ("X-Rate-Limit-Account-State", "4:60:120"),
                ("Retry-After", "120"),
            ],
            r#"{"error":{"code":3,"message":"Rate limit exceeded"}}"#,
        );
        c.history("Standard").unwrap();
        let err = c.history("Standard").unwrap_err();
        assert!(matches!(&err, NetError::RateLimited { local: false, policy: Some(p), .. } if p == "some-real-policy"));
        assert_eq!(err.retry_after(), Some(Duration::from_secs(120)));
        // Now blocked locally: nothing more is sent.
        assert!(matches!(c.history("Standard"), Err(NetError::RateLimited { local: true, .. })));
        assert_eq!(mock.sent().len(), 2);
        assert!(lim.snapshot().iter().any(|p| p.policy == "some-real-policy" && p.blocked_for.is_some()));
    }

    #[test]
    fn default_limiter_refuses_and_knows_the_assumed_policy() {
        let l = merchant_limiter();
        assert!(matches!(l.config().mode, LimitMode::Refuse));
        assert!(l.snapshot().iter().any(|p| p.policy == MERCHANT_ASSUMED_POLICY && p.windows.len() == 3));
        assert!(Arc::ptr_eq(&l, &merchant_limiter()));
    }

    #[test]
    fn an_item_attached_later_does_not_make_a_second_sale() {
        let without = r#"{"entries":[{"time":1796000000,"item":null,"price":{"amount":3,"currency":"divine"}}]}"#;
        let with = r#"{"entries":[{"time":1796000000,"item":{"id":"abc","name":"Doom Spiral","typeLine":"Sapphire Ring"},"price":{"amount":3,"currency":"divine"}}]}"#;
        let mut log = SaleLog::new();
        assert_eq!(log.merge(parse_history(without).unwrap()), 1);
        assert_eq!(log.merge(parse_history(with).unwrap()), 0, "the same sale, now with its item");
        assert_eq!(log.len(), 1);
        assert_eq!(log.sales()[0].item_name, "Doom Spiral");
        assert_eq!(log.merge(parse_history(without).unwrap()), 0, "an incomplete copy again");
        assert_eq!(log.len(), 1);
        // Both in one answer still count once.
        let mut log = SaleLog::new();
        let mut both = parse_history(without).unwrap();
        both.extend(parse_history(with).unwrap());
        assert_eq!(log.merge(both), 1);
        assert_eq!(log.len(), 1);
    }

    #[test]
    fn merging_dedupes_sorts_and_fills_in_pending_items() {
        let mut log = SaleLog::new();
        assert_eq!(log.merge(parse_history(PAGE1).unwrap()), 5);
        assert_eq!(log.merge(parse_history(PAGE1).unwrap()), 0);
        assert_eq!(log.len(), 5);
        // Page 2 overlaps in three sales, completes the pending one and adds one.
        let pending_id = log.sales().iter().find(|s| !s.has_item).unwrap().id.clone();
        assert_eq!(log.merge(parse_history(PAGE2).unwrap()), 1);
        assert_eq!(log.len(), 6);
        let filled = log.sales().iter().find(|s| s.id == pending_id).unwrap();
        assert_eq!((filled.has_item, filled.item_name.as_str()), (true, "Perfect Jeweller's Orb"));
        // A later incomplete copy does not wipe the item again.
        assert_eq!(log.merge(parse_history(PAGE1).unwrap()), 0);
        assert!(log.sales().iter().all(|s| s.has_item));
        assert!(log.sales().windows(2).all(|w| w[0].sold_at >= w[1].sold_at));
        assert_eq!(log.sales()[0].item_name, "Hollow Thread");
        // Sales without an id are ignored.
        assert_eq!(log.merge(vec![Sale::default()]), 0);
        assert!(!log.is_empty());
    }

    #[test]
    fn a_pending_sale_filled_in_under_a_new_id_is_not_new() {
        let sale = |id: &str, at: u64, amount: f64, item: bool| Sale { id: id.into(), sold_at: at, has_item: item, item_name: if item { "Orb".into() } else { String::new() }, price_amount: amount, price_currency: "divine".into(), ..Default::default() };
        let mut log = SaleLog::new();
        assert_eq!(log.merge_added(vec![sale("anon-1", 100, 4.0, false)]), ["anon-1"]);
        // The pending 4 div sale gets its item (and so a new id) along with a new 2 div sale.
        assert_eq!(log.merge_added(vec![sale("item-1@100", 100, 4.0, true), sale("item-2@200", 200, 2.0, true)]), ["item-2@200"]);
        assert_eq!(log.len(), 2);
    }

    #[test]
    fn the_cap_drops_the_oldest() {
        let sale = |n: u64| Sale { id: format!("s{n}"), sold_at: n, item_name: format!("Item {n}"), price_amount: 1.0, price_currency: "exalted".into(), ..Default::default() };
        let mut log = SaleLog::with_cap(3);
        assert_eq!(log.merge((1..=5).map(sale).collect()), 3);
        assert_eq!(log.sales().iter().map(|s| s.sold_at).collect::<Vec<_>>(), vec![5, 4, 3]);
        // Older than everything kept: dropped at once, so not new.
        assert_eq!(log.merge(vec![sale(2)]), 0);
        assert_eq!(log.merge(vec![sale(9), sale(1)]), 1);
        assert_eq!(log.sales().iter().map(|s| s.sold_at).collect::<Vec<_>>(), vec![9, 5, 4]);
        assert_eq!((log.cap(), SaleLog::with_cap(0).cap(), SaleLog::default().cap()), (3, 1, DEFAULT_SALE_CAP));
    }

    #[test]
    fn totals_and_search() {
        let mut log = SaleLog::new();
        log.merge(parse_history(PAGE1).unwrap());
        log.merge(parse_history(PAGE2).unwrap());
        let totals = log.totals();
        assert_eq!(totals.iter().map(|(c, _, n)| (c.as_str(), *n)).collect::<Vec<_>>(), vec![("divine", 2), ("exalted", 4)]);
        assert!((totals[0].1 - 4.0).abs() < 1e-9 && (totals[1].1 - 58.5).abs() < 1e-9);
        // The day up to the newest sale leaves out the two oldest.
        let newest = log.sales()[0].sold_at;
        let day = log.totals_in_last(Duration::from_secs(86_400), newest);
        assert_eq!(day.iter().map(|(c, a, n)| (c.as_str(), *a, *n)).collect::<Vec<_>>(), vec![("divine", 1.0, 1), ("exalted", 53.5, 3)]);
        assert_eq!(log.between(newest, newest).count(), 1);
        assert!(log.totals_between(0, 10).is_empty());

        assert_eq!(log.search("").len(), 6);
        assert_eq!(log.search("jeweller").len(), 2);
        assert_eq!(log.search("JEWELLER perfect").len(), 1);
        assert_eq!(log.search("ring rare")[0].item_name, "Dread Loop");
        assert_eq!(log.search("divine").len(), 2);
        assert_eq!(log.search("~price 12").len(), 1);
        assert!(log.search("mirror").is_empty());
    }

    #[test]
    fn json_round_trip_and_tolerant_loading() {
        let mut log = SaleLog::with_cap(100);
        log.merge(parse_history(PAGE1).unwrap());
        let json = log.to_json().unwrap();
        let back = SaleLog::from_json(&json).unwrap();
        assert_eq!((back.len(), back.cap()), (5, 100));
        assert_eq!(back.sales()[0].id, log.sales()[0].id);
        assert!(back.sales().iter().zip(log.sales()).all(|(a, b)| a.id == b.id && (a.price_amount - b.price_amount).abs() < 1e-9));
        // Unsorted, duplicated, with unknown and missing fields.
        let messy = r#"{"sales":[{"id":"a","sold_at":1,"future_field":true},{"id":"b","sold_at":2},{"id":"a","sold_at":1}]}"#;
        let loaded = SaleLog::from_json(messy).unwrap();
        assert_eq!(loaded.sales().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), vec!["b", "a"]);
        assert_eq!(loaded.cap(), DEFAULT_SALE_CAP);
        assert!(SaleLog::from_json("{}").unwrap().is_empty());
        assert!(matches!(SaleLog::from_json("nope"), Err(NetError::Decode(_))));
    }
    // Hand-written entries around item objects taken unchanged from real trade
    // recordings (testdata/net/poe1_fetch_crafted.json, poe1_fetch_cluster.json).
    const POE1_PAGE: &str = include_str!("../../../testdata/merchant/history_poe1_page1.json");
    const COVENS_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_currency_covens.json");

    fn covens_rates() -> Rates {
        let mut idx = crate::ninja::PriceIndex::new(Game::Poe1, "Covens");
        idx.add_exchange_overview("Currency", COVENS_CURRENCY).unwrap();
        idx.rates
    }

    #[test]
    fn poe1_history_keeps_the_whole_item() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[]).0).for_game(Game::Poe1);
        mock.push(200, &[], POE1_PAGE);
        let sales = c.history("Covens").unwrap();
        assert_eq!(mock.sent()[0].url, "https://www.pathofexile.com/api/trade/history/Covens");
        assert_eq!(sales.len(), 4);
        assert!(sales.iter().all(|s| s.game == Some(Game::Poe1) && s.league.as_deref() == Some("Covens")));
        let staff = &sales[0];
        assert_eq!((staff.item_name.as_str(), staff.base_type.as_str(), staff.rarity.as_str(), staff.ilvl), ("Eagle Spell", "Foul Staff", "Rare", Some(86)));
        assert_eq!((staff.price_amount, staff.price_currency.as_str()), (3.0, "divine"));
        // Modifiers, quality, sockets and flags of the sold item are all there.
        assert!(staff.mod_lines().len() >= 6, "{:?}", staff.mod_lines());
        assert_eq!(staff.quality(), Some(20));
        assert_eq!(staff.sockets().chars().filter(|c| *c == '-').count(), 5);
        assert!(!staff.corrupted());
        let item = staff.item.as_ref().unwrap();
        assert!(!item.properties.is_empty() && !item.requirements.is_empty() && item.ilvl == Some(86));
        // The cluster jewel keeps its enchantments.
        let jewel = sales.iter().find(|s| s.base_type == "Large Cluster Jewel").unwrap();
        assert!(jewel.mod_lines().iter().any(|l| l.contains("Added Small Passive Skills grant: 10% increased Spell Damage")));
        // An entry whose item is still pending has none of it and says so.
        let pending = sales.last().unwrap();
        assert!(!pending.has_item && pending.item.is_none() && pending.mod_lines().is_empty());
        assert_eq!(pending.display_name(), "(item details pending)");
        // The search reaches into modifiers.
        let mut log = SaleLog::new();
        assert_eq!(log.merge(sales), 4);
        assert_eq!(log.search("spell damage cluster").len(), 1);
        assert_eq!(log.of(Game::Poe1, "Covens").count(), 4);
        assert_eq!(log.of(Game::Poe2, "Covens").count(), 0);
        assert_eq!(log.of(Game::Poe1, "Standard").count(), 0);
        // The log knows whose it is and refuses to become someone else's.
        assert_eq!(log.account(), None);
        assert!(log.set_account("Wanderer#4821"));
        assert!(log.set_account("wanderer#4821"));
        assert!(!log.set_account("Other#0001"));
        assert_eq!(log.account(), Some("wanderer#4821"));
        assert_eq!(SaleLog::from_json(&log.to_json().unwrap()).unwrap().account(), Some("wanderer#4821"));
        // The item survives the log's disk format.
        let back = SaleLog::from_json(&log.to_json().unwrap()).unwrap();
        assert_eq!(back.sales()[0].mod_lines(), log.sales()[0].mod_lines());
        assert_eq!(back.sales()[0].game, Some(Game::Poe1));
    }

    #[test]
    fn unknown_entry_fields_are_kept() {
        let sales = parse_history(r#"{"result":[{"time":"2026-12-01T00:00:00Z","item_id":"a","price":{"amount":1,"currency":"chaos"},"item":null,"fee":{"gold":1200},"stash":"Shop 2"}]}"#).unwrap();
        assert_eq!(sales[0].extra.len(), 2);
        assert_eq!(sales[0].extra["fee"]["gold"], 1200);
        assert_eq!(sales[0].extra["stash"], "Shop 2");
    }

    #[test]
    fn income_is_converted_and_what_cannot_be_is_reported() {
        let rates = covens_rates();
        let mut log = SaleLog::new();
        log.merge(parse_history(POE1_PAGE).unwrap());
        let inc = log.converted_total(&rates, "chaos");
        // 3 divine + 120 chaos; the two currencies without a rate are listed, not dropped.
        assert_eq!(inc.sales, 2);
        assert!((inc.total - (3.0 / 0.004814 + 120.0)).abs() < 1e-6, "{}", inc.total);
        assert_eq!(inc.unconverted, vec![("ancient-token".to_string(), 1.0, 1), ("unknown-coin".to_string(), 2.0, 1)]);
        let div = log.converted_total(&rates, "divine");
        assert!((div.total - (3.0 + 120.0 * 0.004814)).abs() < 1e-9);
        assert_eq!(div.currency, "divine");
        // Without rates nothing converts except the target currency itself.
        let none = log.converted_total(&Rates::default(), "chaos");
        assert_eq!((none.sales, none.total, none.unconverted.len()), (1, 120.0, 3));
        // A window.
        let day6 = parse_iso8601("2026-12-06T00:00:00Z").unwrap();
        let w = log.converted_between(&rates, "chaos", day6, day6 + 86_399);
        assert_eq!((w.sales, w.unconverted.len()), (2, 0));
        assert_eq!(log.sales()[0].price_in(&rates, "divine"), Some(3.0));

        // Per day, oldest first; the offset moves the day boundary.
        let days = log.daily_income(&rates, "chaos", |_| 0);
        assert_eq!(days.iter().map(|d| d.date.as_str()).collect::<Vec<_>>(), vec!["2026-12-05", "2026-12-06"]);
        assert_eq!(days[1].day_start, day6);
        assert_eq!((days[0].income.sales, days[0].income.unconverted.len(), days[1].income.sales), (0, 2, 2));
        // At UTC+1 the 23:59:30 sale of the 5th falls on the 6th.
        let shifted = log.daily_income(&rates, "chaos", |_| 3600);
        assert_eq!(shifted[1].income.unconverted.len(), 1);
        assert_eq!(shifted[1].day_start, day6 - 3600);
        assert!(SaleLog::new().daily_income(&rates, "chaos", |_| 0).is_empty());
    }

    #[test]
    fn a_sale_is_worth_what_it_was_when_it_sold() {
        // What 100 exalted came to as the league aged: 2.9 divine on the first day, 0.5 five days on.
        let per_divine = |n: f64| Rates { primary: "divine".into(), per_primary: [("exalted".to_string(), n), ("chaos".to_string(), 40.0), ("annulment".to_string(), 7.0)].into() };
        let start = 1_797_206_400;
        let sale = |id: &str, at: u64, amount: f64, currency: &str| Sale { id: id.into(), sold_at: at, price_amount: amount, price_currency: currency.into(), ..Sale::default() };
        let mut log = SaleLog::new();
        log.merge(vec![sale("first", start, 100.0, "exalted"), sale("div", start, 1.0, "divine"), sale("odd", start, 3.0, "odd-coin")]);
        assert_eq!(log.keep_rates(&per_divine(34.5), start + 7200, "divine"), 2, "the odd coin has no rate to keep");
        // A reading further from the sale changes nothing, a nearer one does.
        assert_eq!(log.keep_rates(&per_divine(50.0), start + 9000, "divine"), 0);
        assert_eq!(log.keep_rates(&per_divine(34.0), start + 60, "divine"), 2);
        let today = per_divine(200.0);
        log.merge(vec![sale("late", start + 5 * 86_400, 100.0, "exalted")]);
        // Five days on, only the new sale is near enough.
        assert_eq!(log.keep_rates(&today, start + 5 * 86_400 + 600, "divine"), 1);
        let inc = log.converted_total(&today, "divine");
        assert!((inc.total - (100.0 / 34.0 + 1.0 + 0.5)).abs() < 1e-9, "{}", inc.total);
        assert_eq!((inc.sales, inc.at_current, inc.unconverted.len()), (3, 0, 1));
        let days = log.daily_income(&today, "divine", |_| 0);
        assert!((days[0].income.total - (100.0 / 34.0 + 1.0)).abs() < 1e-9 && (days[1].income.total - 0.5).abs() < 1e-9);
        // Only what matters is kept, and it survives the file.
        let kept = log.sales().iter().find(|s| s.id == "first").unwrap().rates_then.clone().unwrap();
        assert_eq!((kept.at, kept.rates.per_primary.len()), (start + 60, 2));
        assert_eq!(SaleLog::from_json(&log.to_json().unwrap()).unwrap(), log);
        // A currency the kept rates do not have, and a sale nobody read in time, take today's.
        let inc = log.converted_total(&today, "annulment");
        assert_eq!((inc.sales, inc.at_current), (3, 3));
        log.merge(vec![sale("missed", start + 86_400, 10.0, "exalted")]);
        assert_eq!(log.converted_total(&today, "divine").at_current, 1);
        // The details that arrive later do not cost the sale its rates.
        log.merge(vec![Sale { has_item: true, item_name: "Orb".into(), ..sale("first", start, 100.0, "exalted") }]);
        let first = log.sales().iter().find(|s| s.id == "first").unwrap();
        assert_eq!((first.item_name.as_str(), first.rates_then.as_ref()), ("Orb", Some(&kept)));
    }

    #[test]
    fn csv_export() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[]).0).for_game(Game::Poe1);
        mock.push(200, &[], POE1_PAGE);
        let mut log = SaleLog::new();
        log.merge(c.history("Covens").unwrap());
        let csv = log.to_csv();
        let rows: Vec<&str> = csv.split("\r\n").collect();
        assert_eq!(rows.len(), 6); // header, four sales, trailing empty piece
        assert!(rows[0].starts_with("sold_at_utc,sold_at_unix,game,league,item,base_type,rarity,"));
        assert!(rows[0].ends_with(",price_amount,price_currency,buyer,note,item_id,modifiers"));
        assert!(rows[1].starts_with("2026-12-06T21:14:03Z,"));
        assert!(rows[1].contains(",poe1,Covens,Eagle Spell,Foul Staff,Rare,86,,20,false,"));
        assert!(rows[1].contains(",3,divine,"));
        assert!(rows[1].contains(" | "));
        // The pending sale has empty item columns but keeps its price.
        assert!(rows[4].contains(",poe1,Covens,,,,,,,,,2,unknown-coin,"));
        // Quoting: commas, quotes and formula-looking text.
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=cmd()"), "'=cmd()");
        assert_eq!(csv_field("+12% to Fire Resistance"), "'+12% to Fire Resistance");
        assert_eq!(csv_field("-5"), "-5");
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(SaleLog::new().to_csv().matches("\r\n").count(), 1);
        assert_eq!(civil(0), ("1970-01-01".to_string(), "00:00:00".to_string()));
        assert_eq!(civil(parse_iso8601("2028-02-29T23:59:59Z").unwrap()), ("2028-02-29".to_string(), "23:59:59".to_string()));
    }

    #[test]
    fn session_check_works_per_game() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[]).0);
        mock.push(200, &[], r#"{"result":[]}"#);
        assert!(c.validate_session("Runes of Aldur").is_ok());
        assert_eq!(mock.sent()[0].url, "https://www.pathofexile.com/api/trade2/history/Runes%20of%20Aldur");
        mock.push(401, &[], r#"{"error":{"code":8,"message":"Unauthorized"}}"#);
        assert!(matches!(c.validate_session("Runes of Aldur"), Err(NetError::SessionExpired)));
        // "League has ended" is not a verdict on the session.
        mock.push(410, &[], "");
        assert!(matches!(c.validate_session("Dawn of the Hunt"), Err(NetError::Http { status: 410, .. })));
        mock.push_err(NetError::Offline("down".into()));
        assert!(c.validate_session("Runes of Aldur").unwrap_err().is_offline());
    }
}
