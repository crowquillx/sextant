//! Reads the logged-in user's Path of Exile 1 stash and values it against a
//! [`PriceIndex`]. Path of Exile 2 has no stash endpoint.
//!
//! Website endpoints used, both authenticated by the `POESESSID` cookie:
//!
//! * `GET /character-window/get-stash-items?accountName=…&realm=pc&league=…&tabs=1&tabIndex=N`
//!   answers `{ numTabs, tabs: [...], items: [...] }` (`tabs=0` omits the tab list).
//!   Checked without a session in December 2026: it answers 403 and announces the
//!   rate-limit policy `backend-item-request-limit` (`Ip: 30:60:120,90:1800:600,180:7200:3600`).
//! * `GET /my-account` to learn the account name ([`StashClient::account_name`]). The
//!   old `/character-window/get-account-name` endpoint answers 404 today. `/my-account`
//!   answers 401 without a session; what it contains *with* one could not be checked, so
//!   the account name can always be supplied by the user instead.
//!
//! Account names carry a discriminator (`Name#1234`); the `#` must be sent as `%23`.
//!
//! The session cookie is attached only to requests for `https://www.pathofexile.com`,
//! redirects are never followed, and the cookie never appears in an error or in `Debug`.

use crate::error::NetError;
use crate::http::{HttpRequest, HttpResponse, Transport, UreqTransport, url_encode};
use crate::ninja::{Confidence, LookupHints, PriceIndex, Rates};
use crate::ratelimit::{LimitMode, LimiterConfig, RateLimiter, RateRule};
use crate::secrets::{Secret, valid_poesessid};
use crate::trade::{ClientConfig, http_error};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The only origin the session cookie is ever sent to.
pub const STASH_ORIGIN: &str = "https://www.pathofexile.com";

/// Rate-limiter endpoint key of the stash endpoint.
pub const STASH_ENDPOINT: &str = "stash";

const ACCOUNT_ENDPOINT: &str = "account-page";

/// `frameType` of normal-rarity items (also fragments and scarabs).
pub const FRAME_NORMAL: u32 = 0;
/// `frameType` of magic items.
pub const FRAME_MAGIC: u32 = 1;
/// `frameType` of rare items.
pub const FRAME_RARE: u32 = 2;
/// `frameType` of unique items.
pub const FRAME_UNIQUE: u32 = 3;
/// `frameType` of skill gems.
pub const FRAME_GEM: u32 = 4;
/// `frameType` of currency.
pub const FRAME_CURRENCY: u32 = 5;
/// `frameType` of divination cards.
pub const FRAME_DIVINATION_CARD: u32 = 6;
/// `frameType` of relic (foil) uniques.
pub const FRAME_RELIC: u32 = 9;

/// The limiter shared by every [`StashClient`] created with [`StashClient::new`].
///
/// It waits (up to 90 s per request) instead of refusing, and starts from the limits
/// the endpoint announced in December 2026 until a response says otherwise.
pub fn stash_limiter() -> Arc<RateLimiter> {
    static LIMITER: OnceLock<Arc<RateLimiter>> = OnceLock::new();
    LIMITER
        .get_or_init(|| {
            let l = RateLimiter::new(LimiterConfig {
                mode: LimitMode::Wait { max_wait: Duration::from_secs(90) },
                hit_margin: 2,
                time_margin: Duration::from_secs(1),
            });
            seed_stash_defaults(&l);
            Arc::new(l)
        })
        .clone()
}

/// Registers the stash endpoint's default policy on a limiter.
pub fn seed_stash_defaults(limiter: &RateLimiter) {
    limiter.set_default_policy(
        STASH_ENDPOINT,
        "backend-item-request-limit",
        &[RateRule::new("Ip", 30, 60, 120), RateRule::new("Ip", 90, 1800, 600), RateRule::new("Ip", 180, 7200, 3600)],
    );
}

/// One stash tab.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashTab {
    /// Zero-based position, the `tabIndex` to request.
    pub index: u32,
    /// Opaque tab id.
    pub id: String,
    /// Name given by the player.
    pub name: String,
    /// Tab type (`PremiumStash`, `CurrencyStash`, `QuadStash`, `MapStash`, …).
    pub kind: String,
    /// Tab colour as `(r, g, b)`.
    pub colour: (u8, u8, u8),
}

/// One item in a stash tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StashItem {
    /// Rare/unique name (empty for everything else).
    pub name: String,
    /// Type line (for magic items it includes the affixes).
    pub type_line: String,
    /// Base type.
    pub base_type: String,
    /// Raw `frameType` (see the `FRAME_*` constants).
    pub frame_type: u32,
    /// Stack size of stackables.
    pub stack_size: Option<u32>,
    /// Icon URL.
    pub icon: Option<String>,
    /// Item level.
    pub ilvl: Option<u32>,
    /// Identified flag.
    pub identified: bool,
    /// Corrupted flag.
    pub corrupted: bool,
    /// Size of the largest group of linked sockets.
    pub links: Option<u8>,
    /// Gem level.
    pub gem_level: Option<u32>,
    /// Gem quality in percent.
    pub gem_quality: Option<u32>,
    /// Map tier.
    pub map_tier: Option<u32>,
    /// Column inside the tab.
    pub x: u32,
    /// Row inside the tab.
    pub y: u32,
    /// Width in cells.
    pub w: u32,
    /// Height in cells.
    pub h: u32,
    /// Index of the tab the item is in.
    pub tab_index: u32,
}

impl StashItem {
    /// Name to show: the unique/rare name when there is one, otherwise the type line.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.type_line } else { &self.name }
    }
}

/// The answer to one stash request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashPage {
    /// Number of tabs in the league.
    pub num_tabs: u32,
    /// Tab list; empty unless it was requested.
    pub tabs: Vec<StashTab>,
    /// Items of the requested tab.
    pub items: Vec<StashItem>,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn number(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

/// First run of digits in the first value of the property called `name` (`"20 (Max)"`, `"+20%"`).
fn property_number(item: &Value, name: &str) -> Option<u32> {
    let props = item.get("properties")?.as_array()?;
    let value = props.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(name))?.get("values")?.get(0)?.get(0)?.as_str()?;
    let digits: String = value.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit() || *c == ',').collect();
    digits.replace(',', "").parse().ok()
}

fn largest_link_group(item: &Value) -> Option<u8> {
    let sockets = item.get("sockets")?.as_array()?;
    let mut groups: HashMap<u64, u8> = HashMap::new();
    for s in sockets {
        if let Some(g) = s.get("group").and_then(Value::as_u64) {
            *groups.entry(g).or_default() += 1;
        }
    }
    groups.into_values().max()
}

fn parse_item(v: &Value, tab_index: u32) -> Option<StashItem> {
    if !v.is_object() {
        return None;
    }
    let type_line = text(v, "typeLine");
    let base_type = match text(v, "baseType") {
        b if b.is_empty() => type_line.clone(),
        b => b,
    };
    Some(StashItem {
        name: text(v, "name"),
        type_line,
        base_type,
        frame_type: number(v, "frameType").unwrap_or(FRAME_NORMAL),
        stack_size: number(v, "stackSize").or_else(|| property_number(v, "Stack Size")),
        icon: v.get("icon").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        ilvl: number(v, "ilvl").filter(|n| *n > 0),
        identified: v.get("identified").and_then(Value::as_bool).unwrap_or(true),
        corrupted: v.get("corrupted").and_then(Value::as_bool).unwrap_or(false),
        links: largest_link_group(v),
        gem_level: property_number(v, "Level"),
        gem_quality: property_number(v, "Quality"),
        map_tier: property_number(v, "Map Tier"),
        x: number(v, "x").unwrap_or(0),
        y: number(v, "y").unwrap_or(0),
        w: number(v, "w").unwrap_or(1),
        h: number(v, "h").unwrap_or(1),
        tab_index,
    })
}

fn parse_tab(v: &Value, position: usize) -> Option<StashTab> {
    if !v.is_object() {
        return None;
    }
    let channel = |c: &str| v.get("colour").and_then(|col| col.get(c)).and_then(Value::as_u64).unwrap_or(0).min(255) as u8;
    Some(StashTab {
        index: number(v, "i").unwrap_or(position as u32),
        id: text(v, "id"),
        name: text(v, "n"),
        kind: text(v, "type"),
        colour: (channel("r"), channel("g"), channel("b")),
    })
}

/// Parses a `get-stash-items` body. Unknown fields are ignored and malformed items
/// are skipped; `tab_index` is stamped on every item.
pub fn parse_stash_page(json: &str, tab_index: u32) -> Result<StashPage, NetError> {
    let v: Value = serde_json::from_str(json)?;
    if let Some(err) = v.get("error") {
        return Err(NetError::Api {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err.get("message").and_then(Value::as_str).unwrap_or("the stash request was refused").to_string(),
        });
    }
    if !v.is_object() {
        // The endpoint answers a bare `false` for a league or account it does not accept.
        return Err(NetError::Api { code: 0, message: "the stash request was refused: check the league and account name".into() });
    }
    let list = |key: &str| v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let tabs: Vec<StashTab> = list("tabs").iter().enumerate().filter_map(|(i, t)| parse_tab(t, i)).collect();
    let items = list("items").iter().filter_map(|i| parse_item(i, tab_index)).collect();
    Ok(StashPage { num_tabs: number(&v, "numTabs").unwrap_or(tabs.len() as u32), tabs, items })
}

/// Canonical form of an account name: trimmed, with the profile-URL form `Name-1234`
/// turned into `Name#1234`.
pub fn normalize_account_name(name: &str) -> String {
    let name = name.trim();
    if let Some((head, tail)) = name.rsplit_once('-')
        && !head.is_empty()
        && !head.contains('#')
        && tail.len() == 4
        && tail.bytes().all(|b| b.is_ascii_digit())
    {
        return format!("{head}#{tail}");
    }
    name.to_string()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((a * 16 + b) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Finds the account name in the HTML of a logged-in website page, from the first
/// `/account/view-profile/<name>` link (the form Path of Building relies on).
pub fn parse_account_name(html: &str) -> Option<String> {
    const MARKER: &str = "/account/view-profile/";
    html.match_indices(MARKER).find_map(|(at, _)| {
        let rest = &html[at + MARKER.len()..];
        let end = rest.find(|c: char| matches!(c, '/' | '"' | '\'' | '?' | '&' | '<' | '>') || c.is_whitespace()).unwrap_or(rest.len());
        let name = normalize_account_name(&percent_decode(&rest[..end]));
        (!name.is_empty() && name.chars().count() <= 64).then_some(name)
    })
}

/// Whether `url` is an HTTPS URL on exactly the official website host.
fn is_official_url(url: &str) -> bool {
    url.strip_prefix("https://")
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .is_some_and(|host| host == &STASH_ORIGIN["https://".len()..])
}

/// Progress of [`StashClient::fetch_all`], reported after every tab.
#[derive(Clone, Debug, PartialEq)]
pub struct StashProgress {
    /// Tabs downloaded so far.
    pub done: usize,
    /// Tabs in the league.
    pub total: usize,
    /// The tab that was just downloaded.
    pub tab: StashTab,
    /// Number of items in that tab.
    pub items: usize,
}

/// Why a multi-tab download ended early.
#[derive(Clone, Debug)]
pub struct StashStop {
    /// The error that ended it; `None` when the progress callback asked to stop.
    pub error: Option<NetError>,
    /// For a rate limit: how long to wait before calling [`StashClient::fetch_more`].
    pub retry_after: Option<Duration>,
    /// Indices of the tabs not downloaded yet.
    pub remaining: Vec<u32>,
}

/// What a multi-tab download produced.
#[derive(Clone, Debug, Default)]
pub struct StashFetch {
    /// Every tab of the league.
    pub tabs: Vec<StashTab>,
    /// Items of the downloaded tabs.
    pub items: Vec<StashItem>,
    /// Indices of the downloaded tabs.
    pub fetched: Vec<u32>,
    /// `None` when every tab was downloaded.
    pub stopped: Option<StashStop>,
}

impl StashFetch {
    /// Whether every tab was downloaded.
    pub fn is_complete(&self) -> bool {
        self.stopped.is_none()
    }
}

/// Blocking client for the logged-in user's PoE1 stash.
#[derive(Clone)]
pub struct StashClient {
    session: Secret,
    user_agent: String,
    realm: String,
    transport: Arc<dyn Transport>,
    limiter: Arc<RateLimiter>,
}

impl fmt::Debug for StashClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StashClient").field("session", &self.session).field("realm", &self.realm).finish_non_exhaustive()
    }
}

impl StashClient {
    /// Client on the real network with the shared [`stash_limiter`].
    ///
    /// `session` is the `POESESSID` value; `cfg.poesessid` is not used. Fails with
    /// [`NetError::InvalidInput`] when `cfg.base_url` is not the official HTTPS site
    /// (the cookie is never sent anywhere else) or the session id is malformed.
    pub fn new(cfg: &ClientConfig, session: Secret) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Self::with_parts(cfg, session, transport, stash_limiter())
    }

    /// Client from explicit parts (mock transport, custom limiter). The same checks as
    /// [`StashClient::new`] apply; the transport should not follow redirects.
    pub fn with_parts(
        cfg: &ClientConfig,
        session: Secret,
        transport: Arc<dyn Transport>,
        limiter: Arc<RateLimiter>,
    ) -> Result<Self, NetError> {
        if cfg.base_url.trim_end_matches('/') != STASH_ORIGIN {
            return Err(NetError::InvalidInput(
                "the stash can only be read from https://www.pathofexile.com; refusing to send the session elsewhere".into(),
            ));
        }
        if !valid_poesessid(session.expose()) {
            return Err(NetError::InvalidInput("POESESSID must be 32 hexadecimal characters".into()));
        }
        let realm = cfg.realm.clone().filter(|r| !r.trim().is_empty()).unwrap_or_else(|| "pc".into());
        Ok(Self { session, user_agent: cfg.user_agent.clone(), realm, transport, limiter })
    }

    /// The limiter in use (for status display via [`RateLimiter::snapshot`]).
    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Sends an authenticated `GET` for `path_and_query` on [`STASH_ORIGIN`].
    fn send(&self, endpoint: &str, path_and_query: &str, accept: &str) -> Result<HttpResponse, NetError> {
        let url = format!("{STASH_ORIGIN}{path_and_query}");
        // The cookie goes to the official HTTPS host or nowhere.
        if !path_and_query.starts_with('/') || !is_official_url(&url) {
            return Err(NetError::InvalidInput("refusing to send the session to a non-official URL".into()));
        }
        let req = HttpRequest::get(url)
            .header("User-Agent", self.user_agent.clone())
            .header("Accept", accept)
            .header("Cookie", format!("POESESSID={}", self.session.expose()));
        self.limiter.acquire(endpoint)?;
        let resp = self.transport.execute(&req)?;
        let blocked = self.limiter.update(endpoint, &resp);
        match resp.status {
            429 => Err(NetError::RateLimited {
                retry_after: blocked.unwrap_or(Duration::from_secs(60)),
                policy: resp.header("x-rate-limit-policy").map(str::to_string),
                local: false,
            }),
            // A redirect here means "go to the login page".
            401 | 403 | 300..=399 => Err(NetError::SessionExpired),
            _ if !resp.is_success() => Err(http_error(&resp)),
            _ => Ok(resp),
        }
    }

    /// Learns the account name (`Name#1234`) of the session from the `/my-account` page.
    ///
    /// [`NetError::SessionExpired`] when the site refuses the cookie; [`NetError::Decode`]
    /// when the page has no recognisable profile link, in which case the user has to
    /// type the account name.
    pub fn account_name(&self) -> Result<String, NetError> {
        let resp = self.send(ACCOUNT_ENDPOINT, "/my-account", "text/html")?;
        parse_account_name(&resp.body)
            .ok_or_else(|| NetError::Decode("could not find the account name on the account page; enter it manually".into()))
    }

    /// Downloads one tab. With `with_tabs` the answer also carries the tab list.
    ///
    /// `account` is the full account name (`Name#1234`, or `Name-1234` as in profile URLs).
    /// A 401/403 is [`NetError::SessionExpired`]; the site also answers that way when
    /// the account name is not the one the session belongs to.
    pub fn tab_page(&self, account: &str, league: &str, tab_index: u32, with_tabs: bool) -> Result<StashPage, NetError> {
        let account = normalize_account_name(account);
        if account.is_empty() || league.trim().is_empty() {
            return Err(NetError::InvalidInput("account name and league are required".into()));
        }
        let path = format!(
            "/character-window/get-stash-items?accountName={}&realm={}&league={}&tabs={}&tabIndex={}",
            url_encode(&account),
            url_encode(&self.realm),
            url_encode(league),
            u8::from(with_tabs),
            tab_index
        );
        let resp = self.send(STASH_ENDPOINT, &path, "application/json")?;
        parse_stash_page(&resp.body, tab_index)
    }

    /// Downloads every tab of a league, politely: one request per tab, one after the
    /// other, each through the rate limiter.
    ///
    /// `progress` is called after every tab; return `false` to stop. Only a failure of
    /// the first request is an `Err`. Later failures (a rate limit the limiter will not
    /// wait out, a 429, a lost connection) end the download cleanly: the result holds
    /// what was downloaded and [`StashFetch::stopped`] says why, how long to wait and
    /// which tabs are missing, ready for [`StashClient::fetch_more`]. Nothing is retried
    /// automatically.
    pub fn fetch_all(
        &self,
        account: &str,
        league: &str,
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) -> Result<StashFetch, NetError> {
        let first = self.tab_page(account, league, 0, true)?;
        let mut out = StashFetch { tabs: first.tabs, items: Vec::new(), fetched: Vec::new(), stopped: None };
        let mut remaining: Vec<u32> = out.tabs.iter().map(|t| t.index).collect();
        let mut go_on = true;
        // Tab 0 came with the list; when the list does not start at 0 its items are dropped.
        if let Some(pos) = remaining.iter().position(|i| *i == 0) {
            remaining.remove(pos);
            go_on = self.record(&mut out, 0, first.items, progress);
        }
        self.fetch_remaining(account, league, &mut out, remaining, go_on, progress);
        Ok(out)
    }

    /// Continues a download that stopped early (after waiting for
    /// [`StashStop::retry_after`]). Does nothing when `fetch` is complete.
    pub fn fetch_more(&self, account: &str, league: &str, fetch: &mut StashFetch, progress: &mut dyn FnMut(&StashProgress) -> bool) {
        if let Some(stop) = fetch.stopped.take() {
            self.fetch_remaining(account, league, fetch, stop.remaining, true, progress);
        }
    }

    fn record(&self, out: &mut StashFetch, index: u32, items: Vec<StashItem>, progress: &mut dyn FnMut(&StashProgress) -> bool) -> bool {
        out.fetched.push(index);
        let count = items.len();
        out.items.extend(items);
        match out.tabs.iter().find(|t| t.index == index) {
            Some(tab) => progress(&StashProgress { done: out.fetched.len(), total: out.tabs.len(), tab: tab.clone(), items: count }),
            None => true,
        }
    }

    fn fetch_remaining(
        &self,
        account: &str,
        league: &str,
        out: &mut StashFetch,
        remaining: Vec<u32>,
        mut go_on: bool,
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) {
        for (pos, index) in remaining.iter().copied().enumerate() {
            if !go_on {
                out.stopped = Some(StashStop { error: None, retry_after: None, remaining: remaining[pos..].to_vec() });
                return;
            }
            match self.tab_page(account, league, index, false) {
                Ok(page) => go_on = self.record(out, index, page.items, progress),
                Err(e) => {
                    out.stopped = Some(StashStop { retry_after: e.retry_after(), error: Some(e), remaining: remaining[pos..].to_vec() });
                    return;
                }
            }
        }
    }
}

/// A priced stash entry: one item, or identical items of one tab merged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValuedItem {
    /// Display name (unique name, or the type line).
    pub name: String,
    /// Base type.
    pub base_type: String,
    /// Icon URL or CDN path.
    pub icon: Option<String>,
    /// Number of units (stack sizes added up).
    pub count: u32,
    /// Price of one unit in Chaos Orbs.
    pub unit_chaos: f64,
    /// `count × unit_chaos`.
    pub total_chaos: f64,
    /// Tab the items are in.
    pub tab_index: u32,
    /// How much to trust the price.
    pub confidence: Confidence,
}

/// Result of [`value_items`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Valuation {
    /// Priced entries, most valuable first.
    pub items: Vec<ValuedItem>,
    /// Sum of all entries in Chaos Orbs.
    pub total_chaos: f64,
    /// Number of items without an index price (rare, magic and unidentified gear,
    /// maps, anything poe.ninja does not list). They count as zero.
    pub unvalued: usize,
}

impl Valuation {
    /// Total in Divine Orbs, when the rate is known.
    pub fn total_divine(&self, rates: &Rates) -> Option<f64> {
        rates.chaos_to_divine(self.total_chaos)
    }

    /// Value per tab; see [`tab_subtotals`].
    pub fn tab_subtotals(&self, tabs: &[StashTab]) -> Vec<(String, f64)> {
        tab_subtotals(&self.items, tabs)
    }
}

/// Unit price of an item, or `None` when the index cannot price it.
fn unit_price(item: &StashItem, prices: &PriceIndex) -> Option<(f64, Confidence, Option<String>)> {
    let entry = match item.frame_type {
        FRAME_UNIQUE | FRAME_RELIC => {
            if !item.identified || item.name.is_empty() {
                return None;
            }
            let hints = LookupHints { links: item.links.filter(|n| *n >= 5), ..Default::default() };
            let e = prices.lookup(&item.name, Some(&item.base_type), &hints)?;
            // The name must match: no falling back to a same-named base type.
            e.name.eq_ignore_ascii_case(&item.name).then_some(e)?
        }
        FRAME_GEM => {
            let hints = LookupHints {
                gem_level: Some(item.gem_level.unwrap_or(1)),
                gem_quality: Some(item.gem_quality.unwrap_or(0)),
                corrupted: Some(item.corrupted),
                ..Default::default()
            };
            let e = prices.lookup(&item.type_line, None, &hints)?;
            e.gem_level.is_some().then_some(e)?
        }
        FRAME_CURRENCY | FRAME_DIVINATION_CARD => prices.lookup(&item.type_line, None, &LookupHints::default())?,
        FRAME_NORMAL => {
            // Fragments, scarabs and the like are "normal" items; gear and maps are too,
            // so only exchange-traded goods are accepted here.
            let e = prices.lookup(&item.type_line, None, &LookupHints::default())?;
            e.trade_id.is_some().then_some(e)?
        }
        _ => return None,
    };
    let chaos = entry.value.chaos.filter(|c| c.is_finite() && *c >= 0.0)?;
    Some((chaos, entry.confidence, entry.icon.clone()))
}

/// Values stash items against a price index.
///
/// Currency, fragments, divination cards and other exchange goods are priced per unit
/// times stack size; identified uniques by name, base type and 5/6 links; gems by
/// level, quality and corruption (closest variant). Identical entries of one tab are
/// merged. Everything else is counted in [`Valuation::unvalued`].
pub fn value_items(items: &[StashItem], prices: &PriceIndex) -> Valuation {
    let mut merged: Vec<ValuedItem> = Vec::new();
    let mut slots: HashMap<(u32, String, String, u64), usize> = HashMap::new();
    let mut unvalued = 0;
    for item in items {
        let Some((unit_chaos, confidence, index_icon)) = unit_price(item, prices) else {
            unvalued += 1;
            continue;
        };
        let count = item.stack_size.unwrap_or(1).max(1);
        let name = item.display_name().to_string();
        let key = (item.tab_index, name.to_lowercase(), item.base_type.to_lowercase(), unit_chaos.to_bits());
        match slots.get(&key) {
            Some(i) => merged[*i].count = merged[*i].count.saturating_add(count),
            None => {
                slots.insert(key, merged.len());
                merged.push(ValuedItem {
                    name,
                    base_type: item.base_type.clone(),
                    icon: item.icon.clone().or(index_icon),
                    count,
                    unit_chaos,
                    total_chaos: 0.0,
                    tab_index: item.tab_index,
                    confidence,
                });
            }
        }
    }
    for v in &mut merged {
        v.total_chaos = v.unit_chaos * f64::from(v.count);
    }
    merged.sort_by(|a, b| b.total_chaos.total_cmp(&a.total_chaos).then_with(|| a.name.cmp(&b.name)).then(a.tab_index.cmp(&b.tab_index)));
    let total_chaos = merged.iter().map(|v| v.total_chaos).sum();
    Valuation { items: merged, total_chaos, unvalued }
}

/// Chaos value per tab as `(tab name, chaos)`, in tab order. Every tab in `tabs` is
/// listed (zero when empty); items in a tab missing from `tabs` are listed as `Tab N`.
pub fn tab_subtotals(items: &[ValuedItem], tabs: &[StashTab]) -> Vec<(String, f64)> {
    let mut sums: HashMap<u32, f64> = HashMap::new();
    for i in items {
        *sums.entry(i.tab_index).or_default() += i.total_chaos;
    }
    let mut rows: Vec<(u32, String, f64)> =
        tabs.iter().map(|t| (t.index, t.name.clone(), sums.remove(&t.index).unwrap_or(0.0))).collect();
    rows.extend(sums.into_iter().map(|(i, v)| (i, format!("Tab {}", i + 1), v)));
    rows.sort_by_key(|r| r.0);
    rows.into_iter().map(|(_, name, value)| (name, value)).collect()
}

/// One point of the stash value history the app persists.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StashSnapshot {
    /// When the snapshot was taken (Unix seconds).
    pub taken_at: u64,
    /// League.
    pub league: String,
    /// Total value in Chaos Orbs.
    pub total_chaos: f64,
    /// Total value in Divine Orbs, when the rate was known.
    pub total_divine: Option<f64>,
    /// Value per tab as `(tab name, chaos)`.
    pub tabs: Vec<(String, f64)>,
    /// The most valuable entries.
    pub top: Vec<ValuedItem>,
}

impl StashSnapshot {
    /// Snapshot of a valuation taken now, keeping the `top_n` most valuable entries.
    pub fn new(league: &str, valuation: &Valuation, tabs: &[StashTab], rates: &Rates, top_n: usize) -> Self {
        Self {
            taken_at: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            league: league.to_string(),
            total_chaos: valuation.total_chaos,
            total_divine: valuation.total_divine(rates),
            tabs: valuation.tab_subtotals(tabs),
            top: valuation.items.iter().take(top_n).cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::testing::MockTransport;
    use crate::ratelimit::FakeClock;
    use sextant_core::game::Game;

    // Hand-written from the documented response shape; not captured from a real account.
    const TAB0: &str = include_str!("../../../testdata/net/stash_poe1_tab0.json");
    const TAB1: &str = include_str!("../../../testdata/net/stash_poe1_tab1.json");
    const TAB2: &str = include_str!("../../../testdata/net/stash_poe1_tab2.json");
    const MY_ACCOUNT: &str = include_str!("../../../testdata/net/stash_my_account.html");
    const NINJA_CURRENCY: &str = include_str!("../../../testdata/net/ninja_poe1_exchange_currency.json");
    const NINJA_ARMOUR: &str = include_str!("../../../testdata/net/ninja_poe1_item_uniquearmour.json");
    const NINJA_GEMS: &str = include_str!("../../../testdata/net/ninja_poe1_item_skillgem.json");

    // Not a real session id.
    const SESSION: &str = "00112233445566778899aabbccddeeff";

    fn limiter(rules: &[RateRule], max_wait: u64) -> (Arc<RateLimiter>, Arc<FakeClock>) {
        let clock = Arc::new(FakeClock::default());
        let l = RateLimiter::with_clock(
            LimiterConfig { mode: LimitMode::Wait { max_wait: Duration::from_secs(max_wait) }, hit_margin: 0, time_margin: Duration::ZERO },
            clock.clone(),
        );
        if !rules.is_empty() {
            l.set_default_policy(STASH_ENDPOINT, "backend-item-request-limit", rules);
        }
        (Arc::new(l), clock)
    }

    fn client(mock: &Arc<MockTransport>, limiter: Arc<RateLimiter>) -> StashClient {
        StashClient::with_parts(&ClientConfig::default(), Secret::new(SESSION), mock.clone(), limiter).unwrap()
    }

    fn all_items() -> Vec<StashItem> {
        [TAB0, TAB1, TAB2].iter().enumerate().flat_map(|(i, json)| parse_stash_page(json, i as u32).unwrap().items).collect()
    }

    fn prices() -> PriceIndex {
        let mut idx = PriceIndex::new(Game::Poe1, "Standard");
        idx.add_exchange_overview("Currency", NINJA_CURRENCY).unwrap();
        idx.add_item_overview("UniqueArmour", NINJA_ARMOUR).unwrap();
        idx.add_item_overview("SkillGem", NINJA_GEMS).unwrap();
        idx
    }

    #[test]
    fn parses_tabs_and_items() {
        let page = parse_stash_page(TAB0, 0).unwrap();
        assert_eq!(page.num_tabs, 3);
        assert_eq!(page.tabs.len(), 3);
        assert_eq!(page.tabs[0].name, "$");
        assert_eq!(page.tabs[0].kind, "CurrencyStash");
        assert_eq!(page.tabs[0].colour, (255, 215, 0));
        assert_eq!(page.tabs[2], StashTab {
            index: 2,
            id: "e1d2c3b4a5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90".into(),
            name: "Gems & Uniques".into(),
            kind: "QuadStash".into(),
            colour: (99, 128, 0),
        });
        let chaos = &page.items[0];
        assert_eq!((chaos.type_line.as_str(), chaos.stack_size, chaos.frame_type), ("Chaos Orb", Some(1500), FRAME_CURRENCY));
        assert_eq!((chaos.x, chaos.y, chaos.w, chaos.h, chaos.tab_index), (3, 0, 1, 1, 0));
        assert!(chaos.icon.as_deref().unwrap().starts_with("https://web.poecdn.com/"));
        assert_eq!(chaos.ilvl, None);

        let page1 = parse_stash_page(TAB1, 1).unwrap();
        assert!(page1.tabs.is_empty());
        let tabula = page1.items.iter().find(|i| i.name == "Tabula Rasa").unwrap();
        assert_eq!((tabula.links, tabula.ilvl, tabula.identified, tabula.frame_type), (Some(6), Some(68), true, FRAME_UNIQUE));
        assert_eq!(tabula.base_type, "Simple Robe");
        assert_eq!(page1.items.iter().find(|i| i.name == "Dread Shell").unwrap().links, Some(4));
        assert_eq!(page1.items.iter().find(|i| i.name == "Kaom's Heart").unwrap().links, None);
        assert!(!page1.items.iter().find(|i| i.type_line == "Vaal Regalia").unwrap().identified);
    }

    #[test]
    fn parses_gems_maps_and_survives_junk() {
        let items = parse_stash_page(TAB2, 2).unwrap().items;
        // Two non-objects are skipped, the malformed object is kept with defaults.
        assert_eq!(items.len(), 5);
        let shav = &items[0];
        assert_eq!((shav.links, shav.corrupted), (Some(5), true));
        let det = items.iter().find(|i| i.type_line == "Determination").unwrap();
        assert_eq!((det.gem_level, det.gem_quality, det.corrupted, det.frame_type), (Some(20), Some(20), false, FRAME_GEM));
        let emp = items.iter().find(|i| i.type_line == "Empower Support").unwrap();
        assert_eq!((emp.gem_level, emp.gem_quality, emp.corrupted), (Some(3), None, true));
        assert_eq!(items.iter().find(|i| i.type_line == "Strand Map").unwrap().map_tier, Some(16));
        let junk = items.iter().find(|i| i.type_line == "Mystery Thing").unwrap();
        assert_eq!((junk.ilvl, junk.stack_size, junk.frame_type, junk.links, junk.x, junk.w), (None, None, 0, None, 0, 1));
        assert!(items.iter().all(|i| i.tab_index == 2));
    }

    #[test]
    fn error_bodies_are_api_errors() {
        assert!(matches!(parse_stash_page(r#"{"error":{"code":2,"message":"Invalid query"}}"#, 0), Err(NetError::Api { code: 2, .. })));
        assert!(matches!(parse_stash_page("false", 0), Err(NetError::Api { .. })));
        assert!(matches!(parse_stash_page("<html>", 0), Err(NetError::Decode(_))));
        assert_eq!(parse_stash_page("{}", 0).unwrap(), StashPage::default());
    }

    #[test]
    fn account_names() {
        assert_eq!(normalize_account_name(" Wanderer-4821 "), "Wanderer#4821");
        assert_eq!(normalize_account_name("Wanderer#4821"), "Wanderer#4821");
        assert_eq!(normalize_account_name("old-name"), "old-name");
        assert_eq!(normalize_account_name("a-b#0001"), "a-b#0001");
        assert_eq!(normalize_account_name("-1234"), "-1234");
        assert_eq!(parse_account_name(MY_ACCOUNT).as_deref(), Some("Wanderer#4821"));
        assert_eq!(parse_account_name(r#"<a href="/account/view-profile/%C3%89lan%230042">"#).as_deref(), Some("Élan#0042"));
        assert_eq!(parse_account_name(r#"<a href="/account/view-profile/">x</a><a href='/account/view-profile/Bob-0007'>"#).as_deref(), Some("Bob#0007"));
        assert_eq!(parse_account_name("<html>Log in</html>"), None);
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%2"), "%zz%2");
    }

    #[test]
    fn discovers_the_account_name() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        mock.push(200, &[], MY_ACCOUNT);
        assert_eq!(c.account_name().unwrap(), "Wanderer#4821");
        let sent = mock.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/my-account");
        mock.push(200, &[], "<html>nothing useful</html>");
        assert!(matches!(c.account_name(), Err(NetError::Decode(_))));
        mock.push(401, &[], "<html>Unauthorized</html>");
        assert!(matches!(c.account_name(), Err(NetError::SessionExpired)));
        mock.push(302, &[("Location", "https://www.pathofexile.com/login")], "");
        assert!(matches!(c.account_name(), Err(NetError::SessionExpired)));
    }

    #[test]
    fn requests_carry_the_cookie_to_the_official_host_only() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        mock.push(200, &[], TAB0);
        let page = c.tab_page("Wanderer-4821", "Hardcore Mirage", 0, true).unwrap();
        assert_eq!(page.items.len(), 4);
        let sent = mock.sent();
        assert_eq!(
            sent[0].url,
            "https://www.pathofexile.com/character-window/get-stash-items?accountName=Wanderer%234821&realm=pc&league=Hardcore%20Mirage&tabs=1&tabIndex=0"
        );
        assert!(sent[0].headers.contains(&("Cookie".to_string(), format!("POESESSID={SESSION}"))));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "User-Agent" && v == crate::http::DEFAULT_USER_AGENT));
        // Nothing prints the cookie.
        assert!(!format!("{:?}", sent[0]).contains(SESSION));
        assert!(!format!("{c:?}").contains(SESSION));

        assert!(matches!(c.tab_page("", "Standard", 0, true), Err(NetError::InvalidInput(_))));
        assert!(matches!(c.tab_page("a#0001", " ", 0, true), Err(NetError::InvalidInput(_))));
        assert_eq!(mock.sent().len(), 1);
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
            "http://127.0.0.1:8080",
            "",
        ] {
            let cfg = ClientConfig { base_url: bad.into(), ..Default::default() };
            let err = StashClient::with_parts(&cfg, Secret::new(SESSION), mock.clone(), limiter(&[], 5).0).unwrap_err();
            assert!(matches!(err, NetError::InvalidInput(_)), "{bad}");
            assert!(!err.to_string().contains(SESSION));
            assert!(StashClient::new(&cfg, Secret::new(SESSION)).is_err(), "{bad}");
        }
        let trailing = ClientConfig { base_url: "https://www.pathofexile.com/".into(), ..Default::default() };
        assert!(StashClient::with_parts(&trailing, Secret::new(SESSION), mock.clone(), limiter(&[], 5).0).is_ok());

        for bad in ["", "short", "00112233445566778899aabbccddeef\n", "00112233445566778899aabbccddeeff; x=y"] {
            let err = StashClient::with_parts(&ClientConfig::default(), Secret::new(bad), mock.clone(), limiter(&[], 5).0).unwrap_err();
            assert!(matches!(&err, NetError::InvalidInput(m) if !m.contains("x=y")), "{bad:?}");
        }
        assert!(mock.sent().is_empty());

        assert!(is_official_url("https://www.pathofexile.com/my-account"));
        assert!(is_official_url("https://www.pathofexile.com?x"));
        assert!(!is_official_url("https://www.pathofexile.com.evil.example/"));
        assert!(!is_official_url("https://user@www.pathofexile.com/"));
        assert!(!is_official_url("http://www.pathofexile.com/"));
    }

    #[test]
    fn refused_session_is_a_distinct_error_without_the_cookie() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        for status in [401, 403] {
            mock.push(status, &[], &format!("<html>Forbidden POESESSID={SESSION}</html>"));
            let err = c.tab_page("a#0001", "Standard", 0, true).unwrap_err();
            assert!(matches!(err, NetError::SessionExpired));
            assert!(err.to_string().contains("session expired or invalid"));
            assert!(!err.to_string().contains(SESSION) && !format!("{err:?}").contains(SESSION));
        }
        mock.push(500, &[], "oops");
        assert!(matches!(c.tab_page("a#0001", "Standard", 0, true), Err(NetError::Http { status: 500, .. })));
        mock.push_err(NetError::Offline("down".into()));
        assert!(c.tab_page("a#0001", "Standard", 0, true).unwrap_err().is_offline());
    }

    #[test]
    fn fetches_every_tab_in_order_with_progress() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        for body in [TAB0, TAB1, TAB2] {
            mock.push(200, &[], body);
        }
        let mut seen = Vec::new();
        let fetch = c
            .fetch_all("Wanderer#4821", "Standard", &mut |p| {
                seen.push((p.done, p.total, p.tab.name.clone(), p.items));
                true
            })
            .unwrap();
        assert!(fetch.is_complete());
        assert_eq!(fetch.fetched, vec![0, 1, 2]);
        assert_eq!(fetch.tabs.len(), 3);
        assert_eq!(fetch.items.len(), 4 + 7 + 5);
        assert_eq!(seen, vec![(1, 3, "$".to_string(), 4), (2, 3, "Dump".to_string(), 7), (3, 3, "Gems & Uniques".to_string(), 5)]);
        let urls: Vec<String> = mock.sent().iter().map(|r| r.url.rsplit_once("&tabs=").unwrap().1.to_string()).collect();
        assert_eq!(urls, vec!["1&tabIndex=0", "0&tabIndex=1", "0&tabIndex=2"]);
        assert_eq!(fetch.items.iter().filter(|i| i.tab_index == 1).count(), 7);
    }

    #[test]
    fn first_request_failure_is_an_error() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        mock.push(403, &[], "");
        assert!(matches!(c.fetch_all("a#0001", "Standard", &mut |_| true), Err(NetError::SessionExpired)));
    }

    #[test]
    fn stops_cleanly_at_the_local_rate_limit_and_resumes() {
        let mock = Arc::new(MockTransport::default());
        // Two requests per minute, and the limiter will not wait longer than 5 s.
        let (lim, clock) = limiter(&[RateRule::new("Ip", 2, 60, 120)], 5);
        let c = client(&mock, lim);
        for body in [TAB0, TAB1, TAB2] {
            mock.push(200, &[], body);
        }
        let mut fetch = c.fetch_all("a#0001", "Standard", &mut |_| true).unwrap();
        assert_eq!(fetch.fetched, vec![0, 1]);
        assert_eq!(fetch.items.len(), 11);
        let stop = fetch.stopped.clone().unwrap();
        assert_eq!(stop.remaining, vec![2]);
        assert_eq!(stop.retry_after, Some(Duration::from_secs(60)));
        assert!(matches!(stop.error, Some(NetError::RateLimited { local: true, .. })));
        // The third request was never sent.
        assert_eq!(mock.sent().len(), 2);

        clock.advance(Duration::from_secs(61));
        let mut calls = 0;
        c.fetch_more("a#0001", "Standard", &mut fetch, &mut |p| {
            calls += 1;
            assert_eq!((p.done, p.total), (3, 3));
            true
        });
        assert!(fetch.is_complete());
        assert_eq!((fetch.fetched.clone(), fetch.items.len(), calls), (vec![0, 1, 2], 16, 1));
        // Nothing left to do.
        c.fetch_more("a#0001", "Standard", &mut fetch, &mut |_| panic!("no more tabs"));
        assert_eq!(mock.sent().len(), 3);
    }

    #[test]
    fn short_waits_are_slept_through() {
        let mock = Arc::new(MockTransport::default());
        let (lim, clock) = limiter(&[RateRule::new("Ip", 1, 4, 60)], 5);
        let c = client(&mock, lim);
        for body in [TAB0, TAB1, TAB2] {
            mock.push(200, &[], body);
        }
        let fetch = c.fetch_all("a#0001", "Standard", &mut |_| true).unwrap();
        assert!(fetch.is_complete());
        // Two waits of 4 s on the fake clock.
        assert_eq!(crate::ratelimit::Clock::now(&*clock), Duration::from_secs(8));
    }

    #[test]
    fn a_429_stops_with_the_server_retry_time_and_learns_the_policy() {
        let mock = Arc::new(MockTransport::default());
        let (lim, _clock) = limiter(&[], 5);
        let c = client(&mock, lim.clone());
        let headers = [
            ("X-Rate-Limit-Policy", "backend-item-request-limit"),
            ("X-Rate-Limit-Rules", "Ip"),
            ("X-Rate-Limit-Ip", "30:60:120,90:1800:600"),
            ("X-Rate-Limit-Ip-State", "1:60:0,1:1800:0"),
        ];
        mock.push(200, &headers, TAB0);
        mock.push(
            429,
            &[
                ("X-Rate-Limit-Policy", "backend-item-request-limit"),
                ("X-Rate-Limit-Rules", "Ip"),
                ("X-Rate-Limit-Ip", "30:60:120,90:1800:600"),
                ("X-Rate-Limit-Ip-State", "31:60:120,31:1800:0"),
                ("Retry-After", "120"),
            ],
            r#"{"error":{"code":3,"message":"Rate limit exceeded"}}"#,
        );
        let fetch = c.fetch_all("a#0001", "Standard", &mut |_| true).unwrap();
        assert_eq!(fetch.fetched, vec![0]);
        let stop = fetch.stopped.unwrap();
        assert_eq!(stop.remaining, vec![1, 2]);
        assert_eq!(stop.retry_after, Some(Duration::from_secs(120)));
        assert!(matches!(stop.error, Some(NetError::RateLimited { local: false, .. })));
        assert_eq!(mock.sent().len(), 2);
        // The limiter now blocks locally: a further call is refused without a request.
        assert!(matches!(c.tab_page("a#0001", "Standard", 1, false), Err(NetError::RateLimited { local: true, .. })));
        assert_eq!(mock.sent().len(), 2);
        assert!(lim.snapshot().iter().any(|p| p.policy == "backend-item-request-limit" && p.blocked_for.is_some()));
    }

    #[test]
    fn the_callback_can_cancel_and_other_errors_keep_partial_results() {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        mock.push(200, &[], TAB0);
        let fetch = c.fetch_all("a#0001", "Standard", &mut |_| false).unwrap();
        let stop = fetch.stopped.unwrap();
        assert!(stop.error.is_none() && stop.retry_after.is_none());
        assert_eq!(stop.remaining, vec![1, 2]);
        assert_eq!(mock.sent().len(), 1);

        mock.push(200, &[], TAB0);
        mock.push(200, &[], TAB1);
        mock.push_err(NetError::Offline("down".into()));
        let fetch = c.fetch_all("a#0001", "Standard", &mut |_| true).unwrap();
        assert_eq!(fetch.items.len(), 11);
        let stop = fetch.stopped.unwrap();
        assert!(stop.error.unwrap().is_offline());
        assert_eq!((stop.retry_after, stop.remaining), (None, vec![2]));
    }

    #[test]
    fn default_limiter_waits_and_knows_the_stash_policy() {
        let l = stash_limiter();
        assert!(matches!(l.config().mode, LimitMode::Wait { .. }));
        assert!(l.snapshot().iter().any(|p| p.policy == "backend-item-request-limit" && p.windows.len() == 3));
        assert!(Arc::ptr_eq(&l, &stash_limiter()));
    }

    #[test]
    fn values_a_stash() {
        let prices = prices();
        let v = value_items(&all_items(), &prices);
        let find = |name: &str| v.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("{name} not valued"));

        // Stack size multiplies.
        let divine = find("Divine Orb");
        assert_eq!((divine.count, divine.unit_chaos, divine.tab_index), (3, 838.2, 0));
        assert!((divine.total_chaos - 2514.6).abs() < 1e-9);
        // The same currency in two tabs stays separate; two stacks in one tab merge.
        let chaos: Vec<&ValuedItem> = v.items.iter().filter(|i| i.name == "Chaos Orb").collect();
        assert_eq!(chaos.iter().map(|i| (i.tab_index, i.count, i.total_chaos)).collect::<Vec<_>>(), vec![(0, 1500, 1500.0), (1, 15, 15.0)]);
        assert!((find("Orb of Alteration").total_chaos - 40.0 * 0.1524).abs() < 1e-9);
        // Links pick the unique's variant.
        assert_eq!(find("Tabula Rasa").unit_chaos, 3.0);
        assert_eq!(find("Shavronne's Wrappings").unit_chaos, 40.0);
        assert_eq!((find("Kaom's Heart").unit_chaos, find("Kaom's Heart").base_type.as_str()), (64.5, "Glorious Plate"));
        // Gem level, quality and corruption pick the gem's variant.
        assert_eq!(find("Determination").unit_chaos, 229.0);
        assert_eq!(find("Empower Support").unit_chaos, 30.0);
        assert_eq!(find("Divine Orb").confidence, Confidence::High);
        assert!(find("Tabula Rasa").icon.is_some());

        // Scroll of Wisdom (not in this index), rare, magic, unidentified unique, map, junk.
        assert_eq!(v.unvalued, 6);
        assert_eq!(v.items.len(), 9);
        assert!(v.items.windows(2).all(|w| w[0].total_chaos >= w[1].total_chaos));
        assert_eq!(v.items[0].name, "Divine Orb");
        let expected = 1500.0 + 2514.6 + 40.0 * 0.1524 + 15.0 + 3.0 + 64.5 + 40.0 + 229.0 + 30.0;
        assert!((v.total_chaos - expected).abs() < 1e-6);
        assert!((v.total_divine(&prices.rates).unwrap() - expected * 0.001193).abs() < 1e-6);
    }

    #[test]
    fn six_links_and_gem_variants_change_the_price() {
        let prices = prices();
        let mut shav = all_items().into_iter().find(|i| i.name == "Shavronne's Wrappings").unwrap();
        shav.links = Some(6);
        assert_eq!(value_items(&[shav.clone()], &prices).items[0].unit_chaos, 499.7);
        shav.links = Some(3);
        assert_eq!(value_items(&[shav.clone()], &prices).items[0].unit_chaos, 40.0);
        shav.identified = false;
        assert_eq!(value_items(&[shav], &prices).unvalued, 1);

        let mut det = all_items().into_iter().find(|i| i.type_line == "Determination").unwrap();
        det.corrupted = true;
        assert_eq!(value_items(&[det.clone()], &prices).items[0].unit_chaos, 52.0);
        det.gem_level = Some(21);
        assert_eq!(value_items(&[det], &prices).items[0].unit_chaos, 4191.0);

        // A rare named like a currency, or a unique whose name is unknown, is not priced.
        let fake = StashItem { name: "Chaos Orb".into(), type_line: "Simple Robe".into(), base_type: "Simple Robe".into(), frame_type: FRAME_RARE, identified: true, ..Default::default() };
        let unknown = StashItem { name: "Nobody's Robe".into(), type_line: "Tabula Rasa".into(), base_type: "Simple Robe".into(), frame_type: FRAME_UNIQUE, identified: true, ..Default::default() };
        let v = value_items(&[fake, unknown], &prices);
        assert_eq!((v.items.len(), v.unvalued, v.total_chaos), (0, 2, 0.0));
        assert_eq!(value_items(&[], &prices), Valuation::default());
    }

    #[test]
    fn subtotals_per_tab_and_snapshot_round_trip() {
        let prices = prices();
        let tabs = parse_stash_page(TAB0, 0).unwrap().tabs;
        let v = value_items(&all_items(), &prices);
        let sub = v.tab_subtotals(&tabs);
        assert_eq!(sub.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["$", "Dump", "Gems & Uniques"]);
        assert!((sub[0].1 - (1500.0 + 2514.6 + 40.0 * 0.1524)).abs() < 1e-6);
        assert!((sub[1].1 - 82.5).abs() < 1e-9);
        assert!((sub[2].1 - 299.0).abs() < 1e-9);
        assert!((sub.iter().map(|(_, c)| c).sum::<f64>() - v.total_chaos).abs() < 1e-6);
        // Unknown tabs are still listed; empty tabs show zero.
        let partial = tab_subtotals(&v.items, &tabs[..1]);
        assert_eq!(partial.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), vec!["$", "Tab 2", "Tab 3"]);
        assert_eq!(tab_subtotals(&[], &tabs), vec![("$".to_string(), 0.0), ("Dump".to_string(), 0.0), ("Gems & Uniques".to_string(), 0.0)]);

        let snap = StashSnapshot::new("Standard", &v, &tabs, &prices.rates, 3);
        assert!(snap.taken_at > 1_700_000_000);
        assert_eq!(snap.top.len(), 3);
        assert_eq!(snap.top[0].name, "Divine Orb");
        assert_eq!(snap.tabs.len(), 3);
        assert!(snap.total_divine.is_some());
        let json = serde_json::to_string(&snap).unwrap();
        // serde_json may be off by one ulp when reading floats back, so compare with a tolerance.
        let back: StashSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!((back.taken_at, back.league.as_str(), back.top.len()), (snap.taken_at, "Standard", 3));
        assert_eq!((back.top[0].name.as_str(), back.top[0].count, back.top[0].confidence), ("Divine Orb", 3, Confidence::High));
        assert!((back.total_chaos - snap.total_chaos).abs() < 1e-6 && (back.total_divine.unwrap() - snap.total_divine.unwrap()).abs() < 1e-6);
        assert!(back.tabs.iter().zip(&snap.tabs).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 1e-6));
        // No rates: the divine total is simply absent.
        assert_eq!(StashSnapshot::new("Standard", &v, &tabs, &Rates::default(), 1).total_divine, None);
    }
}
