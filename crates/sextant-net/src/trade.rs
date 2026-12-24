//! Client for the official trade API of Path of Exile 1 and 2.
//!
//! All calls are blocking and meant to run on a worker thread. Every request goes
//! through a shared [`RateLimiter`]; a 429 is never retried automatically.

use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, HttpResponse, Transport, UreqTransport, url_encode};
use crate::live::LiveTarget;
use crate::ratelimit::RateLimiter;
use crate::secrets::{Secret, valid_poesessid};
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
    /// Optional `POESESSID` cookie value. Needed for [`TradeClient::whisper`],
    /// [`TradeClient::travel_to_hideout`], for whisper/hideout tokens in listings and
    /// for private leagues. Never logged; [`TradeClient`] moves it into a [`Secret`]
    /// and only sends it to the official site. Prefer [`TradeClient::set_session`].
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
    /// Every filter group the search form offers (`sextant_core::FilterSchema::from_json` reads it).
    Filters,
}

impl DataKind {
    /// Path segment and cache-key suffix.
    pub fn as_str(self) -> &'static str {
        match self {
            DataKind::Leagues => "leagues",
            DataKind::Stats => "stats",
            DataKind::Items => "items",
            DataKind::Static => "static",
            DataKind::Filters => "filters",
        }
    }

    /// Whether `body` is this document and lists anything. The site, or a proxy or sign-in
    /// page on the way, can answer 200 with something else (a maintenance page, an error, an
    /// empty list), which must never replace a copy that works.
    pub fn check(self, body: &str) -> Result<(), NetError> {
        #[derive(Deserialize)]
        struct Document {
            result: Vec<Group>,
        }
        #[derive(Deserialize)]
        struct Group {
            id: Option<serde::de::IgnoredAny>,
            entries: Option<Vec<Entry>>,
            filters: Option<Vec<Entry>>,
        }
        #[derive(Deserialize)]
        struct Entry {
            id: Option<serde::de::IgnoredAny>,
            #[serde(rename = "type")]
            base_type: Option<serde::de::IgnoredAny>,
        }
        let groups = serde_json::from_str::<Document>(body).map_err(|e| NetError::Decode(format!("the trade site's {} list: {e}", self.as_str())))?.result;
        let found = match self {
            DataKind::Leagues => groups.iter().any(|g| g.id.is_some()),
            DataKind::Stats | DataKind::Static => groups.iter().flat_map(|g| g.entries.iter().flatten()).any(|e| e.id.is_some()),
            DataKind::Items => groups.iter().flat_map(|g| g.entries.iter().flatten()).any(|e| e.base_type.is_some()),
            DataKind::Filters => groups.iter().flat_map(|g| g.filters.iter().flatten()).any(|e| e.id.is_some()),
        };
        if found { Ok(()) } else { Err(NetError::Decode(format!("the trade site's {} list is empty", self.as_str()))) }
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

impl League {
    /// Whether this is a private league (`Name (PL12345)`). poe.ninja has no prices for
    /// those, and the trade API only lists them for a logged-in member.
    pub fn is_private(&self) -> bool {
        is_private_league(&self.id)
    }

    /// Whether the league is one of the permanent ones (Standard, Hardcore and their
    /// Ruthless / SSF variants) rather than a challenge league or event.
    pub fn is_permanent(&self) -> bool {
        is_permanent_league(&self.id)
    }

    /// Whether the name marks a hardcore, Ruthless or solo-self-found variant.
    pub fn is_variant(&self) -> bool {
        is_variant_league(&self.id)
    }
}

/// Whether a league name has the private-league suffix `(PL<digits>)`.
pub fn is_private_league(name: &str) -> bool {
    name.trim_end()
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once("(PL"))
        .is_some_and(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a league name is one of the permanent leagues of either game.
pub fn is_permanent_league(name: &str) -> bool {
    const BASES: [&str; 2] = ["Standard", "Hardcore"];
    let stripped = name
        .split_whitespace()
        .filter(|w| !matches!(*w, "SSF" | "Ruthless" | "Solo" | "Self-Found" | "HC" | "R"))
        .collect::<Vec<_>>()
        .join(" ");
    stripped.is_empty() || BASES.contains(&stripped.as_str())
}

/// Whether a league name marks a hardcore, Ruthless or SSF variant (`Hardcore X`, `HC X`, `Ruthless X`, `SSF X`, `SSF R X`).
pub fn is_variant_league(name: &str) -> bool {
    name.split_whitespace().any(|w| matches!(w, "Hardcore" | "HC" | "Ruthless" | "SSF" | "R" | "Solo" | "Self-Found"))
}

/// The league a fresh install should use: the current softcore trade challenge league.
///
/// `leagues` is the trade API's `/data/leagues` list ([`TradeClient::leagues`]), which
/// puts the challenge league first. The first league of `realm` (`None` = any; PoE1 PC
/// is `pc`, PoE2 is `poe2`) that is neither permanent, a hardcore/Ruthless/SSF variant
/// nor private is chosen; when there is none (between leagues) the answer is `Standard`
/// if listed, else the first league of the realm.
pub fn pick_challenge_league<'a>(leagues: &'a [League], realm: Option<&str>) -> Option<&'a League> {
    let in_realm = |l: &&League| realm.is_none_or(|r| l.realm.as_deref().is_none_or(|lr| lr == r));
    let mut candidates = leagues.iter().filter(in_realm);
    candidates
        .clone()
        .find(|l| !l.is_permanent() && !l.is_variant() && !l.is_private())
        .or_else(|| candidates.clone().find(|l| l.id == "Standard"))
        .or_else(|| candidates.next())
}

/// One league of the public `GET /api/leagues` list (Path of Exile 1 only: the endpoint
/// ignores `realm=poe2` and answers the PoE1 PC leagues; checked December 2026).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeagueInfo {
    /// League id (the name used everywhere else).
    pub id: String,
    /// Realm.
    #[serde(default)]
    pub realm: Option<String>,
    /// Ladder URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Start time (RFC 3339).
    #[serde(default, rename = "startAt")]
    pub start_at: Option<String>,
    /// End time (RFC 3339); `None` for permanent leagues and while the end is not announced.
    #[serde(default, rename = "endAt")]
    pub end_at: Option<String>,
    /// Description shown on the site.
    #[serde(default)]
    pub description: Option<String>,
    /// Id of the league family (`Standard`, `Coven`).
    #[serde(default)]
    pub category: Option<String>,
    /// `true` for the leagues of the current challenge league family.
    #[serde(default)]
    pub current: bool,
    /// Rule ids (`Hardcore`, `NoParties` = SSF, `HardMode` = Ruthless).
    #[serde(default)]
    pub rules: Vec<String>,
    /// Whether the league is a timed event.
    #[serde(default)]
    pub event: bool,
}

impl LeagueInfo {
    /// Whether trading with other players is possible (not solo self-found).
    pub fn is_trade(&self) -> bool {
        !self.rules.iter().any(|r| r == "NoParties")
    }
}

/// Parses the body of `GET /api/leagues`. Unknown fields are ignored.
pub fn parse_league_list(json: &str) -> Result<Vec<LeagueInfo>, NetError> {
    let v: Value = serde_json::from_str(json)?;
    let arr = v.as_array().ok_or_else(|| NetError::Decode("leagues: expected a list".into()))?;
    Ok(arr
        .iter()
        .filter_map(|l| {
            Some(LeagueInfo {
                id: l.get("id")?.as_str()?.to_string(),
                realm: str_of(l, "realm"),
                url: str_of(l, "url"),
                start_at: str_of(l, "startAt"),
                end_at: str_of(l, "endAt"),
                description: str_of(l, "description"),
                category: l.get("category").and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_string),
                current: l.get("category").and_then(|c| c.get("current")).and_then(Value::as_bool).unwrap_or(false),
                rules: l.get("rules").and_then(Value::as_array).map(|r| r.iter().filter_map(|x| str_of(x, "id")).collect()).unwrap_or_default(),
                event: bool_of(l, "event") || bool_of(l, "timedEvent"),
            })
        })
        .collect())
}

/// The current softcore trade challenge league of a `GET /api/leagues` list: the league
/// flagged `current` with no rules at all. `None` between leagues.
pub fn current_challenge_league(leagues: &[LeagueInfo]) -> Option<&LeagueInfo> {
    leagues.iter().find(|l| l.current && l.rules.is_empty())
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
    /// `true` when the server relaxed the query: the listings do not all match what
    /// was asked (the trade site shows "inexact results"). Surface this next to any
    /// price derived from the result.
    #[serde(default)]
    pub inexact: bool,
    /// Query complexity as computed by the server.
    #[serde(default)]
    pub complexity: Option<u64>,
}

impl SearchResult {
    /// The ids of one page: `count` ids starting at `offset` (fewer at the end).
    /// The server returns at most 100 ids per search; [`SearchResult::total`] may be larger.
    pub fn page(&self, offset: usize, count: usize) -> &[String] {
        let start = offset.min(self.result.len());
        &self.result[start..(start + count).min(self.result.len())]
    }

    /// How many of the returned ids lie beyond `shown`.
    pub fn remaining_after(&self, shown: usize) -> usize {
        self.result.len().saturating_sub(shown)
    }

    /// Matches on the server that this search did not return ids for (the API caps a search at 100).
    pub fn not_returned(&self) -> u64 {
        self.total.saturating_sub(self.result.len() as u64)
    }
}

/// Result of [`TradeClient::fetch_many`].
#[derive(Clone, Debug, Default)]
pub struct FetchMany {
    /// Listings fetched, in the order of the ids.
    pub listings: Vec<Listing>,
    /// Ids that were not fetched because a batch failed (rate limit, network).
    pub remaining: Vec<String>,
    /// The error that stopped the fetch early, if any. Listings fetched before it are kept.
    pub error: Option<NetError>,
}

impl FetchMany {
    /// Whether every requested id was fetched.
    pub fn is_complete(&self) -> bool {
        self.error.is_none() && self.remaining.is_empty()
    }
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

/// One line of an item's `properties`, `requirements`, `additionalProperties`,
/// `notableProperties`, `nextLevelRequirements` or `grantedSkills` array.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemProperty {
    /// Label (`Quality`, `Physical Damage`, `Weapon Range: {0} metres`), markup removed.
    pub name: String,
    /// Values with their display style (`0` plain, `1` augmented/blue, `4`–`6` elemental colours, …).
    pub values: Vec<(String, i64)>,
    /// How the site lays the line out (`0` "name: values", `1` "values name", `2` progress bar, `3` template).
    pub display_mode: Option<u32>,
    /// Numeric property type (`6` quality, `9` physical damage, `13` attacks per second, `62` required level, …).
    pub kind: Option<u32>,
    /// Progress for experience-style properties (0–1).
    pub progress: Option<f64>,
    /// Suffix some requirement lines carry (`(gem)`).
    pub suffix: Option<String>,
}

impl ItemProperty {
    /// First value, when there is one.
    pub fn value(&self) -> Option<&str> {
        self.values.first().map(|v| v.0.as_str())
    }

    /// Whether any value is shown as augmented (modified by quality or mods).
    pub fn augmented(&self) -> bool {
        self.values.iter().any(|v| v.1 == 1)
    }

    /// First number in the first value (`"+20%"` → 20, `"368-680"` → 368, `"1.51"` → 1.51).
    pub fn number(&self) -> Option<f64> {
        first_number(self.value()?)
    }

    /// The line as the trade site prints it (`Quality: +20%`, `Weapon Range: 1.3 metres`, `Warstaff`).
    pub fn display(&self) -> String {
        let joined = || self.values.iter().map(|v| v.0.as_str()).collect::<Vec<_>>().join(", ");
        if self.name.contains("{0}") || self.display_mode == Some(3) {
            let mut out = self.name.clone();
            for (i, v) in self.values.iter().enumerate() {
                out = out.replace(&format!("{{{i}}}"), &v.0);
            }
            return out;
        }
        if self.values.is_empty() {
            return self.name.clone();
        }
        if self.name.is_empty() {
            return joined();
        }
        match self.display_mode {
            Some(1) => format!("{} {}", joined(), self.name),
            _ => format!("{}: {}", self.name, joined()),
        }
    }
}

fn first_number(s: &str) -> Option<f64> {
    let start = s.find(|c: char| c.is_ascii_digit())?;
    let negative = s[..start].ends_with('-');
    let digits: String = s[start..].chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',').filter(|c| *c != ',').collect();
    let n: f64 = digits.trim_end_matches('.').parse().ok()?;
    Some(if negative { -n } else { n })
}

/// One socket of an item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemSocket {
    /// Link group; sockets sharing a group are linked.
    pub group: u32,
    /// PoE1 attribute letter (`S`, `D`, `I`, `G` white, `A` abyss, `DV` delve).
    pub attr: Option<String>,
    /// PoE1 colour letter (`R`, `G`, `B`, `W`, `A`, `DV`).
    pub colour: Option<String>,
    /// PoE2 socket type (`rune`, `gem`, `jewel`).
    pub kind: Option<String>,
    /// PoE2: what sits in the socket (`rune`, `soulcore`, `jewel`, a talisman kind, …).
    pub item: Option<String>,
}

/// Which mod array a line came from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModKind {
    /// `implicitMods`.
    Implicit,
    /// `explicitMods`.
    Explicit,
    /// `craftedMods` (bench crafts).
    Crafted,
    /// `fracturedMods`.
    Fractured,
    /// `enchantMods` (labyrinth enchants, cluster jewel enchants, anoints).
    Enchant,
    /// `runeMods` (PoE2 socketed augments).
    Rune,
    /// `veiledMods`.
    Veiled,
    /// `desecratedMods` (PoE2).
    Desecrated,
    /// `scourgeMods`.
    Scourge,
    /// `crucibleMods`.
    Crucible,
    /// `mutatedMods` (Foulborn uniques).
    Mutated,
    /// `pseudoMods`.
    Pseudo,
    /// `utilityMods` (flask buffs).
    Utility,
    /// `cosmeticMods`.
    Cosmetic,
    /// `sanctumMods` (relics).
    Sanctum,
    /// `bondedMods` (PoE2 rune bond bonuses).
    Bonded,
    /// Any other `…Mods` array; the string is the key without its `Mods` suffix.
    Other(String),
}

impl ModKind {
    /// Kind for an item key such as `explicitMods`.
    pub fn from_key(key: &str) -> Option<ModKind> {
        let stem = key.strip_suffix("Mods")?;
        Some(Self::from_stem(stem))
    }

    fn from_stem(stem: &str) -> ModKind {
        match stem {
            "implicit" => ModKind::Implicit,
            "explicit" => ModKind::Explicit,
            "crafted" => ModKind::Crafted,
            "fractured" => ModKind::Fractured,
            "enchant" => ModKind::Enchant,
            "rune" => ModKind::Rune,
            "veiled" => ModKind::Veiled,
            "desecrated" => ModKind::Desecrated,
            "scourge" => ModKind::Scourge,
            "crucible" => ModKind::Crucible,
            "mutated" => ModKind::Mutated,
            "pseudo" => ModKind::Pseudo,
            "utility" => ModKind::Utility,
            "cosmetic" => ModKind::Cosmetic,
            "sanctum" => ModKind::Sanctum,
            "bonded" => ModKind::Bonded,
            other => ModKind::Other(other.to_string()),
        }
    }

    /// Short lower-case label (`explicit`, `crafted`, …), the same word the trade API uses as stat-id prefix.
    pub fn label(&self) -> &str {
        match self {
            ModKind::Implicit => "implicit",
            ModKind::Explicit => "explicit",
            ModKind::Crafted => "crafted",
            ModKind::Fractured => "fractured",
            ModKind::Enchant => "enchant",
            ModKind::Rune => "rune",
            ModKind::Veiled => "veiled",
            ModKind::Desecrated => "desecrated",
            ModKind::Scourge => "scourge",
            ModKind::Crucible => "crucible",
            ModKind::Mutated => "mutated",
            ModKind::Pseudo => "pseudo",
            ModKind::Utility => "utility",
            ModKind::Cosmetic => "cosmetic",
            ModKind::Sanctum => "sanctum",
            ModKind::Bonded => "bonded",
            ModKind::Other(s) => s,
        }
    }
}

/// Roll range of one stat of a mod tier.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModMagnitude {
    /// Trade stat id the range belongs to (`explicit.stat_1509134228`), when the API names it.
    pub stat_id: Option<String>,
    /// Lowest roll of the tier.
    pub min: Option<f64>,
    /// Highest roll of the tier.
    pub max: Option<f64>,
}

/// One affix behind a mod line: its name, tier and roll ranges.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModTier {
    /// Affix name (`Tyrannical`, `of the Maelstrom`).
    pub name: String,
    /// Tier label as the site shows it (`P1` prefix tier 1, `S3` suffix tier 3, `R2` rank 2, empty for implicits).
    pub tier: String,
    /// Required item level of the tier.
    pub level: Option<u32>,
    /// Roll ranges, one per number in the mod text.
    pub magnitudes: Vec<ModMagnitude>,
}

impl ModTier {
    /// `Some(true)` for a prefix, `Some(false)` for a suffix, `None` when the tier label does not say.
    pub fn is_prefix(&self) -> Option<bool> {
        match self.tier.chars().next() {
            Some('P') => Some(true),
            Some('S') => Some(false),
            _ => None,
        }
    }

    /// Tier number (`P2` → 2).
    pub fn tier_number(&self) -> Option<u32> {
        self.tier.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()
    }
}

/// One mod line of a listed item with everything the API says about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListedMod {
    /// Which kind of mod this is. A fractured or crafted line delivered inside
    /// `explicitMods` (flagged by the API) is reported as [`ModKind::Fractured`] / [`ModKind::Crafted`].
    pub kind: ModKind,
    /// Text with PoE2 markup removed.
    pub text: String,
    /// Trade stat id (`explicit.stat_3299347043`), when known.
    pub stat_id: Option<String>,
    /// Affixes that produce the line (a hybrid line can have two).
    pub tiers: Vec<ModTier>,
}

/// The `extended` block of a listed item: derived numbers the trade site computes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemExtended {
    /// Item category (`armour`, `weapon`, `jewel`, …), on older API versions.
    pub category: Option<String>,
    /// Sub-categories (`chest`, `staff`, …), on older API versions.
    pub subcategories: Vec<String>,
    /// Number of prefixes, when reported.
    pub prefixes: Option<u32>,
    /// Number of suffixes, when reported.
    pub suffixes: Option<u32>,
    /// How good the base defence roll is (0–100).
    pub base_defence_percentile: Option<u32>,
    /// Total damage per second (weapons).
    pub dps: Option<f64>,
    /// Physical damage per second.
    pub pdps: Option<f64>,
    /// Elemental damage per second.
    pub edps: Option<f64>,
    /// Armour at 20% quality.
    pub ar: Option<f64>,
    /// Evasion at 20% quality.
    pub ev: Option<f64>,
    /// Energy shield at 20% quality.
    pub es: Option<f64>,
    /// Ward.
    pub ward: Option<f64>,
    /// Block chance.
    pub block: Option<f64>,
    /// Names of the numbers above that are augmented (`dps`, `pdps`, `ar`, …).
    pub augmented: Vec<String>,
    /// The item's in-game Ctrl+C text (PoE1 listings carry it base64-encoded; decoded here).
    pub text: Option<String>,
    /// Anything else in the block, verbatim.
    pub other: std::collections::BTreeMap<String, Value>,
}

/// Boolean markers of a listed item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFlags {
    /// Has fractured mods.
    pub fractured: bool,
    /// Synthesised item.
    pub synthesised: bool,
    /// Mirrored.
    pub duplicated: bool,
    /// Split.
    pub split: bool,
    /// Replica unique.
    pub replica: bool,
    /// Relic / foil unique (`isRelic`, or frame type 9/10).
    pub relic: bool,
    /// Has a veiled mod.
    pub veiled: bool,
    /// Searing Exarch implicit present.
    pub searing: bool,
    /// Eater of Worlds implicit present.
    pub tangled: bool,
    /// Cannot be modified.
    pub unmodifiable: bool,
    /// Corrupted twice (PoE2).
    pub double_corrupted: bool,
    /// Sanctified (PoE2).
    pub sanctified: bool,
    /// Desecrated (PoE2).
    pub desecrated: bool,
    /// Support gem.
    pub support: bool,
    /// Abyss jewel.
    pub abyss_jewel: bool,
    /// Delve item (fossil-crafted marker).
    pub delve: bool,
    /// Ruthless-mode item.
    pub ruthless: bool,
    /// Memory item.
    pub memory_item: bool,
    /// Bound to the character.
    pub locked_to_character: bool,
    /// Bound to the account.
    pub locked_to_account: bool,
}

/// The item part of a listing: everything the trade API's item object carries.
///
/// The same object shape is used by the stash and merchant-history endpoints, so
/// [`parse_listed_item`] is shared with them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListedItem {
    /// Item id (changes when the item is modified).
    pub id: String,
    /// Realm of the item (`pc`, `poe2`, …), when sent.
    pub realm: Option<String>,
    /// League the item is in.
    pub league: Option<String>,
    /// `verified` marker of the API.
    pub verified: bool,
    /// Rare/unique name (empty for normal/magic items).
    pub name: String,
    /// Type line.
    pub type_line: String,
    /// Base type.
    pub base_type: String,
    /// Rarity (`Normal`, `Magic`, `Rare`, `Unique`, …).
    pub rarity: Option<String>,
    /// Raw frame type (0 normal, 1 magic, 2 rare, 3 unique, 4 gem, 5 currency, 6 divination card, 9 relic, 10 foil relic).
    pub frame_type: Option<u32>,
    /// Item level.
    pub ilvl: Option<u32>,
    /// Icon URL.
    pub icon: Option<String>,
    /// Width in inventory cells.
    pub w: u32,
    /// Height in inventory cells.
    pub h: u32,
    /// Corrupted flag.
    pub corrupted: bool,
    /// Identified flag.
    pub identified: bool,
    /// Further boolean markers.
    pub flags: ItemFlags,
    /// Influences present (`shaper`, `elder`, `crusader`, `redeemer`, `hunter`, `warlord`).
    pub influences: Vec<String>,
    /// Stack size for stackables.
    pub stack_size: Option<u32>,
    /// Largest possible stack.
    pub max_stack_size: Option<u32>,
    /// Seller's price note.
    pub note: Option<String>,
    /// Properties (quality, damage, defences, map tier, gem level, …).
    pub properties: Vec<ItemProperty>,
    /// Cluster-jewel notable lines and similar.
    pub notable_properties: Vec<ItemProperty>,
    /// Additional properties (gem experience).
    pub additional_properties: Vec<ItemProperty>,
    /// Requirements (level, attributes).
    pub requirements: Vec<ItemProperty>,
    /// Requirements of the next gem level.
    pub next_level_requirements: Vec<ItemProperty>,
    /// Skills the item grants (PoE2).
    pub granted_skills: Vec<ItemProperty>,
    /// Sockets.
    pub sockets: Vec<ItemSocket>,
    /// PoE2 skill-gem support sockets, as sent.
    pub gem_sockets: Vec<String>,
    /// Items socketed into this one (gems, runes, jewels).
    pub socketed_items: Vec<ListedItem>,
    /// Enchant mod lines.
    pub enchant_mods: Vec<String>,
    /// Implicit mod lines.
    pub implicit_mods: Vec<String>,
    /// Explicit mod lines, as delivered in `explicitMods` (newer API versions put
    /// fractured and crafted lines in there too; see [`ListedItem::mods`] for the split).
    pub explicit_mods: Vec<String>,
    /// Crafted mod lines.
    pub crafted_mods: Vec<String>,
    /// Fractured mod lines.
    pub fractured_mods: Vec<String>,
    /// Rune / socketed-augment mod lines (PoE2).
    pub rune_mods: Vec<String>,
    /// Every mod line of every `…Mods` array, in API order, with stat ids, tiers and roll ranges.
    pub mods: Vec<ListedMod>,
    /// Expedition logbook areas: `(area, faction, mods)`.
    pub logbook_areas: Vec<(String, String, Vec<String>)>,
    /// Inscribed Ultimatum mods: `(type, tier)`.
    pub ultimatum_mods: Vec<(String, u32)>,
    /// Derived numbers and the item text.
    pub extended: ItemExtended,
    /// Description text.
    pub descr_text: Option<String>,
    /// Secondary description (gems).
    pub sec_descr_text: Option<String>,
    /// Flavour text lines.
    pub flavour_text: Vec<String>,
    /// PoE2 tier of an unidentified item.
    pub unidentified_tier: Option<u32>,
    /// Talisman tier.
    pub talisman_tier: Option<u32>,
    /// Position in the container the item was read from (stash tab, inventory); listings do not have one.
    pub position: Option<(u32, u32)>,
    /// Container id for character items (`MainInventory`, `Weapon`, `BodyArmour`, `Stash1`, …).
    pub inventory_id: Option<String>,
    /// Every other key of the item object, verbatim, so nothing the API sends is lost
    /// (`hybrid`, `incubatedItem`, `scourged`, `crucible`, `artFilename`, …).
    pub extra: std::collections::BTreeMap<String, Value>,
}

impl ListedItem {
    /// `name typeLine` without a leading space when the name is empty.
    pub fn full_name(&self) -> String {
        if self.name.is_empty() { self.type_line.clone() } else { format!("{} {}", self.name, self.type_line) }
    }

    /// Property with this exact name.
    pub fn property(&self, name: &str) -> Option<&ItemProperty> {
        self.properties.iter().find(|p| p.name == name)
    }

    /// Quality in percent.
    pub fn quality(&self) -> Option<u32> {
        self.properties.iter().find(|p| p.kind == Some(6) || p.name == "Quality").and_then(ItemProperty::number).map(|n| n as u32)
    }

    /// Gem level, or the level of anything else with a `Level` property.
    pub fn level(&self) -> Option<u32> {
        self.properties.iter().find(|p| p.kind == Some(5) || p.name == "Level").and_then(ItemProperty::number).map(|n| n as u32)
    }

    /// Map / waystone tier.
    pub fn map_tier(&self) -> Option<u32> {
        self.properties
            .iter()
            .find(|p| p.kind == Some(1) || p.name == "Map Tier" || p.name.starts_with("Waystone Tier") || p.name.starts_with("Tier"))
            .and_then(ItemProperty::number)
            .map(|n| n as u32)
            .or_else(|| tier_in_name(&self.type_line))
    }

    /// Required character level.
    pub fn required_level(&self) -> Option<u32> {
        self.requirements.iter().find(|p| p.kind == Some(62) || p.name == "Level").and_then(ItemProperty::number).map(|n| n as u32)
    }

    /// Size of the largest group of linked sockets.
    pub fn links(&self) -> Option<u8> {
        let mut groups: std::collections::HashMap<u32, u8> = std::collections::HashMap::new();
        for s in &self.sockets {
            *groups.entry(s.group).or_default() += 1;
        }
        groups.into_values().max()
    }

    /// Sockets as the game prints them: `B-R-R R` (linked sockets joined by `-`).
    /// PoE2 sockets have no colour and print as `S`.
    pub fn socket_string(&self) -> String {
        let mut out = String::new();
        let mut last_group = None;
        for s in &self.sockets {
            if let Some(g) = last_group {
                out.push(if g == s.group { '-' } else { ' ' });
            }
            out.push_str(s.colour.as_deref().or(s.attr.as_deref()).unwrap_or("S"));
            last_group = Some(s.group);
        }
        out
    }

    /// Mod lines of one kind, in order.
    pub fn mod_lines(&self, kind: &ModKind) -> Vec<&str> {
        self.mods.iter().filter(|m| &m.kind == kind).map(|m| m.text.as_str()).collect()
    }

    /// Every mod line, in the order the game shows them (enchant, implicit, then the rest in API order).
    pub fn all_mod_lines(&self) -> Vec<&str> {
        let rank = |k: &ModKind| match k {
            ModKind::Enchant => 0,
            ModKind::Scourge => 1,
            ModKind::Implicit => 2,
            _ => 3,
        };
        let mut v: Vec<&ListedMod> = self.mods.iter().filter(|m| m.kind != ModKind::Pseudo).collect();
        v.sort_by_key(|m| rank(&m.kind));
        v.into_iter().map(|m| m.text.as_str()).collect()
    }

    /// Whether the item is a relic / foil unique.
    pub fn is_relic(&self) -> bool {
        self.flags.relic
    }
}

/// `N` from a name containing `(Tier N)`.
pub(crate) fn tier_in_name(name: &str) -> Option<u32> {
    let at = name.find("(Tier ")?;
    name[at + 6..].split(')').next()?.trim().parse().ok()
}

/// What can be done about a listing, best option first; see [`Listing::action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListingAction<'a> {
    /// Instant buyout with a session: [`TradeClient::travel_to_hideout`] with this token.
    TravelToHideout(&'a str),
    /// Seller is online and a session is present: [`TradeClient::whisper`] with this token.
    DirectWhisper(&'a str),
    /// Paste this whisper into game chat.
    CopyWhisper(&'a str),
    /// Nothing can be done from here: open the listing on the trade site
    /// ([`TradeClient::site_url`]). An instant-buyout listing fetched without a session ends up here.
    OpenOnSite,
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
    /// Token for [`TradeClient::travel_to_hideout`]; only present with a logged-in session.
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
    /// How the listing reached the index (`psapi`).
    #[serde(default)]
    pub method: Option<String>,
    /// Language of the seller's account (`en_US`, `ru_RU`, `ko_KR`, …); the whisper is written in it.
    #[serde(default)]
    pub account_language: Option<String>,
    /// Realm of the seller's account.
    #[serde(default)]
    pub account_realm: Option<String>,
    /// League the seller is currently playing in, when online.
    #[serde(default)]
    pub online_league: Option<String>,
    /// The site marks listings many people are trying to buy; travelling may need a confirmation.
    #[serde(default)]
    pub in_demand: bool,
    /// The listing is no longer available (sold or removed between search and fetch).
    #[serde(default)]
    pub gone: bool,
    /// The item.
    pub item: ListedItem,
}

impl Listing {
    /// Whether a direct-whisper token is available.
    pub fn has_whisper_token(&self) -> bool {
        self.whisper_token.is_some()
    }

    /// The best thing a user can do with this listing. Never empty: when there is
    /// neither a token nor a whisper the answer is [`ListingAction::OpenOnSite`].
    pub fn action(&self) -> ListingAction<'_> {
        if let Some(t) = self.hideout_token.as_deref() {
            return ListingAction::TravelToHideout(t);
        }
        if self.status != OnlineStatus::Offline
            && let Some(t) = self.whisper_token.as_deref()
        {
            return ListingAction::DirectWhisper(t);
        }
        match self.whisper.as_deref() {
            Some(w) => ListingAction::CopyWhisper(w),
            None => ListingAction::OpenOnSite,
        }
    }

    /// Unix time at which the hideout or whisper token stops working; see [`token_expiry`].
    pub fn token_expires_at(&self) -> Option<u64> {
        self.hideout_token.as_deref().or(self.whisper_token.as_deref()).and_then(token_expiry)
    }
}

/// Expiry time (Unix seconds) of a whisper or hideout token.
///
/// The tokens are JSON Web Tokens; their payload carries `exp`. A token that is not
/// a JWT, or has no `exp`, gives `None`. (Observed lifetime of a hideout token: 300 s.)
pub fn token_expiry(token: &str) -> Option<u64> {
    use base64::Engine;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()?.get("exp")?.as_u64()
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

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn u32_of(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

fn bool_of(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A number given as a JSON number or as a string (`"30"`).
fn loose_f64(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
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

fn parse_properties(item: &Value, key: &str) -> Vec<ItemProperty> {
    let Some(list) = item.get(key).and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter(|p| p.is_object())
        .map(|p| ItemProperty {
            name: p.get("name").and_then(Value::as_str).map(strip_markup).unwrap_or_default(),
            values: p
                .get("values")
                .and_then(Value::as_array)
                .map(|vals| {
                    vals.iter()
                        .filter_map(|pair| {
                            let text = match pair.get(0)? {
                                Value::String(s) => strip_markup(s),
                                other => other.to_string(),
                            };
                            Some((text, pair.get(1).and_then(Value::as_i64).unwrap_or(0)))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            display_mode: u32_of(p, "displayMode"),
            kind: u32_of(p, "type"),
            progress: p.get("progress").and_then(Value::as_f64),
            suffix: str_of(p, "suffix"),
        })
        .collect()
}

fn parse_sockets(item: &Value) -> Vec<ItemSocket> {
    let Some(list) = item.get("sockets").and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter(|s| s.is_object())
        .map(|s| ItemSocket {
            group: u32_of(s, "group").unwrap_or(0),
            attr: s.get("attr").and_then(Value::as_str).map(str::to_string),
            colour: str_of(s, "sColour"),
            kind: str_of(s, "type"),
            item: str_of(s, "item"),
        })
        .collect()
}

fn parse_tier(t: &Value) -> ModTier {
    ModTier {
        name: str_of(t, "name").unwrap_or_default(),
        tier: str_of(t, "tier").unwrap_or_default(),
        level: u32_of(t, "level"),
        magnitudes: t
            .get("magnitudes")
            .and_then(Value::as_array)
            .map(|m| {
                m.iter()
                    .map(|g| ModMagnitude {
                        stat_id: str_of(g, "hash"),
                        min: g.get("min").and_then(loose_f64),
                        max: g.get("max").and_then(loose_f64),
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// `stat.explicit.stat_123` → `explicit.stat_123` (the id the stats document and query filters use).
fn trade_stat_id(hash: &str) -> String {
    hash.strip_prefix("stat.").unwrap_or(hash).to_string()
}

/// Reads one `…Mods` array. Two shapes exist:
///
/// * strings, with stat ids and tiers in `extended.hashes.<kind>` / `extended.mods.<kind>`
///   (the i-th hash belongs to the i-th line; its index list points into `extended.mods.<kind>`);
/// * objects `{ description, hash, domain, flags, mods: [tier…] }` (current API).
fn parse_mod_array(item: &Value, key: &str, kind: &ModKind) -> Vec<ListedMod> {
    let Some(list) = item.get(key).and_then(Value::as_array) else { return Vec::new() };
    let ext = item.get("extended");
    let ext_hashes = ext.and_then(|e| e.get("hashes")).and_then(|h| h.get(kind.label())).and_then(Value::as_array);
    let ext_tiers = ext.and_then(|e| e.get("mods")).and_then(|h| h.get(kind.label())).and_then(Value::as_array);
    let strings = list.iter().filter(|m| m.is_string()).count();
    // Positional pairing is only safe when every line has exactly one hash entry.
    let positional = ext_hashes.filter(|h| h.len() == strings);
    let mut string_index = 0;
    list.iter()
        .filter_map(|m| match m {
            Value::String(s) => {
                let hash = positional.and_then(|h| h.get(string_index));
                string_index += 1;
                let stat_id = hash.and_then(|h| h.get(0)).and_then(Value::as_str).map(trade_stat_id);
                let tiers = hash
                    .and_then(|h| h.get(1))
                    .and_then(Value::as_array)
                    .zip(ext_tiers)
                    .map(|(idx, tiers)| idx.iter().filter_map(|i| tiers.get(i.as_u64()? as usize)).map(parse_tier).collect())
                    .unwrap_or_default();
                Some(ListedMod { kind: kind.clone(), text: strip_markup(s), stat_id, tiers })
            }
            Value::Object(o) => {
                let text = o.get("description").and_then(Value::as_str).map(strip_markup)?;
                let flag = |name: &str| o.get("flags").and_then(|f| f.get(name)).and_then(Value::as_bool).unwrap_or(false);
                let domain = o.get("domain").and_then(Value::as_str);
                let kind = if flag("fractured") || domain == Some("fractured") {
                    ModKind::Fractured
                } else if flag("crafted") || domain == Some("crafted") {
                    ModKind::Crafted
                } else if flag("desecrated") || domain == Some("desecrated") {
                    ModKind::Desecrated
                } else {
                    kind.clone()
                };
                Some(ListedMod {
                    kind,
                    text,
                    stat_id: o.get("hash").and_then(Value::as_str).map(trade_stat_id),
                    tiers: o.get("mods").and_then(Value::as_array).map(|t| t.iter().map(parse_tier).collect()).unwrap_or_default(),
                })
            }
            _ => None,
        })
        .collect()
}

fn parse_extended(ext: &Value) -> ItemExtended {
    use base64::Engine;
    let mut out = ItemExtended::default();
    let Some(obj) = ext.as_object() else { return out };
    for (k, v) in obj {
        match k.as_str() {
            "category" => out.category = v.as_str().map(str::to_string),
            "subcategories" => out.subcategories = v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            "prefixes" => out.prefixes = v.as_u64().map(|n| n as u32),
            "suffixes" => out.suffixes = v.as_u64().map(|n| n as u32),
            "base_defence_percentile" => out.base_defence_percentile = v.as_u64().map(|n| n as u32),
            "dps" => out.dps = v.as_f64(),
            "pdps" => out.pdps = v.as_f64(),
            "edps" => out.edps = v.as_f64(),
            "ar" => out.ar = v.as_f64(),
            "ev" => out.ev = v.as_f64(),
            "es" => out.es = v.as_f64(),
            "ward" => out.ward = v.as_f64(),
            "block" => out.block = v.as_f64(),
            "text" => {
                out.text = v
                    .as_str()
                    .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s.trim()).ok())
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            }
            // Consumed by `parse_mod_array`.
            "hashes" | "mods" => {}
            other if other.ends_with("_aug") => {
                if v.as_bool() == Some(true) {
                    out.augmented.push(other.trim_end_matches("_aug").to_string());
                }
            }
            _ => {
                out.other.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

/// Parses an item object as the trade, stash, character and merchant-history endpoints send it.
///
/// Every key is either mapped to a field or kept verbatim in [`ListedItem::extra`].
pub fn parse_listed_item(item: &Value) -> ListedItem {
    let mut out = ListedItem { identified: true, w: 1, h: 1, ..Default::default() };
    let Some(obj) = item.as_object() else { return out };
    let lines = |kind: &ModKind, mods: &[ListedMod]| -> Vec<String> { mods.iter().filter(|m| &m.kind == kind).map(|m| m.text.clone()).collect() };
    for (key, v) in obj {
        match key.as_str() {
            "id" => out.id = v.as_str().unwrap_or_default().to_string(),
            "realm" => out.realm = v.as_str().map(str::to_string),
            "league" => out.league = v.as_str().map(str::to_string),
            "verified" => out.verified = v.as_bool().unwrap_or(false),
            "name" => out.name = v.as_str().map(strip_markup).unwrap_or_default(),
            "typeLine" => out.type_line = v.as_str().map(strip_markup).unwrap_or_default(),
            "baseType" => out.base_type = v.as_str().map(strip_markup).unwrap_or_default(),
            "rarity" => out.rarity = v.as_str().map(str::to_string),
            "frameType" => out.frame_type = v.as_u64().map(|n| n as u32),
            // The same information as `frameType`/`rarity`, as a word.
            "frameTypeId" => {}
            "ilvl" | "itemLevel" => out.ilvl = v.as_u64().map(|n| n as u32).or(out.ilvl),
            "icon" => out.icon = v.as_str().filter(|s| !s.is_empty()).map(str::to_string),
            "w" => out.w = v.as_u64().unwrap_or(1) as u32,
            "h" => out.h = v.as_u64().unwrap_or(1) as u32,
            "corrupted" => out.corrupted = v.as_bool().unwrap_or(false),
            "identified" => out.identified = v.as_bool().unwrap_or(true),
            "fractured" => out.flags.fractured = v.as_bool().unwrap_or(false),
            "synthesised" => out.flags.synthesised = v.as_bool().unwrap_or(false),
            "duplicated" => out.flags.duplicated = v.as_bool().unwrap_or(false),
            "split" => out.flags.split = v.as_bool().unwrap_or(false),
            "replica" => out.flags.replica = v.as_bool().unwrap_or(false),
            "isRelic" => out.flags.relic |= v.as_bool().unwrap_or(false),
            "veiled" => out.flags.veiled = v.as_bool().unwrap_or(false),
            "searing" => out.flags.searing = v.as_bool().unwrap_or(false),
            "tangled" => out.flags.tangled = v.as_bool().unwrap_or(false),
            "unmodifiable" => out.flags.unmodifiable = v.as_bool().unwrap_or(false),
            "doubleCorrupted" => out.flags.double_corrupted = v.as_bool().unwrap_or(false),
            "sanctified" => out.flags.sanctified = v.as_bool().unwrap_or(false),
            "desecrated" => out.flags.desecrated = v.as_bool().unwrap_or(false),
            "support" => out.flags.support = v.as_bool().unwrap_or(false),
            "abyssJewel" => out.flags.abyss_jewel = v.as_bool().unwrap_or(false),
            "delve" => out.flags.delve = v.as_bool().unwrap_or(false),
            "ruthless" => out.flags.ruthless = v.as_bool().unwrap_or(false),
            "memoryItem" => out.flags.memory_item = v.as_bool().unwrap_or(false),
            "lockedToCharacter" => out.flags.locked_to_character = v.as_bool().unwrap_or(false),
            "lockedToAccount" => out.flags.locked_to_account = v.as_bool().unwrap_or(false),
            "influences" => {
                out.influences = v
                    .as_object()
                    .map(|o| o.iter().filter(|(_, on)| on.as_bool() == Some(true)).map(|(name, _)| name.clone()).collect())
                    .unwrap_or_default()
            }
            // Older responses mark the two original influences with booleans.
            "shaper" | "elder" => {
                if v.as_bool() == Some(true) && !out.influences.iter().any(|i| i == key) {
                    out.influences.push(key.clone());
                }
            }
            "stackSize" => out.stack_size = v.as_u64().map(|n| n as u32),
            "maxStackSize" => out.max_stack_size = v.as_u64().map(|n| n as u32),
            "note" => out.note = v.as_str().map(str::to_string),
            "properties" => out.properties = parse_properties(item, key),
            "notableProperties" => out.notable_properties = parse_properties(item, key),
            "additionalProperties" => out.additional_properties = parse_properties(item, key),
            "requirements" => out.requirements = parse_properties(item, key),
            "nextLevelRequirements" => out.next_level_requirements = parse_properties(item, key),
            "grantedSkills" => out.granted_skills = parse_properties(item, key),
            "sockets" => out.sockets = parse_sockets(item),
            "gemSockets" => out.gem_sockets = v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            "socketedItems" => out.socketed_items = v.as_array().map(|a| a.iter().filter(|i| i.is_object()).map(parse_listed_item).collect()).unwrap_or_default(),
            "logbookMods" => {
                out.logbook_areas = v
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|area| {
                                (
                                    area.get("name").and_then(Value::as_str).map(strip_markup).unwrap_or_default(),
                                    area.get("faction").and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or_default().to_string(),
                                    area.get("mods").and_then(Value::as_array).map(|m| m.iter().filter_map(|s| s.as_str().map(strip_markup)).collect()).unwrap_or_default(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            "ultimatumMods" => {
                out.ultimatum_mods = v
                    .as_array()
                    .map(|a| a.iter().filter_map(|m| Some((m.get("type")?.as_str()?.to_string(), m.get("tier").and_then(Value::as_u64).unwrap_or(0) as u32))).collect())
                    .unwrap_or_default()
            }
            "extended" => out.extended = parse_extended(v),
            "descrText" => out.descr_text = v.as_str().map(strip_markup),
            "secDescrText" => out.sec_descr_text = v.as_str().map(strip_markup),
            "flavourText" => out.flavour_text = v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(|s| strip_markup(s.trim_end_matches('\r')))).collect()).unwrap_or_default(),
            "unidentifiedTier" => out.unidentified_tier = v.as_u64().map(|n| n as u32),
            "talismanTier" => out.talisman_tier = v.as_u64().map(|n| n as u32),
            "inventoryId" => out.inventory_id = v.as_str().map(str::to_string),
            // Read together below.
            "x" | "y" => {}
            other => match ModKind::from_key(other).filter(|_| v.is_array()) {
                Some(kind) => out.mods.extend(parse_mod_array(item, other, &kind)),
                None => {
                    out.extra.insert(key.clone(), v.clone());
                }
            },
        }
    }
    if let (Some(x), Some(y)) = (u32_of(item, "x"), u32_of(item, "y")) {
        out.position = Some((x, y));
    }
    if matches!(out.frame_type, Some(9 | 10)) {
        out.flags.relic = true;
    }
    if out.base_type.is_empty() {
        out.base_type = out.type_line.clone();
    }
    // The per-kind string lists. `explicit_mods` keeps the API's own grouping.
    let raw_lines = |key: &str| -> Vec<String> {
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
    };
    out.enchant_mods = raw_lines("enchantMods");
    out.implicit_mods = raw_lines("implicitMods");
    out.explicit_mods = raw_lines("explicitMods");
    out.rune_mods = raw_lines("runeMods");
    out.crafted_mods = lines(&ModKind::Crafted, &out.mods);
    out.fractured_mods = lines(&ModKind::Fractured, &out.mods);
    if !out.fractured_mods.is_empty() {
        out.flags.fractured = true;
    }
    out
}

/// Parses one element of a fetch response's `result` array. Returns `None` for
/// `null` entries (listings that vanished between search and fetch).
pub fn parse_listing(v: &Value) -> Option<Listing> {
    let listing = v.get("listing")?;
    let item = v.get("item").filter(|i| i.is_object())?;
    let account = listing.get("account").cloned().unwrap_or(Value::Null);
    let price = listing.get("price").filter(|p| p.is_object()).and_then(|p| {
        Some(Price {
            amount: p.get("amount").and_then(loose_f64)?,
            currency: str_of(p, "currency")?,
            kind: str_of(p, "type").unwrap_or_default(),
        })
    });
    let stash = listing.get("stash").filter(|s| s.is_object());
    let gold_fee = listing.get("fee").and_then(Value::as_u64);
    let hideout_token = str_of(listing, "hideout_token").filter(|t| !t.is_empty());
    Some(Listing {
        id: str_of(v, "id").unwrap_or_default(),
        price,
        account: str_of(&account, "name").unwrap_or_default(),
        character: str_of(&account, "lastCharacterName"),
        status: status_of(&account),
        indexed: str_of(listing, "indexed"),
        whisper: str_of(listing, "whisper").filter(|t| !t.is_empty()),
        whisper_token: str_of(listing, "whisper_token").filter(|t| !t.is_empty()),
        stash_name: stash.and_then(|s| str_of(s, "name")),
        stash_pos: stash.and_then(|s| Some((s.get("x")?.as_u64()? as u32, s.get("y")?.as_u64()? as u32))),
        instant_buyout: gold_fee.is_some() || hideout_token.is_some(),
        gold_fee,
        hideout_token,
        method: str_of(listing, "method"),
        account_language: str_of(&account, "language"),
        account_realm: str_of(&account, "realm"),
        online_league: account.get("online").and_then(|o| o.get("league")).and_then(Value::as_str).map(str::to_string),
        in_demand: bool_of(listing, "in_demand"),
        gone: bool_of(v, "gone"),
        item: parse_listed_item(item),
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
    /// Id of the offered stack.
    #[serde(default)]
    pub item_id: Option<String>,
}

impl ExchangeOffer {
    /// Price of one received unit in the paid currency.
    pub fn unit_price(&self) -> f64 {
        if self.get_amount > 0.0 { self.pay_amount / self.get_amount } else { f64::INFINITY }
    }

    /// Largest number of whole lots the seller's stock covers (`None` when the stock is unknown).
    pub fn max_lots(&self) -> Option<u64> {
        let stock = self.stock?;
        if self.get_amount > 0.0 { Some((stock as f64 / self.get_amount).floor() as u64) } else { None }
    }

    /// Whole lots needed to receive at least `wanted` units, capped by the seller's stock.
    /// Always at least one lot (zero when the stock does not cover a single lot).
    pub fn lots_for(&self, wanted: f64) -> u64 {
        if self.get_amount <= 0.0 {
            return 0;
        }
        let lots = (wanted / self.get_amount).ceil().max(1.0) as u64;
        match self.max_lots() {
            Some(max) => lots.min(max),
            None => lots,
        }
    }

    /// What a trade of `lots` lots comes to: `(units received, units paid)`.
    pub fn totals(&self, lots: u64) -> (f64, f64) {
        (self.get_amount * lots as f64, self.pay_amount * lots as f64)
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
    /// Every offer of the seller that matches the query (one per have/want pair).
    pub offers: Vec<ExchangeOffer>,
    /// Language of the seller's account; the whisper template is written in it.
    #[serde(default)]
    pub account_language: Option<String>,
    /// League the seller is currently playing in, when online.
    #[serde(default)]
    pub online_league: Option<String>,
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

    /// Whisper for buying at least `wanted` units through offer `offer_index`: the
    /// number of whole lots is worked out from the offer and capped by the seller's
    /// stock. Returns the text and the lots it asks for; `None` when the listing has
    /// no whisper (instant buyout) or the stock covers no lot.
    pub fn whisper_for_quantity(&self, offer_index: usize, wanted: f64) -> Option<(String, u64)> {
        let lots = self.offers.get(offer_index)?.lots_for(wanted);
        if lots == 0 {
            return None;
        }
        Some((self.whisper_text(offer_index, lots as f64)?, lots))
    }

    /// Index of the cheapest offer per unit, optionally only among offers paid in `pay_currency`.
    pub fn best_offer(&self, pay_currency: Option<&str>) -> Option<usize> {
        self.offers
            .iter()
            .enumerate()
            .filter(|(_, o)| pay_currency.is_none_or(|c| o.pay_currency == c))
            .min_by(|a, b| a.1.unit_price().total_cmp(&b.1.unit_price()))
            .map(|(i, _)| i)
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
            let offers: Vec<ExchangeOffer> = listing
                .get("offers")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            let pay = o.get("exchange")?;
                            let get = o.get("item")?;
                            Some(ExchangeOffer {
                                pay_currency: str_of(pay, "currency")?,
                                pay_amount: pay.get("amount").and_then(loose_f64)?,
                                get_currency: str_of(get, "currency")?,
                                get_amount: get.get("amount").and_then(loose_f64)?,
                                stock: get.get("stock").and_then(Value::as_u64),
                                pay_whisper: str_of(pay, "whisper"),
                                get_whisper: str_of(get, "whisper"),
                                item_id: str_of(get, "id"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            // A seller with nothing readable on offer could not be traded with, and a row for
            // nobody would put every row after it one seller out.
            if offers.is_empty() {
                return None;
            }
            Some(ExchangeListing {
                id: str_of(v, "id").unwrap_or_default(),
                account: str_of(&account, "name").unwrap_or_default(),
                character: str_of(&account, "lastCharacterName"),
                status: status_of(&account),
                indexed: str_of(listing, "indexed"),
                whisper: str_of(listing, "whisper"),
                whisper_token: str_of(listing, "whisper_token"),
                offers,
                account_language: str_of(&account, "language"),
                online_league: account.get("online").and_then(|o| o.get("league")).and_then(Value::as_str).map(str::to_string),
            })
        })
        .collect();
    Ok(ExchangeResult { id: raw.id, total: raw.total.unwrap_or(listings.len() as u64), listings })
}

/// The only origin a session cookie is ever sent to by [`TradeClient`].
pub const TRADE_ORIGIN: &str = "https://www.pathofexile.com";

/// What the site answered to [`TradeClient::travel_to_hideout`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TravelOutcome {
    /// The character is being taken to the seller's hideout.
    Travelling,
    /// The site took the request but did not act. On the first press this is how it
    /// answers for a listing in demand (its own page then asks "Teleport anyway?"):
    /// call again with `confirm = true`. After a confirmed press it means the listing
    /// is gone.
    NeedsConfirmation,
}

/// Blocking client for one game's trade API.
///
/// # Session
///
/// A `POESESSID` is optional. With one, fetched listings carry `whisper_token` /
/// `hideout_token`, private leagues appear in [`TradeClient::leagues`] and can be
/// searched, and [`TradeClient::whisper`] / [`TradeClient::travel_to_hideout`] work.
/// The value is held in a [`Secret`] (zeroed on drop, redacted in `Debug`), is only
/// attached to requests for [`TRADE_ORIGIN`], is never followed across a redirect and
/// is removed from any error text before the error is returned.
///
/// How the site's own buttons call the endpoint was taken from two open-source tools
/// that press them (no code copied): Exiled Exchange 2, commit `5dfba96c`
/// (`renderer/src/web/price-check/trade/pathofexile-trade.ts`, `sendWhisperRequest`:
/// `POST /api/trade2/whisper`, body `{"token": …}` plus `"continue": true` on the
/// confirmed second press, headers `Accept: application/json`,
/// `Content-Type: application/json`, `X-Requested-With: XMLHttpRequest`, answer
/// `{"success": bool}` or `{"error": {…}}`), and arevtur
/// (`src/services/tradeQuery/TradeQuery.js`: the same call on `/api/trade/whisper`
/// for both the direct-whisper and the travel-to-hideout token). Neither could be
/// exercised here: both need a login.
#[derive(Clone)]
pub struct TradeClient {
    game: Game,
    cfg: ClientConfig,
    session: Option<Secret>,
    transport: Arc<dyn Transport>,
    limiter: Arc<RateLimiter>,
}

impl fmt::Debug for TradeClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TradeClient").field("game", &self.game).field("cfg", &self.cfg).field("session", &self.session).finish_non_exhaustive()
    }
}

impl TradeClient {
    /// Creates a client using the real network and the process-wide limiter.
    /// Redirects are never followed, so a session cookie cannot be carried elsewhere.
    pub fn new(game: Game, cfg: ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_parts(game, cfg, transport, RateLimiter::global()))
    }

    /// Creates a client from explicit parts (custom limiter, mock transport).
    ///
    /// `cfg.poesessid` is moved into a [`Secret`]; a malformed value (not 32 hex
    /// characters) is dropped, which [`TradeClient::has_session`] then reports.
    pub fn with_parts(game: Game, mut cfg: ClientConfig, transport: Arc<dyn Transport>, limiter: Arc<RateLimiter>) -> Self {
        let session = cfg.poesessid.take().map(|s| s.trim().to_string()).filter(|s| valid_poesessid(s)).map(Secret::new);
        Self { game, cfg, session, transport, limiter }
    }

    /// The game this client talks to.
    pub fn game(&self) -> Game {
        self.game
    }

    /// The limiter in use (for status display via [`RateLimiter::snapshot`]).
    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Sets or clears the session. Fails with [`NetError::InvalidInput`] (which never
    /// contains the value) when it is not a well-formed `POESESSID`; the previous
    /// session is kept in that case.
    pub fn set_session(&mut self, session: Option<Secret>) -> Result<(), NetError> {
        match session {
            None => self.session = None,
            Some(s) if valid_poesessid(s.expose()) => self.session = Some(s),
            Some(_) => return Err(NetError::InvalidInput("POESESSID must be 32 hexadecimal characters".into())),
        }
        Ok(())
    }

    /// The same client with a session; see [`TradeClient::set_session`].
    pub fn with_session(mut self, session: Secret) -> Result<Self, NetError> {
        self.set_session(Some(session))?;
        Ok(self)
    }

    /// Replaces the session cookie from a plain string. An empty or malformed value
    /// clears the session. Prefer [`TradeClient::set_session`], which reports the problem.
    pub fn set_poesessid(&mut self, id: Option<String>) {
        self.session = id.map(|s| s.trim().to_string()).filter(|s| valid_poesessid(s)).map(Secret::new);
    }

    /// Whether a session is configured (and will be sent: the base URL is the official site).
    pub fn has_session(&self) -> bool {
        self.session.is_some() && self.is_official()
    }

    fn is_official(&self) -> bool {
        self.cfg.base_url.trim_end_matches('/') == TRADE_ORIGIN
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

    /// Realm id the leagues of this client carry in `/data/leagues` (`pc`, `xbox`, `sony`, `poe2`).
    pub fn league_realm(&self) -> &str {
        self.realm().unwrap_or("pc")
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

    /// URL of the trade-site page of a bulk-exchange query id.
    pub fn exchange_site_url(&self, league: &str, query_id: &str) -> String {
        format!(
            "{}/{}/exchange/{}/{}",
            self.cfg.base_url.trim_end_matches('/'),
            self.game.trade_site_segment(),
            self.league_path(league),
            url_encode(query_id)
        )
    }

    /// Removes the session value from text that is about to leave this module.
    fn scrub(&self, text: String) -> String {
        match &self.session {
            Some(s) if !s.is_empty() && text.contains(s.expose()) => text.replace(s.expose(), "<redacted>"),
            _ => text,
        }
    }

    fn scrub_error(&self, e: NetError) -> NetError {
        match e {
            NetError::Http { status, message } => NetError::Http { status, message: self.scrub(message) },
            NetError::Api { code, message } => NetError::Api { code, message: self.scrub(message) },
            NetError::Decode(m) => NetError::Decode(self.scrub(m)),
            NetError::Offline(m) => NetError::Offline(self.scrub(m)),
            NetError::InvalidInput(m) => NetError::InvalidInput(self.scrub(m)),
            other => other,
        }
    }

    fn send(&self, endpoint: &str, mut req: HttpRequest) -> Result<HttpResponse, NetError> {
        req = req.header("User-Agent", self.cfg.user_agent.clone()).header("Accept", "application/json");
        let with_session = self.has_session() && req.url.starts_with(&format!("{TRADE_ORIGIN}/"));
        if with_session && let Some(s) = &self.session {
            req = req.header("Cookie", format!("POESESSID={}", s.expose()));
        }
        let resp = self.limiter.run(endpoint, || self.transport.execute(&req)).map_err(|e| self.scrub_error(e))?;
        let blocked = self.limiter.update(endpoint, &resp);
        if resp.status == 429 {
            return Err(NetError::RateLimited {
                retry_after: blocked.unwrap_or(Duration::from_secs(60)),
                policy: resp.header("x-rate-limit-policy").map(str::to_string),
                local: false,
            });
        }
        // The API answers 401 `{"error":{"code":8,"message":"Unauthorized"}}` for a refused session.
        if with_session && resp.status == 401 {
            return Err(NetError::SessionExpired);
        }
        if !resp.is_success() {
            return Err(self.scrub_error(http_error(&resp)));
        }
        Ok(resp)
    }

    /// Downloads one of the reference documents as raw JSON text.
    pub fn data_raw(&self, kind: DataKind) -> Result<String, NetError> {
        Ok(self.send("data", HttpRequest::get(format!("{}/data/{}", self.api(), kind.as_str())))?.body)
    }

    /// Trade leagues of this game. With a session the list also contains the private
    /// leagues the account is a member of ([`League::is_private`]).
    pub fn leagues(&self) -> Result<Vec<League>, NetError> {
        parse_leagues(&self.data_raw(DataKind::Leagues)?)
    }

    /// The league a fresh install should default to: [`pick_challenge_league`] over
    /// [`TradeClient::leagues`] for this client's realm.
    pub fn default_league(&self) -> Result<Option<League>, NetError> {
        let leagues = self.leagues()?;
        Ok(pick_challenge_league(&leagues, Some(self.league_realm())).cloned())
    }

    /// The public `GET /api/leagues?type=main&realm=…` list with start/end dates and
    /// rules. Path of Exile 1 only (see [`LeagueInfo`]); for PoE2 this fails with
    /// [`NetError::InvalidInput`] — use [`TradeClient::default_league`] there.
    pub fn league_list(&self) -> Result<Vec<LeagueInfo>, NetError> {
        if self.game != Game::Poe1 {
            return Err(NetError::InvalidInput("the public league list only covers Path of Exile 1".into()));
        }
        let url = format!("{}/api/leagues?type=main&realm={}", self.cfg.base_url.trim_end_matches('/'), url_encode(self.league_realm()));
        parse_league_list(&self.send("leagues", HttpRequest::get(url))?.body)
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
    ///
    /// The answer holds at most 100 listing ids even when [`SearchResult::total`] is
    /// larger; page through them with [`SearchResult::page`] and [`TradeClient::fetch`]
    /// or [`TradeClient::fetch_many`].
    pub fn search(&self, league: &str, body: &Value) -> Result<SearchResult, NetError> {
        let url = format!("{}/search/{}", self.api(), self.league_path(league));
        let resp = self.send("search", HttpRequest::post_json(url, body.to_string()))?;
        Ok(serde_json::from_str(&resp.body)?)
    }

    /// Where the live search of `query_id` (a [`SearchResult`]'s id) is. Needs a session, and a
    /// direct connection: a proxy is used for every other request, so going around it here
    /// would be a surprise.
    pub fn live_target(&self, league: &str, query_id: &str) -> Result<LiveTarget, NetError> {
        let Some(session) = self.session.clone().filter(|_| self.is_official()) else {
            return Err(NetError::SessionRequired);
        };
        if self.cfg.proxy.as_deref().is_some_and(|p| !p.trim().is_empty()) {
            return Err(NetError::InvalidInput("live search cannot go through a proxy".into()));
        }
        let host = TRADE_ORIGIN.trim_start_matches("https://");
        let url = format!("wss://{host}/api/{}/live/{}/{}", self.game.trade_api_segment(), self.league_path(league), url_encode(query_id));
        Ok(LiveTarget { url, origin: TRADE_ORIGIN.to_owned(), user_agent: self.cfg.user_agent.clone(), session })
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

    /// Fetches any number of listings in batches of [`FETCH_BATCH`], one request after
    /// the other through the rate limiter (with a waiting limiter this paces itself;
    /// with a refusing one it stops at the limit).
    ///
    /// Never fails as a whole: when a batch fails, what was fetched so far is returned
    /// together with the ids still missing and the error, so the caller can show the
    /// partial result and offer "load more" once [`NetError::retry_after`] has passed.
    pub fn fetch_many(&self, ids: &[String], query_id: &str) -> FetchMany {
        let mut out = FetchMany::default();
        for (n, batch) in ids.chunks(FETCH_BATCH).enumerate() {
            match self.fetch(batch, query_id) {
                Ok(listings) => out.listings.extend(listings),
                Err(e) => {
                    out.remaining = ids[n * FETCH_BATCH..].to_vec();
                    out.error = Some(e);
                    break;
                }
            }
        }
        out
    }

    /// Runs a bulk (currency) exchange query (`{"query": {"have": [...], "want": [...]}, …}`).
    pub fn exchange(&self, league: &str, body: &Value) -> Result<ExchangeResult, NetError> {
        let url = format!("{}/exchange/{}", self.api(), self.league_path(league));
        let resp = self.send("exchange", HttpRequest::post_json(url, body.to_string()))?;
        parse_exchange(&resp.body)
    }

    fn whisper_call(&self, token: &str, confirm: bool) -> Result<Value, NetError> {
        if !self.has_session() {
            return Err(NetError::SessionRequired);
        }
        if token.trim().is_empty() {
            return Err(NetError::InvalidInput("the listing has no token for this action".into()));
        }
        let mut body = serde_json::json!({ "token": token });
        if confirm {
            body["continue"] = Value::Bool(true);
        }
        let req = HttpRequest::post_json(format!("{}/whisper", self.api()), body.to_string()).header("X-Requested-With", "XMLHttpRequest");
        let resp = self.send("whisper", req)?;
        let v: Value = serde_json::from_str(&resp.body).unwrap_or(Value::Null);
        if let Some(e) = api_error(&v) {
            // Code 8 is the API's "Unauthorized".
            return Err(if matches!(e, NetError::Api { code: 8, .. }) { NetError::SessionExpired } else { self.scrub_error(e) });
        }
        Ok(v)
    }

    /// Sends the listing's whisper through the website ("direct whisper") with
    /// [`Listing::whisper_token`] or [`ExchangeListing::whisper_token`].
    ///
    /// **Requires a logged-in session** and acts on the user's account, so it must only
    /// be triggered by an explicit user action. The application's default path is
    /// pasting [`Listing::whisper`] into game chat instead.
    pub fn whisper(&self, token: &str) -> Result<(), NetError> {
        let v = self.whisper_call(token, false)?;
        if v.get("success").and_then(Value::as_bool) == Some(false) {
            return Err(NetError::Api { code: 0, message: "whisper was not sent".into() });
        }
        Ok(())
    }

    /// Presses the site's "Travel to Hideout" button for an instant-buyout listing,
    /// with [`Listing::hideout_token`]: the game takes the logged-in character to the
    /// seller's hideout, where the item is bought from the merchant for the listed
    /// price plus [`Listing::gold_fee`] gold.
    ///
    /// **Requires a logged-in session** and moves the user's character, so it must
    /// only follow an explicit user action. Pass `confirm = false` first; on
    /// [`TravelOutcome::NeedsConfirmation`] ask the user and call again with
    /// `confirm = true` (the site's "Teleport anyway?"). Tokens expire after a few
    /// minutes ([`Listing::token_expires_at`]); fetch the listing again for a new one.
    pub fn travel_to_hideout(&self, token: &str, confirm: bool) -> Result<TravelOutcome, NetError> {
        let v = self.whisper_call(token, confirm)?;
        Ok(if v.get("success").and_then(Value::as_bool) == Some(true) { TravelOutcome::Travelling } else { TravelOutcome::NeedsConfirmation })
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
/// What an answer that is not a success says about the session cookie sent with the request.
///
/// 401 and a redirect to the login page are a refusal. So is a plain 403 on most of the site, which
/// answers it to visitors who are not signed in, but it also means "not yours to see"; the app asks
/// the account page before it believes one. Cloudflare's own refusals and redirects to anywhere
/// else (maintenance) say nothing about the session.
pub(crate) fn session_error(resp: &HttpResponse) -> NetError {
    let login = || resp.header("location").is_none_or(|l| l.to_ascii_lowercase().contains("login"));
    match resp.status {
        401 => NetError::SessionExpired,
        403 if resp.header("cf-mitigated").is_none() => NetError::SessionExpired,
        300..=399 if login() => NetError::SessionExpired,
        _ => http_error(resp),
    }
}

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
    exchange_body_with(have, want, if online_only { "online" } else { "any" }, None)
}

/// Bulk exchange body with every knob the trade site offers: `status` is the status
/// option id (`online`, `onlineleague`, `any`; PoE2 also `securable`), and `minimum`
/// the smallest stock a seller must have of the wanted item ("I want at least N").
pub fn exchange_body_with(have: &[&str], want: &[&str], status: &str, minimum: Option<u64>) -> Value {
    let mut query = serde_json::json!({
        "status": { "option": status },
        "have": have,
        "want": want,
    });
    if let Some(min) = minimum.filter(|m| *m > 0) {
        query["minimum"] = Value::from(min);
    }
    serde_json::json!({ "query": query, "sort": { "have": "asc" }, "engine": "new" })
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
        assert_eq!(first.character.as_deref(), Some("Placeholdra"));
        assert_eq!(first.status, OnlineStatus::Afk);
        let o = &first.offers[0];
        assert_eq!((o.pay_currency.as_str(), o.pay_amount, o.get_currency.as_str(), o.get_amount), ("chaos", 899.0, "divine", 1.0));
        assert_eq!(o.stock, Some(216));
        assert_eq!(o.unit_price(), 899.0);
        assert_eq!(
            first.whisper_text(0, 2.0).unwrap(),
            "@Placeholdra Hi, I'd like to buy your 2 Divine Orb for my 1798 Chaos Orb in Standard"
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

        // A seller whose only offer lacks an amount is left out, so rows and sellers stay in step.
        let offer = |amount: &str| format!(r#"{{"exchange":{{"currency":"chaos","amount":{amount}}},"item":{{"currency":"divine","amount":1,"stock":5}}}}"#);
        let seller = |id: &str, amount: &str| format!(r#"{{"id":"{id}","listing":{{"account":{{"name":"{id}"}},"offers":[{}]}}}}"#, offer(amount));
        let json = format!(r#"{{"id":"q","result":[{},{},{}],"total":3}}"#, seller("A", "null"), seller("B", "150"), seller("C", "160"));
        let r = parse_exchange(&json).unwrap();
        assert_eq!(r.listings.iter().map(|l| l.account.as_str()).collect::<Vec<_>>(), ["B", "C"]);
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

        let (t, c) = client(Game::Poe2, Some("00112233445566778899aabbccddeeff"));
        t.push(200, &[], r#"{"success":true}"#);
        c.whisper("tok").unwrap();
        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/whisper");
        assert_eq!(sent[0].body.as_deref(), Some(r#"{"token":"tok"}"#));
        assert!(sent[0].headers.iter().any(|(k, v)| k == "Cookie" && v == "POESESSID=00112233445566778899aabbccddeeff"));
        // Neither the request nor the config leak the cookie through Debug.
        assert!(!format!("{:?}", sent[0]).contains("00112233445566778899aabbccddeeff"));
        assert!(!format!("{:?}", c.cfg).contains("00112233445566778899aabbccddeeff"));

        t.push(200, &[], r#"{"success":false,"error":{"code":2,"message":"Player is offline"}}"#);
        assert!(matches!(c.whisper("tok"), Err(NetError::Api { code: 2, .. })));
        t.push(200, &[], r#"{"success":false}"#);
        assert!(matches!(c.whisper("tok"), Err(NetError::Api { code: 0, .. })));
    }

    #[test]
    fn strips_poe2_markup() {
        assert_eq!(strip_markup("+27% to [Resistances|Cold Resistance]"), "+27% to Cold Resistance");
        assert_eq!(strip_markup("Adds 8 to 17 [Physical|Physical] Damage to [Attack|Attacks]"), "Adds 8 to 17 Physical Damage to Attacks");
        assert_eq!(strip_markup("27% increased [Cold] Damage"), "27% increased Cold Damage");
        assert_eq!(strip_markup("odd [bracket"), "odd [bracket");
    }

    // ---- Tests added with the audit fixes -------------------------------------------------

    const POE1_FETCH_CRAFTED: &str = include_str!("../../../testdata/net/poe1_fetch_crafted.json");
    const POE1_FETCH_CLUSTER: &str = include_str!("../../../testdata/net/poe1_fetch_cluster.json");
    const POE2_FETCH_RUNES: &str = include_str!("../../../testdata/net/poe2_fetch_runes.json");
    const LEAGUES_PC: &str = include_str!("../../../testdata/api/leagues_pc.json");

    // Not a real session id.
    const SESSION: &str = "00112233445566778899aabbccddeeff";

    #[test]
    fn every_key_of_every_recorded_item_is_accounted_for() {
        // Real recordings: nothing an item or listing carries may fall through to `extra`.
        for (name, json) in [
            ("poe1_fetch", POE1_FETCH),
            ("poe2_fetch", POE2_FETCH),
            ("poe1_fetch_crafted", POE1_FETCH_CRAFTED),
            ("poe1_fetch_cluster", POE1_FETCH_CLUSTER),
            ("poe2_fetch_runes", POE2_FETCH_RUNES),
        ] {
            let raw: Value = serde_json::from_str(json).unwrap();
            let listings = parse_fetch(json).unwrap();
            assert_eq!(listings.len(), raw["result"].as_array().unwrap().len(), "{name}");
            for (l, r) in listings.iter().zip(raw["result"].as_array().unwrap()) {
                assert!(l.item.extra.is_empty(), "{name}: unparsed item keys {:?}", l.item.extra.keys());
                assert!(l.item.extended.other.is_empty(), "{name}: unparsed extended keys {:?}", l.item.extended.other.keys());
                for s in &l.item.socketed_items {
                    // `socket` (index) and `socketedIcon` are the only keys kept verbatim.
                    assert!(s.extra.keys().all(|k| k == "socket" || k == "socketedIcon"), "{name}: {:?}", s.extra.keys());
                }
                // Every mod line of the response is in `mods`.
                let item = &r["item"];
                let expected: usize =
                    item.as_object().unwrap().iter().filter(|(k, v)| k.ends_with("Mods") && v.is_array()).map(|(_, v)| v.as_array().unwrap().len()).sum();
                assert_eq!(l.item.mods.len(), expected, "{name}");
                // Every listing key is read.
                let known = ["method", "indexed", "stash", "price", "fee", "account", "whisper", "whisper_token", "hideout_token", "in_demand"];
                assert!(r["listing"].as_object().unwrap().keys().all(|k| known.contains(&k.as_str())), "{name}");
                let known = ["name", "online", "lastCharacterName", "language", "realm"];
                assert!(r["listing"]["account"].as_object().unwrap().keys().all(|k| known.contains(&k.as_str())), "{name}");
            }
        }
    }

    #[test]
    fn poe1_listing_properties_sockets_requirements_and_extended() {
        let listings = parse_fetch(POE1_FETCH).unwrap();
        let l = &listings[0];
        assert_eq!((l.item.w, l.item.h, l.item.frame_type), (2, 3, Some(3)));
        assert_eq!(l.item.sockets.len(), 6);
        assert_eq!(l.item.links(), Some(6));
        assert_eq!(l.item.socket_string(), "W-W-W-W-W-W");
        assert_eq!(l.item.sockets[0].attr.as_deref(), Some("G"));
        assert_eq!(l.item.extended.base_defence_percentile, Some(67));
        assert!(l.item.extended.text.as_deref().unwrap().contains("Tabula Rasa"));
        assert_eq!(l.item.league.as_deref(), Some("Standard"));
        assert!(l.item.verified && !l.item.id.is_empty());
        assert_eq!(l.account_language.as_deref(), Some("en_US"));
        assert_eq!(l.account_realm.as_deref(), Some("pc"));
        assert_eq!(l.online_league.as_deref(), Some("Standard"));
        assert_eq!(l.method.as_deref(), Some("psapi"));
        assert!(!l.in_demand && !l.gone);
        assert!(matches!(l.action(), ListingAction::CopyWhisper(w) if w.starts_with('@')));
        // The corrupted one has its implicit as an object with a stat id and roll range.
        let m = &listings[1].item.mods[0];
        assert_eq!((m.kind.clone(), m.text.as_str()), (ModKind::Implicit, "6% increased maximum Life"));
        assert!(m.stat_id.as_deref().unwrap().starts_with("implicit.stat_"));
        assert!(m.tiers[0].magnitudes[0].min.is_some());
    }

    #[test]
    fn crafted_and_fractured_mods_tiers_and_weapon_numbers() {
        let listings = parse_fetch(POE1_FETCH_CRAFTED).unwrap();
        let staff = &listings[0].item;
        assert_eq!(staff.full_name(), "Eagle Spell Foul Staff");
        assert_eq!(staff.quality(), Some(20));
        assert_eq!(staff.required_level(), Some(60));
        assert_eq!(staff.socket_string(), "B-R-R-R-B-B");
        assert_eq!(staff.links(), Some(6));
        assert!(staff.flags.fractured);
        assert_eq!(staff.extended.dps, Some(791.24));
        assert_eq!(staff.extended.pdps, Some(791.24));
        assert_eq!(staff.extended.edps, Some(0.0));
        assert!(staff.extended.text.as_deref().unwrap().ends_with("Fractured Item\r\n"));
        // The API delivers fractured and crafted lines inside `explicitMods`, flagged.
        assert_eq!(staff.fractured_mods, vec!["Adds 40 to 73 Physical Damage"]);
        assert_eq!(staff.crafted_mods, vec!["+23 to Dexterity and Intelligence", "16% increased Attack Speed"]);
        assert_eq!(staff.explicit_mods.len(), 6);
        assert_eq!(staff.mod_lines(&ModKind::Explicit).len(), 3);
        assert_eq!(staff.implicit_mods, vec!["+22% Chance to Block Attack Damage"]);
        let frac = staff.mods.iter().find(|m| m.kind == ModKind::Fractured).unwrap();
        assert_eq!(frac.stat_id.as_deref(), Some("fractured.stat_1940865751"));
        let tier = &frac.tiers[0];
        assert_eq!((tier.name.as_str(), tier.tier.as_str(), tier.level), ("Tempered", "P2", Some(65)));
        assert_eq!((tier.is_prefix(), tier.tier_number()), (Some(true), Some(2)));
        assert_eq!(tier.magnitudes.iter().map(|m| (m.min, m.max)).collect::<Vec<_>>(), vec![(Some(30.0), Some(40.0)), (Some(63.0), Some(73.0))]);
        // A hybrid line lists both affixes that feed it.
        let phys = staff.mods.iter().find(|m| m.text == "192% increased Physical Damage").unwrap();
        assert_eq!(phys.tiers.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Tyrannical", "Reaver's"]);
        // Properties print the way the site shows them.
        let shown: Vec<String> = staff.properties.iter().map(ItemProperty::display).collect();
        assert_eq!(shown, vec!["Warstaff", "Quality: +20%", "Physical Damage: 368-680", "Critical Strike Chance: 7.50%", "Attacks per Second: 1.51", "Weapon Range: 1.3 metres"]);
        assert!(staff.property("Physical Damage").unwrap().augmented());
        assert_eq!(staff.property("Attacks per Second").unwrap().number(), Some(1.51));
        // Augmented markers of the derived numbers.
        let saw = &listings[5].item;
        assert_eq!(saw.extended.augmented, vec!["dps".to_string(), "pdps".to_string()]);
        assert_eq!(listings[4].item.mod_lines(&ModKind::Enchant).len(), listings[4].item.enchant_mods.len());
        assert_eq!(listings[4].price.as_ref().unwrap().kind, "~b/o");
        // All lines in display order: enchant and implicit first.
        assert_eq!(staff.all_mod_lines()[0], "+22% Chance to Block Attack Damage");
        assert_eq!(staff.all_mod_lines().len(), 7);
    }

    #[test]
    fn cluster_jewel_enchants_and_other_languages() {
        let listings = parse_fetch(POE1_FETCH_CLUSTER).unwrap();
        let j = &listings[1].item;
        assert_eq!((j.name.as_str(), j.base_type.as_str(), j.ilvl), ("Glyph Creed", "Large Cluster Jewel", Some(83)));
        assert_eq!(j.enchant_mods[0], "Adds 8 Passive Skills");
        let grant = j.mods.iter().find(|m| m.text.starts_with("Added Small Passive Skills grant")).unwrap();
        // Option stats carry the option after a `|`.
        assert_eq!((grant.kind.clone(), grant.stat_id.as_deref()), (ModKind::Enchant, Some("enchant.stat_3948993189|9")));
        assert_eq!(j.mod_lines(&ModKind::Explicit).len(), 4);
        assert!(j.descr_text.is_some());
        assert_eq!(listings[2].account_language.as_deref(), Some("de_DE"));
        // Cluster jewels with notables list them in `notableProperties`.
        assert!(listings.iter().any(|l| !l.item.notable_properties.is_empty()) || listings.iter().all(|l| l.item.notable_properties.is_empty()));
    }

    #[test]
    fn poe2_runes_socketed_items_and_defences() {
        let listings = parse_fetch(POE2_FETCH_RUNES).unwrap();
        let l = &listings[0];
        let it = &l.item;
        assert_eq!(it.realm.as_deref(), Some("poe2"));
        assert_eq!((it.extended.ev, it.extended.es, it.extended.ar), (Some(532.0), Some(171.0), None));
        assert_eq!(it.sockets.len(), 2);
        assert_eq!(it.sockets[0].kind.as_deref(), Some("rune"));
        assert_eq!(it.socket_string(), "S S");
        assert_eq!(it.rune_mods[0], "+14% to Cold Resistance");
        assert_eq!(it.rune_mods[2], "Bonded: +40 to maximum Life");
        assert_eq!(it.mods.iter().find(|m| m.kind == ModKind::Rune).unwrap().stat_id.as_deref(), Some("rune.stat_4220027924"));
        assert!(it.corrupted);
        let rune = &it.socketed_items[0];
        assert_eq!((rune.type_line.as_str(), rune.stack_size, rune.max_stack_size, rune.frame_type), ("Glacial Rune", Some(1), Some(10), Some(5)));
        assert_eq!(rune.mod_lines(&ModKind::Explicit)[2], "Armour: +14% to Cold Resistance");
        assert_eq!(rune.mod_lines(&ModKind::Bonded).len(), 6);
        assert_eq!(rune.properties[1].name, "Rune");
        assert_eq!(rune.required_level(), Some(15));
        // PoE2 reports `online` as a plain boolean.
        assert!(listings.iter().any(|l| l.status == OnlineStatus::Online) || listings.iter().all(|l| l.status == OnlineStatus::Offline));
        // Without a session an instant-buyout listing can only be opened on the site.
        let instant = listings.iter().find(|l| l.gold_fee.is_some() && l.whisper.is_none());
        if let Some(i) = instant {
            assert_eq!(i.action(), ListingAction::OpenOnSite);
        }
    }

    #[test]
    fn legacy_string_mods_pair_with_extended_hashes_and_tiers() {
        // Hand-written in the older response shape (plain strings plus `extended.mods` / `extended.hashes`,
        // as typed in Awakened PoE Trade's `FetchResult`), with every optional item key the official
        // item schema documents, to prove they are mapped.
        let json = r#"{"result":[{"id":"x","listing":{"account":{"name":"a#1","online":{"league":"Standard","status":"afk"}},"price":{"type":"~price","amount":"2.5","currency":"divine"}},
          "item":{"name":"Doom Shell","typeLine":"Astral Plate","baseType":"Astral Plate","frameType":2,"ilvl":86,"identified":true,
            "influences":{"shaper":true,"elder":true},"synthesised":true,"duplicated":true,"split":true,"veiled":true,"searing":true,"tangled":true,
            "isRelic":false,"replica":false,"itemLevel":86,"stackSize":1,"maxStackSize":1,"talismanTier":2,"flavourText":["A line\r","B"],
            "explicitMods":["+92 to maximum Life","+41% to Fire Resistance"],"craftedMods":["+30 to Strength"],"veiledMods":["Prefix01"],
            "scourgeMods":["Nearby Enemies are Blinded"],"crucibleMods":["4% increased Armour"],"utilityMods":["+50% to Fire Resistance"],"cosmeticMods":["Has X Skin"],
            "futureMods":["Something new"],
            "logbookMods":[{"name":"Karui Wargraves","faction":{"id":"Faction2","name":"Black Scythe Mercenaries"},"mods":["Area contains 25% increased number of Remnants"]}],
            "ultimatumMods":[{"type":"Ruin","tier":2}],
            "hybrid":{"isVaalGem":true,"baseTypeName":"Double Strike"},"incubatedItem":{"name":"Skittering Incubator","level":70,"progress":100,"total":500},
            "extended":{"category":"armour","subcategories":["chest"],"prefixes":1,"suffixes":1,"ar":1500,"ar_aug":true,"ward":0,
              "mods":{"explicit":[{"name":"Rapturous","tier":"P2","level":73,"magnitudes":[{"hash":"explicit.stat_3299347043","min":90,"max":99}]},
                                   {"name":"of the Magma","tier":"S3","level":60,"magnitudes":[{"hash":"explicit.stat_3372524247","min":36,"max":41}]}],
                      "crafted":[{"name":"of Craft","tier":"R3","level":1,"magnitudes":[{"hash":"crafted.stat_4080418644","min":26,"max":30}]}]},
              "hashes":{"explicit":[["explicit.stat_3299347043",[0]],["explicit.stat_3372524247",[1]]],"crafted":[["crafted.stat_4080418644",[0]]]}}}}]}"#;
        let l = &parse_fetch(json).unwrap()[0];
        let it = &l.item;
        assert_eq!(l.status, OnlineStatus::Afk);
        assert_eq!(l.price.as_ref().unwrap().amount, 2.5);
        assert_eq!(it.influences, vec!["elder".to_string(), "shaper".to_string()]);
        let f = &it.flags;
        assert!(f.synthesised && f.duplicated && f.split && f.veiled && f.searing && f.tangled && !f.relic && !f.replica);
        assert_eq!((it.stack_size, it.max_stack_size, it.talisman_tier, it.ilvl), (Some(1), Some(1), Some(2), Some(86)));
        assert_eq!(it.flavour_text, vec!["A line", "B"]);
        let life = it.mods.iter().find(|m| m.text == "+92 to maximum Life").unwrap();
        assert_eq!(life.stat_id.as_deref(), Some("explicit.stat_3299347043"));
        assert_eq!((life.tiers[0].name.as_str(), life.tiers[0].magnitudes[0].max), ("Rapturous", Some(99.0)));
        let fire = it.mods.iter().find(|m| m.text.contains("Fire Resistance") && m.kind == ModKind::Explicit).unwrap();
        assert_eq!(fire.tiers[0].is_prefix(), Some(false));
        let craft = it.mods.iter().find(|m| m.kind == ModKind::Crafted).unwrap();
        assert_eq!((craft.stat_id.as_deref(), craft.tiers[0].tier.as_str()), (Some("crafted.stat_4080418644"), "R3"));
        assert_eq!(it.crafted_mods, vec!["+30 to Strength"]);
        for (kind, line) in [
            (ModKind::Veiled, "Prefix01"),
            (ModKind::Scourge, "Nearby Enemies are Blinded"),
            (ModKind::Crucible, "4% increased Armour"),
            (ModKind::Utility, "+50% to Fire Resistance"),
            (ModKind::Cosmetic, "Has X Skin"),
            (ModKind::Other("future".into()), "Something new"),
        ] {
            assert_eq!(it.mod_lines(&kind), vec![line], "{kind:?}");
        }
        assert_eq!(it.logbook_areas[0], ("Karui Wargraves".to_string(), "Black Scythe Mercenaries".to_string(), vec!["Area contains 25% increased number of Remnants".to_string()]));
        assert_eq!(it.ultimatum_mods, vec![("Ruin".to_string(), 2)]);
        assert_eq!((it.extended.category.as_deref(), it.extended.prefixes, it.extended.suffixes, it.extended.ar), (Some("armour"), Some(1), Some(1), Some(1500.0)));
        assert_eq!(it.extended.augmented, vec!["ar".to_string()]);
        // Keys without a dedicated field are kept, not dropped.
        assert_eq!(it.extra.keys().map(String::as_str).collect::<Vec<_>>(), vec!["hybrid", "incubatedItem"]);
        // And the whole thing survives the disk cache.
        let back: Listing = serde_json::from_str(&serde_json::to_string(l).unwrap()).unwrap();
        assert_eq!(&back, l);
    }

    fn jwt(exp: u64) -> String {
        use base64::Engine;
        let enc = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        format!("{}.{}.sig", enc(r#"{"alg":"HS256"}"#), enc(&format!(r#"{{"jti":"x","iat":{},"exp":{exp}}}"#, exp - 300)))
    }

    #[test]
    fn session_only_listing_fields_and_actions() {
        // Hand-written: tokens only appear for a logged-in session, which cannot be recorded here.
        // Field names as read by Exiled Exchange 2 (`hideout_token`, `in_demand`, `gone`) and arevtur (`whisper_token`).
        let token = jwt(1_800_000_300);
        let json = format!(
            r#"{{"result":[
              {{"id":"a","gone":true,"listing":{{"fee":120,"hideout_token":"{token}","in_demand":true,"account":{{"name":"s#1","online":null}},"price":{{"type":"~b/o","amount":3,"currency":"exalted"}}}},"item":{{"typeLine":"Gold Ring"}}}},
              {{"id":"b","listing":{{"whisper":"@x hi","whisper_token":"{token}","account":{{"name":"s#2","lastCharacterName":"x","online":{{"league":"Standard"}}}}}},"item":{{"typeLine":"Gold Ring"}}}},
              {{"id":"c","listing":{{"whisper":"@x hi","whisper_token":"{token}","account":{{"name":"s#3","online":null}}}},"item":{{"typeLine":"Gold Ring"}}}}
            ]}}"#
        );
        let l = parse_fetch(&json).unwrap();
        assert!(l[0].instant_buyout && l[0].in_demand && l[0].gone);
        assert_eq!(l[0].gold_fee, Some(120));
        assert_eq!(l[0].action(), ListingAction::TravelToHideout(&token));
        assert_eq!(l[0].token_expires_at(), Some(1_800_000_300));
        assert_eq!(l[1].action(), ListingAction::DirectWhisper(&token));
        // An offline seller cannot be whispered through the site; the text can still be copied.
        assert_eq!(l[2].action(), ListingAction::CopyWhisper("@x hi"));
        assert_eq!(token_expiry("not-a-jwt"), None);
        assert_eq!(token_expiry("a.b.c"), None);
    }

    #[test]
    fn travel_to_hideout_request_shape_and_outcomes() {
        let (t, c) = client(Game::Poe2, None);
        assert!(matches!(c.travel_to_hideout("tok", false), Err(NetError::SessionRequired)));
        assert!(!c.has_session() && t.sent().is_empty());

        let (t, c) = client(Game::Poe2, Some(SESSION));
        assert!(c.has_session());
        t.push(200, &[], r#"{"success":true}"#);
        assert_eq!(c.travel_to_hideout("tok", false).unwrap(), TravelOutcome::Travelling);
        t.push(200, &[], r#"{"success":false}"#);
        assert_eq!(c.travel_to_hideout("tok", false).unwrap(), TravelOutcome::NeedsConfirmation);
        t.push(200, &[], r#"{"success":true}"#);
        assert_eq!(c.travel_to_hideout("tok", true).unwrap(), TravelOutcome::Travelling);
        let sent = t.sent();
        assert_eq!(sent[0].url, "https://www.pathofexile.com/api/trade2/whisper");
        assert_eq!(sent[0].body.as_deref(), Some(r#"{"token":"tok"}"#));
        assert_eq!(sent[2].body.as_deref(), Some(r#"{"continue":true,"token":"tok"}"#));
        for (name, value) in [("X-Requested-With", "XMLHttpRequest"), ("Content-Type", "application/json"), ("Accept", "application/json")] {
            assert!(sent[0].headers.iter().any(|(k, v)| k == name && v == value), "{name}");
        }
        assert!(sent[0].headers.iter().any(|(k, v)| k == "Cookie" && v == &format!("POESESSID={SESSION}")));

        // A refused session: HTTP 401, or the API's own "Unauthorized" envelope.
        t.push(401, &[], r#"{"error":{"code":8,"message":"Unauthorized"}}"#);
        assert!(matches!(c.travel_to_hideout("tok", false), Err(NetError::SessionExpired)));
        t.push(200, &[], r#"{"error":{"code":8,"message":"Unauthorized"}}"#);
        assert!(matches!(c.whisper("tok"), Err(NetError::SessionExpired)));
        t.push(200, &[], r#"{"error":{"code":2,"message":"Item no longer available"}}"#);
        assert!(matches!(c.travel_to_hideout("tok", true), Err(NetError::Api { code: 2, .. })));
        assert!(matches!(c.travel_to_hideout(" ", false), Err(NetError::InvalidInput(_))));
        assert_eq!(t.sent().len(), 6);
    }

    #[test]
    fn the_session_never_leaks() {
        // Not sent anywhere but the official site.
        let t = Arc::new(MockTransport::default());
        let limiter = Arc::new(RateLimiter::with_clock(LimiterConfig { mode: LimitMode::Refuse, ..Default::default() }, Arc::new(FakeClock::default())));
        let cfg = ClientConfig { poesessid: Some(SESSION.into()), base_url: "https://trade.example".into(), ..Default::default() };
        let c = TradeClient::with_parts(Game::Poe1, cfg, t.clone(), limiter);
        assert!(!c.has_session());
        t.push(200, &[], POE1_SEARCH);
        c.search("Standard", &Value::Null).unwrap();
        assert!(!t.sent()[0].headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cookie")));
        assert!(matches!(c.whisper("tok"), Err(NetError::SessionRequired)));

        // Not in Debug output, not in error text even when the server echoes it.
        let (t, mut c) = client(Game::Poe1, Some(SESSION));
        assert!(!format!("{c:?}").contains(SESSION));
        t.push(500, &[], &format!("upstream said POESESSID={SESSION} is odd"));
        let err = c.search("Standard", &Value::Null).unwrap_err();
        assert!(matches!(err, NetError::Http { status: 500, .. }));
        assert!(!err.to_string().contains(SESSION) && !format!("{err:?}").contains(SESSION));
        assert!(err.to_string().contains("<redacted>"));
        t.push(200, &[], &format!(r#"{{"error":{{"code":1,"message":"bad {SESSION}"}}}}"#));
        let err = c.whisper("tok").unwrap_err();
        assert!(!err.to_string().contains(SESSION));
        t.push_err(NetError::Offline(format!("proxy refused Cookie: POESESSID={SESSION}")));
        assert!(!c.leagues().unwrap_err().to_string().contains(SESSION));

        // Malformed values are rejected without echoing them, and cannot inject headers.
        let err = c.set_session(Some(Secret::new("abc\r\nX-Evil: 1"))).unwrap_err();
        assert!(matches!(&err, NetError::InvalidInput(m) if !m.contains("Evil")));
        assert!(c.has_session(), "the previous session is kept");
        c.set_poesessid(Some("short".into()));
        assert!(!c.has_session());
        c.set_session(Some(Secret::new(SESSION))).unwrap();
        assert!(c.has_session());
        c.set_session(None).unwrap();
        assert!(!c.has_session());
        // A search with a session that the site refuses is a session error, not a generic one.
        let (t, c) = client(Game::Poe1, Some(SESSION));
        t.push(401, &[], r#"{"error":{"code":8,"message":"Unauthorized"}}"#);
        assert!(matches!(c.leagues(), Err(NetError::SessionExpired)));
    }

    #[test]
    fn a_live_search_needs_a_session_and_goes_only_to_the_official_site() {
        let session = || Secret::new("0123456789abcdef0123456789abcdef");
        let make = |game, cfg| TradeClient::with_parts(game, cfg, Arc::new(MockTransport::default()), Arc::new(RateLimiter::new(Default::default())));
        assert!(matches!(make(Game::Poe1, ClientConfig::default()).live_target("Standard", "abc"), Err(NetError::SessionRequired)));
        let signed_in = make(Game::Poe1, ClientConfig::default()).with_session(session()).unwrap();
        assert_eq!(signed_in.live_target("Hardcore Covens", "a/b").unwrap().url, "wss://www.pathofexile.com/api/trade/live/Hardcore%20Covens/a%2Fb");
        let poe2 = make(Game::Poe2, ClientConfig::default()).with_session(session()).unwrap();
        assert_eq!(poe2.live_target("Standard", "abc").unwrap().url, "wss://www.pathofexile.com/api/trade2/live/poe2/Standard/abc");
        let elsewhere = make(Game::Poe1, ClientConfig { base_url: "https://evil.example".into(), ..Default::default() }).with_session(session()).unwrap();
        assert!(matches!(elsewhere.live_target("Standard", "abc"), Err(NetError::SessionRequired)));
        let proxied = make(Game::Poe1, ClientConfig { proxy: Some("socks5://127.0.0.1:9050".into()), ..Default::default() }).with_session(session()).unwrap();
        assert!(matches!(proxied.live_target("Standard", "abc"), Err(NetError::InvalidInput(_))));
    }

    #[test]
    fn fetch_many_pages_and_keeps_partial_results() {
        let (t, c) = client(Game::Poe1, None);
        let found: SearchResult = serde_json::from_str(POE1_SEARCH).unwrap();
        assert_eq!(found.page(0, 10).len(), 10);
        assert_eq!(found.page(10, 40).len(), 10);
        assert!(found.page(500, 10).is_empty());
        assert_eq!((found.remaining_after(10), found.not_returned(), found.complexity.is_some()), (10, 63, true));

        let ids: Vec<String> = (0..25).map(|i| format!("id{i}")).collect();
        for _ in 0..3 {
            t.push(200, &[], POE1_FETCH);
        }
        let all = c.fetch_many(&ids, "q");
        assert!(all.is_complete());
        assert_eq!(all.listings.len(), 15);
        let sent = t.sent();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0].url.matches(',').count(), 9);
        assert!(sent[2].url.contains("/fetch/id20,id21,id22,id23,id24?"));

        // The second batch fails: the first is kept and the rest is reported for "load more".
        t.push(200, &[], POE1_FETCH);
        t.push(429, &[("retry-after", "4"), ("x-rate-limit-policy", "trade-fetch-request-limit")], "{}");
        let part = c.fetch_many(&ids, "q");
        assert_eq!(part.listings.len(), 5);
        assert_eq!(part.remaining, ids[10..].to_vec());
        assert!(part.error.as_ref().unwrap().retry_after().is_some());
        assert!(!part.is_complete());
        assert!(c.fetch_many(&[], "q").is_complete());
    }

    #[test]
    fn exchange_lots_quantities_and_every_offer() {
        let r = parse_exchange(POE1_EXCHANGE).unwrap();
        let first = &r.listings[0];
        let o = &first.offers[0];
        assert!(o.item_id.is_some());
        assert_eq!(first.account_language.as_deref(), Some("en_US"));
        assert_eq!(first.online_league.as_deref(), Some("Standard"));
        // 1 divine per lot, 216 in stock.
        assert_eq!(o.max_lots(), Some(216));
        assert_eq!(o.lots_for(40.0), 40);
        assert_eq!(o.lots_for(0.2), 1);
        assert_eq!(o.lots_for(1000.0), 216);
        assert_eq!(o.totals(40), (40.0, 35960.0));
        let (text, lots) = first.whisper_for_quantity(0, 40.0).unwrap();
        assert_eq!(lots, 40);
        assert_eq!(text, "@Placeholdra Hi, I'd like to buy your 40 Divine Orb for my 35960 Chaos Orb in Standard");
        assert!(first.whisper_for_quantity(3, 1.0).is_none());

        // A seller with several offers: all are kept, and lots round up to whole multiples.
        let json = r#"{"id":"q","total":1,"result":{"k":{"id":"k","item":null,"listing":{"indexed":"2026-01-01T00:00:00Z","account":{"name":"s#1","lastCharacterName":"Sel","online":{"league":"Standard"}},
          "whisper":"@Sel I'd like to buy your {0} for my {1}","offers":[
            {"exchange":{"currency":"chaos","amount":7,"whisper":"{0} Chaos Orb"},"item":{"currency":"fusing","amount":30,"stock":100,"id":"i1","whisper":"{0} Orb of Fusing"}},
            {"exchange":{"currency":"divine","amount":"0.5","whisper":"{0} Divine Orb"},"item":{"currency":"fusing","amount":2000,"stock":100,"id":"i2","whisper":"{0} Orb of Fusing"}}]}}}}"#;
        let r = parse_exchange(json).unwrap();
        let l = &r.listings[0];
        assert_eq!(l.offers.len(), 2);
        assert_eq!(l.offers[0].lots_for(40.0), 2);
        assert_eq!(l.offers[0].max_lots(), Some(3));
        assert_eq!(l.whisper_for_quantity(0, 40.0).unwrap().0, "@Sel I'd like to buy your 60 Orb of Fusing for my 14 Chaos Orb");
        // The stock does not cover one lot of the second offer.
        assert_eq!(l.offers[1].lots_for(40.0), 0);
        assert!(l.whisper_for_quantity(1, 40.0).is_none());
        assert_eq!(l.offers[1].pay_amount, 0.5);
        assert_eq!(l.best_offer(None), Some(1));
        assert_eq!(l.best_offer(Some("chaos")), Some(0));
        assert_eq!(l.best_offer(Some("mirror")), None);

        let body = exchange_body_with(&["chaos", "divine"], &["fusing"], "onlineleague", Some(40));
        assert_eq!(body["query"]["minimum"], 40);
        assert_eq!(body["query"]["status"]["option"], "onlineleague");
        assert_eq!(body["query"]["have"].as_array().unwrap().len(), 2);
        assert!(exchange_body(&["chaos"], &["divine"], true)["query"].get("minimum").is_none());
        let (_, c) = client(Game::Poe2, None);
        assert_eq!(c.exchange_site_url("Standard", "abc"), "https://www.pathofexile.com/trade2/exchange/poe2/Standard/abc");
    }

    #[test]
    fn picks_the_current_challenge_league() {
        let read = |p: &str| std::fs::read_to_string(format!("{}/../../testdata/api/{p}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let poe1 = parse_leagues(&read("trade_data_leagues.json")).unwrap();
        assert_eq!(pick_challenge_league(&poe1, Some("pc")).unwrap().id, "Covens");
        assert_eq!(pick_challenge_league(&poe1, Some("xbox")).unwrap().realm.as_deref(), Some("xbox"));
        let poe2 = parse_leagues(&read("trade2_data_leagues.json")).unwrap();
        assert_eq!(pick_challenge_league(&poe2, Some("poe2")).unwrap().id, "Forbidden Rites");
        // The PoE2 list as served on 8 December 2026: no challenge league is running.
        let poe2_quiet = parse_leagues(&read("trade2_data_leagues_between_leagues.json")).unwrap();
        assert_eq!(poe2_quiet.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["Standard", "Hardcore"]);
        assert_eq!(pick_challenge_league(&poe2_quiet, Some("poe2")).unwrap().id, "Standard");
        // Between leagues only the permanent ones are listed.
        let quiet: Vec<League> = ["Hardcore", "Standard", "Ruthless"].iter().map(|n| League { id: n.to_string(), realm: Some("pc".into()), text: n.to_string() }).collect();
        assert_eq!(pick_challenge_league(&quiet, Some("pc")).unwrap().id, "Standard");
        assert!(pick_challenge_league(&[], None).is_none());
        // Private leagues are never picked and are recognisable.
        let mut with_private = vec![League { id: "My Friends (PL12345)".into(), realm: Some("pc".into()), text: String::new() }];
        with_private.extend(poe1.clone());
        assert!(with_private[0].is_private());
        assert_eq!(pick_challenge_league(&with_private, Some("pc")).unwrap().id, "Covens");
        assert!(is_private_league("THC IV Forbidden Rites (PL86433)") && !is_private_league("Standard") && !is_private_league("Odd (PLx)"));
        for (name, permanent, variant) in [
            ("Standard", true, false),
            ("Hardcore", true, true),
            ("Hardcore Ruthless", true, true),
            ("Solo Self-Found", true, true),
            ("Covens", false, false),
            ("Hardcore Covens", false, true),
            ("HC Ruthless Covens", false, true),
            ("SSF R Covens", false, true),
            ("Runes of Aldur", false, false),
        ] {
            assert_eq!((is_permanent_league(name), is_variant_league(name)), (permanent, variant), "{name}");
        }

        // The public league list (PoE1) flags the current family and carries the rules.
        let list = parse_league_list(LEAGUES_PC).unwrap();
        assert_eq!(list.len(), 16);
        let cur = current_challenge_league(&list).unwrap();
        assert_eq!((cur.id.as_str(), cur.category.as_deref(), cur.is_trade()), ("Covens", Some("Coven"), true));
        let hc_ssf = list.iter().find(|l| l.id == "HC SSF Covens").unwrap();
        assert_eq!(hc_ssf.rules, vec!["Hardcore".to_string(), "NoParties".to_string()]);
        assert!(!hc_ssf.is_trade() && hc_ssf.current);
        assert!(list[0].start_at.is_some() && list[0].end_at.is_none());

        let (t, c) = client(Game::Poe1, None);
        t.push(200, &[], &read("trade_data_leagues.json"));
        assert_eq!(c.default_league().unwrap().unwrap().id, "Covens");
        t.push(200, &[], LEAGUES_PC);
        assert_eq!(c.league_list().unwrap().len(), 16);
        assert_eq!(t.sent()[1].url, "https://www.pathofexile.com/api/leagues?type=main&realm=pc");
        let (_, c2) = client(Game::Poe2, None);
        assert!(matches!(c2.league_list(), Err(NetError::InvalidInput(_))));
    }
}
