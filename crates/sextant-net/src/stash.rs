//! Reads the logged-in user's Path of Exile 1 stash and characters and values them
//! against a [`PriceIndex`]. Path of Exile 2 has no stash endpoint.
//!
//! Website endpoints used, all authenticated by the `POESESSID` cookie:
//!
//! * `GET /character-window/get-stash-items?accountName=…&realm=pc&league=…&tabs=1&tabIndex=N`
//!   answers `{ numTabs, tabs: [...], items: [...] }` (`tabs=0` omits the tab list)
//!   plus, for special tabs, a `…Layout` object and `quadLayout`.
//!   Checked without a session in December 2026: it answers 403 and announces the
//!   rate-limit policy `backend-item-request-limit` (`Ip: 30:60:120,90:1800:600,180:7200:3600`).
//! * `GET /character-window/get-characters?realm=pc` and
//!   `GET /character-window/get-items?accountName=…&character=…&realm=pc` for what
//!   characters wear and carry ([`StashClient::characters`], [`StashClient::character_items`]).
//! * `GET /my-account` to learn the account name ([`StashClient::account_name`]) and to
//!   check a session without naming a league or a game ([`StashClient::validate_session`]).
//!   The old `/character-window/get-account-name` endpoint answers 404 today. `/my-account`
//!   answers 401 without a session; what it contains *with* one could not be checked, so
//!   the account name can always be supplied by the user instead.
//!
//! None of these can be recorded without logging in. The shapes parsed here follow
//! open-source programs that read them: the tab list (`n`, `i`, `id`, `type`, `hidden`,
//! `selected`, `colour`), items and the character list follow
//! gucunja/PathOfExileNetWorth `PathOfExileNetWorth/GggData.cs`; `currencyLayout` and
//! `quadLayout` follow CLOUGH/poe-recipe `src/app/core/models/stash-tab.ts`. Items
//! have the same JSON shape as trade listings, so they are read by the same parser
//! ([`crate::trade::parse_listed_item`]) which was written against real recordings.
//! `testdata/net/README.md` lists what remains unverified.
//!
//! Known limit of the endpoint: `MapStash` and `UniqueStash` tabs come back without
//! their items. Such tabs are reported in [`StashFetch::unreadable`] rather than
//! counted as empty. Guild stashes are not read.
//!
//! Account names carry a discriminator (`Name#1234`); the `#` must be sent as `%23`.
//!
//! The session cookie is attached only to requests for `https://www.pathofexile.com`,
//! redirects are never followed, and the cookie never appears in an error or in `Debug`.

use crate::error::NetError;
use crate::http::{HttpRequest, HttpResponse, Transport, UreqTransport, url_encode};
use crate::ninja::{Confidence, LookupHints, PriceIndex, PricedItem, Rates, Unpriced};
use crate::ratelimit::{LimitMode, LimiterConfig, RateLimiter, RateRule};
use crate::secrets::{Secret, valid_poesessid};
use crate::trade::{ClientConfig, ListedItem, session_error, parse_listed_item};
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

/// Rate-limiter endpoint key of the character endpoints (list, items, passives). Kept apart from
/// the stash's: each answer names its own policy, and one key holds one policy at a time, so a
/// shared key would count stash requests against whichever endpoint answered last.
pub const CHARACTER_ENDPOINT: &str = "character";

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
/// `frameType` of foil uniques of newer leagues.
pub const FRAME_FOIL: u32 = 10;

/// `tab_index` given to items that are on a character rather than in a stash tab.
pub const CHARACTER_TAB: u32 = u32::MAX;

/// Tab types whose items the stash endpoint does not return.
pub const UNREADABLE_TAB_KINDS: &[&str] = &["MapStash", "UniqueStash"];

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

/// Registers the default policies of the stash and character endpoints on a limiter, used
/// until the site's own headers say otherwise. Both start as strict as the stash's.
pub fn seed_stash_defaults(limiter: &RateLimiter) {
    let rules = [RateRule::new("Ip", 30, 60, 120), RateRule::new("Ip", 90, 1800, 600), RateRule::new("Ip", 180, 7200, 3600)];
    limiter.set_default_policy(STASH_ENDPOINT, "backend-item-request-limit", &rules);
    limiter.set_default_policy(CHARACTER_ENDPOINT, "backend-character-request-limit", &rules);
}

/// One stash tab.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Hidden in the game's tab bar.
    #[serde(default)]
    pub hidden: bool,
    /// The tab that was open when the list was requested.
    #[serde(default)]
    pub selected: bool,
}

impl StashTab {
    /// Whether this is a quad tab (24 × 24 cells).
    pub fn is_quad(&self) -> bool {
        self.kind == "QuadStash"
    }

    /// Whether the tab is a plain grid (normal, premium or quad) rather than a
    /// special tab with fixed slots (currency, fragment, essence, …).
    pub fn is_grid(&self) -> bool {
        matches!(self.kind.as_str(), "NormalStash" | "PremiumStash" | "QuadStash")
    }

    /// Cells per side of a grid tab: 12, or 24 for a quad tab; `None` for special tabs,
    /// whose slot positions come from [`StashPage::layout`].
    pub fn grid_size(&self) -> Option<u32> {
        match self.kind.as_str() {
            "QuadStash" => Some(24),
            "NormalStash" | "PremiumStash" => Some(12),
            _ => None,
        }
    }

    /// Whether the endpoint leaves this tab's items out (see [`UNREADABLE_TAB_KINDS`]).
    pub fn is_unreadable_kind(&self) -> bool {
        UNREADABLE_TAB_KINDS.contains(&self.kind.as_str())
    }

    /// Readable tab type (`Quad`, `Currency`, `Divination Card`); unknown types are
    /// shown as the API names them, minus the `Stash` suffix.
    pub fn kind_label(&self) -> String {
        match self.kind.as_str() {
            "NormalStash" => "Normal".into(),
            "PremiumStash" => "Premium".into(),
            "QuadStash" => "Quad".into(),
            "DivinationCardStash" => "Divination Card".into(),
            other => other.strip_suffix("Stash").unwrap_or(other).to_string(),
        }
    }
}

/// One slot of a special tab's layout.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutSlot {
    /// The key the slot is listed under (a slot number for currency-like tabs).
    pub key: String,
    /// Horizontal position in the tab's own pixel coordinates.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
    /// Width in cells.
    pub w: f64,
    /// Height in cells.
    pub h: f64,
    /// Drawing scale, when given.
    pub scale: Option<f64>,
    /// Section the slot belongs to, when the layout has sections.
    pub section: Option<String>,
    /// Slot hidden unless occupied.
    pub hidden: bool,
}

/// Slot layout of a special tab (`currencyLayout`, `fragmentLayout`, `essenceLayout`,
/// `divinationLayout`, `mapLayout`, `uniqueLayout`, `blightLayout`, `deliriumLayout`,
/// `delveLayout`, `metamorphLayout`, `gemLayout`, `flaskLayout`, …).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabLayout {
    /// The key the layout came under (`currencyLayout`).
    pub kind: String,
    /// Slots that carry a position, ordered by key (numeric keys in numeric order).
    /// An item's `x` is the key of its slot in these tabs.
    pub slots: Vec<LayoutSlot>,
    /// The layout exactly as sent, for anything the slots do not capture
    /// (sections, card lists, padding).
    pub raw: Value,
}

impl TabLayout {
    /// The slot an item sits in (its `x` is the slot key in special tabs).
    pub fn slot_of(&self, item: &StashItem) -> Option<&LayoutSlot> {
        let key = item.x.to_string();
        self.slots.iter().find(|s| s.key == key)
    }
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
    /// Index of the tab the item is in ([`CHARACTER_TAB`] for character items).
    pub tab_index: u32,
    /// Inventory the API reports (`Stash3`; for character items `BodyArmour`,
    /// `MainInventory`, `Flask`, …).
    #[serde(default)]
    pub inventory_id: Option<String>,
    /// Character the item is on, for items read with [`StashClient::character_items`].
    #[serde(default)]
    pub character: Option<String>,
    /// The item sits in a socket of another one (at the same place).
    #[serde(default)]
    pub socketed: bool,
    /// Everything else the API says about the item: modifiers of every kind,
    /// influences, flags (fractured, synthesised, mirrored, …), properties, quality,
    /// sockets and socketed gems, requirements, note.
    #[serde(default)]
    pub detail: Option<Box<ListedItem>>,
}

impl StashItem {
    /// Every modifier line of the item (enchant, implicit, explicit, crafted, …).
    pub fn mod_lines(&self) -> Vec<String> {
        self.detail.as_ref().map(|d| d.all_mod_lines().into_iter().map(str::to_string).collect()).unwrap_or_default()
    }

    /// Influences (`shaper`, `elder`, …).
    pub fn influences(&self) -> &[String] {
        self.detail.as_ref().map(|d| d.influences.as_slice()).unwrap_or_default()
    }

    /// Quality in percent, for any item kind.
    pub fn quality(&self) -> Option<u32> {
        self.detail.as_ref().and_then(|d| d.quality()).or(self.gem_quality)
    }

    /// The price note set on the item (`~price 5 chaos`), when it has one.
    pub fn note(&self) -> Option<&str> {
        self.detail.as_ref().and_then(|d| d.note.as_deref())
    }

    /// The item as [`PriceIndex::price_item`] wants it.
    pub fn priced(&self) -> PricedItem<'_> {
        let gem = self.frame_type == FRAME_GEM;
        PricedItem {
            name: &self.name,
            type_line: &self.type_line,
            base_type: &self.base_type,
            frame_type: self.frame_type,
            identified: self.identified,
            hints: LookupHints {
                links: self.links.filter(|n| *n >= 5),
                variant: None,
                gem_level: if gem { Some(self.gem_level.unwrap_or(1)) } else { None },
                gem_quality: if gem { Some(self.gem_quality.unwrap_or(0)) } else { None },
                corrupted: Some(self.corrupted),
                map_tier: self.map_tier,
                item_level: self.ilvl,
                relic: None,
                // The API's name has the word in it.
                foulborn: false,
                mod_lines: self.mod_lines(),
            },
        }
    }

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
    /// Slot layout, for special tabs.
    pub layout: Option<TabLayout>,
    /// `quadLayout`: the tab is drawn as a 24 × 24 grid.
    pub quad_layout: bool,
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
            let n = groups.entry(g).or_default();
            *n = n.saturating_add(1);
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
    let detail = parse_listed_item(v);
    Some(StashItem {
        inventory_id: detail.inventory_id.clone(),
        character: None,
        socketed: false,
        detail: Some(Box::new(detail)),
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

/// An item and what is socketed in it (gems, abyss jewels), each an item of its own at the
/// holder's place: they are as much in the stash, or on the character, as the holder is.
fn parse_with_socketed(v: &Value, tab_index: u32) -> Vec<StashItem> {
    let Some(holder) = parse_item(v, tab_index) else { return Vec::new() };
    let socketed = v.get("socketedItems").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut out = Vec::with_capacity(1 + socketed.len());
    for s in socketed {
        if let Some(mut item) = parse_item(s, tab_index) {
            (item.x, item.y, item.inventory_id) = (holder.x, holder.y, holder.inventory_id.clone());
            item.socketed = true;
            out.push(item);
        }
    }
    out.insert(0, holder);
    out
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
        hidden: v.get("hidden").and_then(Value::as_bool).unwrap_or(false),
        selected: v.get("selected").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn layout_slot(key: &str, v: &Value, section: Option<&str>) -> Option<LayoutSlot> {
    let num = |k: &str| v.get(k).and_then(Value::as_f64);
    Some(LayoutSlot {
        key: key.to_string(),
        x: num("x")?,
        y: num("y")?,
        w: num("w").unwrap_or(1.0),
        h: num("h").unwrap_or(1.0),
        scale: num("scale"),
        section: v.get("section").and_then(Value::as_str).or(section).map(str::to_string),
        hidden: v.get("hidden").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// Reads the `…Layout` object of a special tab. Slots are taken from the layout
/// object itself (`{"0": {x, y, w, h}, …}`), from a `layout` object or array inside
/// it, and from `sections` that each carry one.
fn parse_layout(v: &Value) -> Option<TabLayout> {
    let (kind, raw) = v.as_object()?.iter().find(|(k, val)| k.ends_with("Layout") && k.as_str() != "quadLayout" && val.is_object())?;
    let mut slots = Vec::new();
    fn collect(container: &Value, section: Option<&str>, out: &mut Vec<LayoutSlot>) {
        match container {
            Value::Object(map) => {
                for (k, slot) in map {
                    if let Some(s) = layout_slot(k, slot, section) {
                        out.push(s);
                    }
                }
            }
            Value::Array(list) => {
                for (i, slot) in list.iter().enumerate() {
                    if let Some(s) = layout_slot(&i.to_string(), slot, section) {
                        out.push(s);
                    }
                }
            }
            _ => {}
        }
    }
    collect(raw, None, &mut slots);
    if let Some(inner) = raw.get("layout") {
        collect(inner, None, &mut slots);
    }
    match raw.get("sections") {
        Some(Value::Object(sections)) => {
            for (name, sec) in sections {
                collect(sec.get("layout").unwrap_or(sec), Some(name), &mut slots);
            }
        }
        Some(Value::Array(sections)) => {
            for sec in sections {
                let name = sec.get("name").or_else(|| sec.get("id")).and_then(Value::as_str);
                collect(sec.get("layout").unwrap_or(sec), name, &mut slots);
            }
        }
        _ => {}
    }
    slots.sort_by(|a, b| match (a.key.parse::<u64>(), b.key.parse::<u64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        _ => a.key.cmp(&b.key),
    });
    Some(TabLayout { kind: kind.clone(), slots, raw: raw.clone() })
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
    let items = list("items").iter().flat_map(|i| parse_with_socketed(i, tab_index)).collect();
    Ok(StashPage {
        num_tabs: number(&v, "numTabs").unwrap_or(tabs.len() as u32),
        tabs,
        items,
        layout: parse_layout(&v),
        quad_layout: v.get("quadLayout").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// A character of the account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Character {
    /// Character name.
    pub name: String,
    /// League the character is in.
    pub league: String,
    /// Class or ascendancy name (`Deadeye`).
    pub class: String,
    /// Base class number.
    pub class_id: Option<u32>,
    /// Ascendancy number inside the class (0 = none).
    pub ascendancy_class: Option<u32>,
    /// Level.
    pub level: u32,
    /// Total experience.
    pub experience: Option<u64>,
    /// Realm (`pc`).
    pub realm: Option<String>,
    /// The character last played.
    pub last_active: bool,
    /// Fields this struct has no name for, as sent.
    pub extra: std::collections::BTreeMap<String, Value>,
}

fn parse_character(v: &Value) -> Option<Character> {
    let obj = v.as_object()?;
    const KNOWN: &[&str] = &["name", "league", "class", "classId", "ascendancyClass", "level", "experience", "realm", "lastActive"];
    Some(Character {
        name: text(v, "name"),
        league: text(v, "league"),
        class: text(v, "class"),
        class_id: number(v, "classId"),
        ascendancy_class: number(v, "ascendancyClass"),
        level: number(v, "level").unwrap_or(0),
        experience: v.get("experience").and_then(Value::as_u64),
        realm: v.get("realm").and_then(Value::as_str).map(str::to_string),
        last_active: v.get("lastActive").and_then(Value::as_bool).unwrap_or(false),
        extra: obj.iter().filter(|(k, _)| !KNOWN.contains(&k.as_str())).map(|(k, val)| (k.clone(), val.clone())).collect(),
    })
}

fn api_error(v: &Value, what: &str) -> Option<NetError> {
    if let Some(err) = v.get("error") {
        return Some(NetError::Api {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err.get("message").and_then(Value::as_str).unwrap_or(what).to_string(),
        });
    }
    None
}

/// Parses a `get-characters` body (a JSON array of characters).
pub fn parse_characters(json: &str) -> Result<Vec<Character>, NetError> {
    let v: Value = serde_json::from_str(json)?;
    if let Some(e) = api_error(&v, "the character list was refused") {
        return Err(e);
    }
    let list = v.as_array().ok_or_else(|| NetError::Api { code: 0, message: "the character list was refused: check the session".into() })?;
    Ok(list.iter().filter_map(parse_character).filter(|c| !c.name.is_empty()).collect())
}

/// What a character wears and carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterInventory {
    /// The character, as the answer describes it.
    pub character: Option<Character>,
    /// Equipment, flasks and the main inventory (jewels socketed in the passive tree
    /// come from another endpoint and are not included). Every item carries its
    /// `inventory_id`, the character name and [`CHARACTER_TAB`].
    pub items: Vec<StashItem>,
}

/// Parses a `get-items` body: `{ "items": [...], "character": {...} }`.
/// `name` is stamped on the items when the answer does not name the character.
pub fn parse_character_items(json: &str, name: &str) -> Result<CharacterInventory, NetError> {
    let v: Value = serde_json::from_str(json)?;
    if let Some(e) = api_error(&v, "the character request was refused") {
        return Err(e);
    }
    if !v.is_object() {
        return Err(NetError::Api { code: 0, message: "the character request was refused: check the character and account name".into() });
    }
    let character = v.get("character").and_then(parse_character);
    let owner = character.as_ref().map(|c| c.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| name.to_string());
    let mut items = Vec::new();
    for raw in v.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
        for mut item in parse_with_socketed(raw, CHARACTER_TAB) {
            item.character = Some(owner.clone());
            items.push(item);
        }
    }
    Ok(CharacterInventory { character, items })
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
    /// Indices of the tabs this download set out to read (every tab for
    /// [`StashClient::fetch_all`], the chosen ones for [`StashClient::fetch_tabs`]).
    pub requested: Vec<u32>,
    /// Downloaded tabs whose items the endpoint does not return (map and unique
    /// collection tabs that came back empty). Their value is unknown, not zero.
    pub unreadable: Vec<u32>,
    /// Slot layouts of the special tabs downloaded, by tab index.
    pub layouts: Vec<(u32, TabLayout)>,
}

impl StashFetch {
    /// Whether every requested tab was downloaded.
    pub fn is_complete(&self) -> bool {
        self.stopped.is_none()
    }

    /// Whether the items are less than what was asked for: the download stopped early
    /// or some tabs cannot be read. A total computed from a partial fetch must be
    /// labelled as such and must not be compared with complete ones.
    pub fn is_partial(&self) -> bool {
        self.stopped.is_some() || !self.unreadable.is_empty() || self.requested.iter().any(|i| !self.fetched.contains(i))
    }

    /// Requested tabs that were not downloaded.
    pub fn missing_tabs(&self) -> Vec<&StashTab> {
        self.tabs.iter().filter(|t| self.requested.contains(&t.index) && !self.fetched.contains(&t.index)).collect()
    }

    /// Downloaded tabs whose items the endpoint leaves out.
    pub fn unreadable_tabs(&self) -> Vec<&StashTab> {
        self.tabs.iter().filter(|t| self.unreadable.contains(&t.index)).collect()
    }

    /// The layout of a special tab, when it was downloaded.
    pub fn layout(&self, tab_index: u32) -> Option<&TabLayout> {
        self.layouts.iter().find(|l| l.0 == tab_index).map(|l| &l.1)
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
        let resp = self.limiter.run(endpoint, || self.transport.execute(&req))?;
        let blocked = self.limiter.update(endpoint, &resp);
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

    /// Checks that the site accepts the session, without naming a league or a game:
    /// it works the same for an account that only plays Path of Exile 2.
    ///
    /// `Ok(Some(name))` when the account page loads and names the account,
    /// `Ok(None)` when it loads but no name could be found on it (the session was
    /// not refused), [`NetError::SessionExpired`] when the site refuses the cookie.
    pub fn validate_session(&self) -> Result<Option<String>, NetError> {
        let resp = self.send(ACCOUNT_ENDPOINT, "/my-account", "text/html")?;
        Ok(parse_account_name(&resp.body))
    }

    /// Whether the session is really over, asked after another page refused it: `Some(false)` when
    /// the account page loads, `Some(true)` when it asks to sign in, `None` when it did not say
    /// (offline, rate limited, blocked).
    pub fn session_over(&self) -> Option<bool> {
        match self.validate_session() {
            // Signed out, the page is a 401; it has no 403 of its own.
            Err(NetError::SessionExpired) => Some(true),
            // A page that names nobody may be a notice in place of the account.
            Ok(name) => name.map(|_| false),
            Err(_) => None,
        }
    }

    /// The account's characters (every league).
    pub fn characters(&self) -> Result<Vec<Character>, NetError> {
        let path = format!("/character-window/get-characters?realm={}", url_encode(&self.realm));
        let resp = self.send(CHARACTER_ENDPOINT, &path, "application/json")?;
        parse_characters(&resp.body)
    }

    /// What one character wears and carries (equipment, flasks, main inventory).
    pub fn character_items(&self, account: &str, character: &str) -> Result<CharacterInventory, NetError> {
        let account = normalize_account_name(account);
        if account.is_empty() || character.trim().is_empty() {
            return Err(NetError::InvalidInput("account name and character name are required".into()));
        }
        let path = format!(
            "/character-window/get-items?accountName={}&character={}&realm={}",
            url_encode(&account),
            url_encode(character),
            url_encode(&self.realm)
        );
        let resp = self.send(CHARACTER_ENDPOINT, &path, "application/json")?;
        parse_character_items(&resp.body, character)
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
        self.fetch_selected(account, league, None, None, progress)
    }

    /// Like [`StashClient::fetch_all`] for chosen tabs only (their `index` values, in
    /// the order given). Indices the league does not have are ignored; if none
    /// exists the call fails with [`NetError::InvalidInput`].
    pub fn fetch_tabs(
        &self,
        account: &str,
        league: &str,
        tab_indices: &[u32],
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) -> Result<StashFetch, NetError> {
        if tab_indices.is_empty() {
            return Err(NetError::InvalidInput("no stash tabs were selected".into()));
        }
        self.fetch_selected(account, league, Some(tab_indices), None, progress)
    }

    /// [`fetch_tabs`](Self::fetch_tabs) when the tab list was read already: `listing` is
    /// the first tab's page as [`tab_page`](Self::tab_page) gives it with the tab list.
    /// Its items count when that tab is wanted, and no request is spent on the list again.
    pub fn fetch_tabs_listed(
        &self,
        account: &str,
        league: &str,
        listing: StashPage,
        tab_indices: &[u32],
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) -> Result<StashFetch, NetError> {
        if tab_indices.is_empty() {
            return Err(NetError::InvalidInput("no stash tabs were selected".into()));
        }
        self.fetch_selected(account, league, Some(tab_indices), Some(listing), progress)
    }

    fn fetch_selected(
        &self,
        account: &str,
        league: &str,
        selection: Option<&[u32]>,
        listing: Option<StashPage>,
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) -> Result<StashFetch, NetError> {
        let (first_index, first) = match listing {
            Some(page) => (0, page),
            None => {
                let index = selection.and_then(|s| s.first().copied()).unwrap_or(0);
                (index, self.tab_page(account, league, index, true)?)
            }
        };
        let mut out = StashFetch { tabs: first.tabs, ..Default::default() };
        let mut remaining: Vec<u32> = match selection {
            None => out.tabs.iter().map(|t| t.index).collect(),
            Some(sel) => {
                let mut wanted: Vec<u32> = Vec::new();
                for i in sel {
                    if out.tabs.iter().any(|t| t.index == *i) && !wanted.contains(i) {
                        wanted.push(*i);
                    }
                }
                if wanted.is_empty() {
                    return Err(NetError::InvalidInput("none of the selected stash tabs exists in this league".into()));
                }
                wanted
            }
        };
        out.requested = remaining.clone();
        let mut go_on = true;
        // The first tab came with the list; when it is not a wanted tab its items are dropped.
        if let Some(pos) = remaining.iter().position(|i| *i == first_index) {
            remaining.remove(pos);
            go_on = self.record(&mut out, first_index, first.items, first.layout, progress);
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

    fn record(
        &self,
        out: &mut StashFetch,
        index: u32,
        items: Vec<StashItem>,
        layout: Option<TabLayout>,
        progress: &mut dyn FnMut(&StashProgress) -> bool,
    ) -> bool {
        out.fetched.push(index);
        let count = items.len();
        if let Some(l) = layout {
            out.layouts.retain(|x| x.0 != index);
            out.layouts.push((index, l));
        }
        if count == 0 && out.tabs.iter().any(|t| t.index == index && t.is_unreadable_kind()) && !out.unreadable.contains(&index) {
            out.unreadable.push(index);
        }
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
                Ok(page) => go_on = self.record(out, index, page.items, page.layout, progress),
                Err(e) => {
                    out.stopped = Some(StashStop { retry_after: e.retry_after(), error: Some(e), remaining: remaining[pos..].to_vec() });
                    return;
                }
            }
        }
    }
}

/// A priced stash entry: one item, or identical items of one tab merged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// Tab the items are in ([`CHARACTER_TAB`] for character items).
    pub tab_index: u32,
    /// How much to trust the price ([`Confidence::Low`] when the variant was a guess).
    pub confidence: Confidence,
    /// poe.ninja type the price came from (`UniqueArmour`, `ClusterJewel`, `Map`).
    #[serde(default)]
    pub category: String,
    /// The variant that was priced (`4 Flasks`, `8 passives`, `1/20c`), when the entry has one.
    #[serde(default)]
    pub variant: Option<String>,
    /// Link count the price is for (5 or 6), when it mattered.
    #[serde(default)]
    pub links: Option<u8>,
    /// `true` when poe.ninja lists several differently priced variants and nothing
    /// on the item told them apart; the price is then that of the plain or most
    /// listed variant.
    #[serde(default)]
    pub ambiguous: bool,
    /// Character the items are on, for character items.
    #[serde(default)]
    pub character: Option<String>,
}

/// An item [`value_items`] could not price. Nothing is dropped: every such item is listed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnvaluedItem {
    /// Display name.
    pub name: String,
    /// Base type.
    pub base_type: String,
    /// Tab the item is in.
    pub tab_index: u32,
    /// Stack size (1 for single items).
    pub count: u32,
    /// Why there is no price.
    pub reason: Unpriced,
    /// The character carrying it, for items read from characters.
    #[serde(default)]
    pub character: Option<String>,
}

/// Result of [`value_items`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Valuation {
    /// Priced entries, most valuable first.
    pub items: Vec<ValuedItem>,
    /// Sum of all entries in Chaos Orbs.
    pub total_chaos: f64,
    /// Number of items without an index price. They count as zero; see
    /// [`Valuation::unvalued_by_reason`] for what they are.
    pub unvalued: usize,
    /// Every item without a price, in input order.
    pub unvalued_items: Vec<UnvaluedItem>,
    /// Price types the index was missing when the items were valued
    /// ([`PriceIndex::missing_types`]): items of those kinds could not be priced
    /// even though poe.ninja normally lists them.
    pub missing_price_types: Vec<String>,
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

    /// How many items are unpriced for each reason, most frequent first.
    pub fn unvalued_by_reason(&self) -> Vec<(Unpriced, usize)> {
        let mut counts: Vec<(Unpriced, usize)> = Vec::new();
        for u in &self.unvalued_items {
            match counts.iter_mut().find(|c| c.0 == u.reason) {
                Some(c) => c.1 += 1,
                None => counts.push((u.reason, 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts
    }

    /// Entries whose price is a guess between variants.
    pub fn ambiguous(&self) -> impl Iterator<Item = &ValuedItem> {
        self.items.iter().filter(|i| i.ambiguous)
    }
}

/// Values stash items against a price index with [`PriceIndex::price_item`].
///
/// Priced: currency, fragments, cards and every other stackable (per unit times
/// stack size); identified uniques including relic / foil ones, with the variant
/// chosen from links and the item's own modifiers; gems by level, quality and
/// corruption (closest variant); cluster jewels by enchantment, passive count and
/// item level; maps by tier (also blighted and blight-ravaged). Identical entries
/// of one tab are merged.
///
/// Not priced, and listed in [`Valuation::unvalued_items`] with the reason: rare
/// and magic gear (poe.ninja has no prices for them), unidentified uniques, and
/// anything missing from the index.
pub fn value_items(items: &[StashItem], prices: &PriceIndex) -> Valuation {
    /// Stacks merge when tab, character, name, base, variant and unit price all agree.
    type MergeKey = (u32, Option<String>, String, String, Option<String>, u64);
    let mut merged: Vec<ValuedItem> = Vec::new();
    let mut slots: HashMap<MergeKey, usize> = HashMap::new();
    let mut unvalued_items = Vec::new();
    for item in items {
        let count = item.stack_size.unwrap_or(1).max(1);
        let priced = prices.price_item(&item.priced()).and_then(|m| {
            // poe.ninja writes 0 where it has no price: that is not a price of nothing.
            let chaos = m.entry.value.chaos.filter(|c| c.is_finite() && *c > 0.0).ok_or(Unpriced::NotListed)?;
            Ok((m, chaos))
        });
        let (m, unit_chaos) = match priced {
            Ok(p) => p,
            Err(reason) => {
                unvalued_items.push(UnvaluedItem {
                    name: item.display_name().to_string(),
                    base_type: item.base_type.clone(),
                    tab_index: item.tab_index,
                    count,
                    reason,
                    character: item.character.clone(),
                });
                continue;
            }
        };
        let name = item.display_name().to_string();
        let key =
            (item.tab_index, item.character.clone(), name.to_lowercase(), item.base_type.to_lowercase(), m.entry.variant.clone(), unit_chaos.to_bits());
        match slots.get(&key) {
            Some(i) => merged[*i].count = merged[*i].count.saturating_add(count),
            None => {
                slots.insert(key, merged.len());
                merged.push(ValuedItem {
                    name,
                    base_type: item.base_type.clone(),
                    icon: item.icon.clone().or_else(|| m.entry.icon.clone()),
                    count,
                    unit_chaos,
                    total_chaos: 0.0,
                    tab_index: item.tab_index,
                    confidence: if m.ambiguous { Confidence::Low } else { m.entry.confidence },
                    category: m.entry.category.clone(),
                    variant: m.entry.variant.clone(),
                    links: m.entry.links,
                    ambiguous: m.ambiguous,
                    character: item.character.clone(),
                });
            }
        }
    }
    for v in &mut merged {
        v.total_chaos = v.unit_chaos * f64::from(v.count);
    }
    merged.sort_by(|a, b| b.total_chaos.total_cmp(&a.total_chaos).then_with(|| a.name.cmp(&b.name)).then(a.tab_index.cmp(&b.tab_index)));
    let total_chaos = merged.iter().map(|v| v.total_chaos).sum();
    Valuation { items: merged, total_chaos, unvalued: unvalued_items.len(), unvalued_items, missing_price_types: prices.missing_types.clone() }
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
    rows.extend(sums.into_iter().map(|(i, v)| (i, if i == CHARACTER_TAB { "Characters".to_string() } else { format!("Tab {}", u64::from(i) + 1) }, v)));
    rows.sort_by_key(|r| r.0);
    rows.into_iter().map(|(_, name, value)| (name, value)).collect()
}

/// One point of the stash value history the app persists.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// The most valuable entries (kept for older readers; `items` has all of them).
    pub top: Vec<ValuedItem>,
    /// Every priced entry, most valuable first.
    #[serde(default)]
    pub items: Vec<ValuedItem>,
    /// Account the stash belongs to (`Name#1234`), so histories of two accounts never mix.
    #[serde(default)]
    pub account: Option<String>,
    /// `true` when the snapshot does not cover everything that was asked for: the
    /// download stopped early, or some tabs cannot be read. Its total is a lower
    /// bound and must not be compared with complete snapshots.
    #[serde(default)]
    pub partial: bool,
    /// Names of the tabs that were asked for but not downloaded.
    #[serde(default)]
    pub missing_tabs: Vec<String>,
    /// Names of the tabs whose items the endpoint does not return (map / unique tabs).
    #[serde(default)]
    pub unreadable_tabs: Vec<String>,
    /// Names of the tabs the snapshot covers. Two snapshots are only comparable when
    /// they cover the same tabs.
    #[serde(default)]
    pub covered_tabs: Vec<String>,
    /// Number of items without a price.
    #[serde(default)]
    pub unvalued: usize,
    /// Unpriced items per reason.
    #[serde(default)]
    pub unvalued_by_reason: Vec<(Unpriced, usize)>,
    /// When the prices used were downloaded (Unix seconds).
    #[serde(default)]
    pub prices_fetched_at: Option<u64>,
    /// Chaos per Divine at the time, so old snapshots can be re-read in either currency.
    #[serde(default)]
    pub chaos_per_divine: Option<f64>,
    /// What the gems socketed in other items are worth (part of the total); `None` for
    /// snapshots taken before such gems were valued.
    #[serde(default)]
    pub socketed_chaos: Option<f64>,
}

/// Relative size below which a value difference between two snapshots is rounding, not a change.
const SNAPSHOT_NOISE: f64 = 1e-9;

/// How one kind of item changed between two snapshots; see [`StashSnapshot::changes_since`].
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotChange {
    /// Item name.
    pub name: String,
    /// Variant, when the entry has one.
    pub variant: Option<String>,
    /// Units gained (positive) or lost (negative).
    pub count_change: i64,
    /// Value gained or lost in Chaos Orbs (includes price movement).
    pub chaos_change: f64,
}

impl StashSnapshot {
    /// Snapshot of a valuation taken now. `top_n` limits only the legacy `top` list;
    /// `items` always keeps every entry. The snapshot is marked complete; use
    /// [`StashSnapshot::from_fetch`] when the download it came from is at hand.
    pub fn new(league: &str, valuation: &Valuation, tabs: &[StashTab], rates: &Rates, top_n: usize) -> Self {
        Self {
            taken_at: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            league: league.to_string(),
            total_chaos: valuation.total_chaos,
            total_divine: valuation.total_divine(rates),
            tabs: valuation.tab_subtotals(tabs),
            top: valuation.items.iter().take(top_n).cloned().collect(),
            items: valuation.items.clone(),
            covered_tabs: tabs.iter().map(|t| t.name.clone()).collect(),
            unvalued: valuation.unvalued,
            unvalued_by_reason: valuation.unvalued_by_reason(),
            chaos_per_divine: rates.chaos_per_divine(),
            ..Default::default()
        }
    }

    /// Snapshot of what a download produced, valued against `prices`. Records the
    /// account, which tabs it covers, and whether it is partial (stopped early,
    /// unreadable tabs) so partial totals are never mistaken for complete ones.
    pub fn from_fetch(account: &str, league: &str, fetch: &StashFetch, prices: &PriceIndex) -> Self {
        let valuation = value_items(&fetch.items, prices);
        let covered: Vec<StashTab> = fetch.tabs.iter().filter(|t| fetch.fetched.contains(&t.index)).cloned().collect();
        let mut snap = Self::new(league, &valuation, &covered, &prices.rates, 40);
        snap.account = Some(normalize_account_name(account)).filter(|a| !a.is_empty());
        snap.partial = fetch.is_partial();
        snap.missing_tabs = fetch.missing_tabs().into_iter().map(|t| t.name.clone()).collect();
        snap.unreadable_tabs = fetch.unreadable_tabs().into_iter().map(|t| t.name.clone()).collect();
        snap.prices_fetched_at = Some(prices.fetched_at);
        let socketed: Vec<StashItem> = fetch.items.iter().filter(|i| i.socketed).cloned().collect();
        snap.socketed_chaos = Some(if socketed.is_empty() { 0.0 } else { value_items(&socketed, prices).total_chaos });
        snap
    }

    /// Whether one snapshot counts gems socketed in other items and the other, taken before
    /// they were valued, would have left them out: the difference would look like a gain.
    pub fn socketed_gems_differ(&self, other: &StashSnapshot) -> bool {
        let counted = |s: &StashSnapshot| s.socketed_chaos.is_some_and(|v| v > 0.0);
        (self.socketed_chaos.is_none() && counted(other)) || (other.socketed_chaos.is_none() && counted(self))
    }

    /// Whether two snapshots describe the same thing and may be put on one chart or
    /// subtracted: same league, same account, both complete, same tabs covered, and socketed
    /// gems either counted by both or worth nothing.
    pub fn is_comparable_with(&self, other: &StashSnapshot) -> bool {
        !self.partial
            && !other.partial
            && self.league == other.league
            && self.account == other.account
            && self.covered_tabs == other.covered_tabs
            && !self.socketed_gems_differ(other)
    }

    /// What changed since an earlier snapshot, biggest value change first.
    /// `None` when the two are not comparable (see [`StashSnapshot::is_comparable_with`]).
    pub fn changes_since(&self, earlier: &StashSnapshot) -> Option<Vec<SnapshotChange>> {
        if !self.is_comparable_with(earlier) {
            return None;
        }
        // Count change, value change, and the value that went into the sum (its scale).
        let mut sums: HashMap<(String, Option<String>), (i64, f64, f64)> = HashMap::new();
        for (items, sign) in [(&self.items, 1.0), (&earlier.items, -1.0)] {
            for i in items {
                let e = sums.entry((i.name.clone(), i.variant.clone())).or_default();
                e.0 += sign as i64 * i64::from(i.count);
                e.1 += sign * i.total_chaos;
                e.2 += i.total_chaos.abs();
            }
        }
        // A value that only moved by rounding is no change: amounts that went through a saved
        // file, or were added up in another order, can differ in their last digits. A price
        // that really moved does so by far more than a billionth of the amount.
        let noise = |scale: f64| scale * SNAPSHOT_NOISE + 1e-9;
        let mut out: Vec<SnapshotChange> = sums
            .into_iter()
            .filter(|(_, (n, c, scale))| *n != 0 || c.abs() > noise(*scale))
            .map(|((name, variant), (count_change, chaos_change, scale))| SnapshotChange { name, variant, count_change, chaos_change: if chaos_change.abs() > noise(scale) { chaos_change } else { 0.0 } })
            .collect();
        out.sort_by(|a, b| b.chaos_change.abs().total_cmp(&a.chaos_change.abs()).then_with(|| a.name.cmp(&b.name)));
        Some(out)
    }
}

/// The snapshots of a history that can share a chart with `reference` (usually the
/// newest one): same account, league and tabs, and not partial.
pub fn comparable_snapshots<'a>(history: &'a [StashSnapshot], reference: &StashSnapshot) -> Vec<&'a StashSnapshot> {
    history.iter().filter(|s| s.is_comparable_with(reference)).collect()
}

/// Trims a history (oldest first) so that each account-and-league pair keeps its
/// newest `per_series` snapshots. A cap over the whole list would let one busy
/// league push another league's history out.
pub fn cap_history_per_series(history: &mut Vec<StashSnapshot>, per_series: usize) {
    let mut seen: HashMap<(Option<String>, String), usize> = HashMap::new();
    let mut keep = vec![false; history.len()];
    for (i, s) in history.iter().enumerate().rev() {
        let n = seen.entry((s.account.clone(), s.league.clone())).or_default();
        if *n < per_series {
            *n += 1;
            keep[i] = true;
        }
    }
    let mut it = keep.into_iter();
    history.retain(|_| it.next().unwrap_or(false));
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

    #[test]
    fn character_answers_do_not_spend_or_free_the_stash_budget() {
        let clock = Arc::new(FakeClock::default());
        let l = RateLimiter::with_clock(LimiterConfig { mode: LimitMode::Refuse, hit_margin: 2, time_margin: Duration::ZERO }, clock);
        seed_stash_defaults(&l);
        for _ in 0..28 {
            l.acquire(STASH_ENDPOINT).unwrap();
        }
        assert!(l.acquire(STASH_ENDPOINT).is_err(), "30 a minute, less the margin of 2");
        let headers = [("X-Rate-Limit-Policy", "backend-character-request-limit"), ("X-Rate-Limit-Rules", "Ip"), ("X-Rate-Limit-Ip", "30:60:120"), ("X-Rate-Limit-Ip-State", "1:60:0")];
        let resp = HttpResponse { status: 200, headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: String::new() };
        l.acquire(CHARACTER_ENDPOINT).unwrap();
        l.update(CHARACTER_ENDPOINT, &resp);
        assert!(l.acquire(STASH_ENDPOINT).is_err(), "the stash's budget is still spent");
        assert!(l.acquire(CHARACTER_ENDPOINT).is_ok(), "the characters have their own");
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
            hidden: false,
            selected: false,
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
        // Neither Cloudflare nor maintenance signs anyone out.
        mock.push(403, &[("cf-mitigated", "challenge")], "");
        assert!(matches!(c.tab_page("a#0001", "Standard", 0, true), Err(NetError::Http { status: 403, .. })));
        mock.push(302, &[("Location", "https://www.pathofexile.com/maintenance")], "");
        assert!(matches!(c.tab_page("a#0001", "Standard", 0, true), Err(NetError::Http { status: 302, .. })));
        mock.push(200, &[], MY_ACCOUNT);
        assert_eq!(c.session_over(), Some(false));
        mock.push(401, &[], "");
        assert_eq!(c.session_over(), Some(true));
        mock.push(503, &[], "");
        assert_eq!(c.session_over(), None);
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
    fn gems_socketed_in_an_item_are_valued_where_the_item_is() {
        let gem = r#"{"w":1,"h":1,"typeLine":"Empower Support","baseType":"Empower Support","identified":true,"frameType":4,"x":0,"y":0,"socket":2,
            "properties":[{"name":"Level","values":[["3",0]]}],"corrupted":true}"#;
        let page = format!(r#"{{"items":[{{"w":2,"h":3,"name":"Gloom Shell","typeLine":"Vaal Regalia","baseType":"Vaal Regalia","identified":true,
            "frameType":2,"x":4,"y":5,"inventoryId":"Stash3","sockets":[{{"group":0}},{{"group":0}},{{"group":0}}],"socketedItems":[{gem},"junk"]}}]}}"#);
        let items = parse_stash_page(&page, 2).unwrap().items;
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].type_line.as_str(), items[0].links), ("Vaal Regalia", Some(3)));
        let emp = &items[1];
        assert_eq!((emp.type_line.as_str(), emp.gem_level, emp.tab_index, emp.x, emp.y), ("Empower Support", Some(3), 2, 4, 5));
        assert_eq!(emp.inventory_id.as_deref(), Some("Stash3"));
        assert!(!items[0].socketed && emp.socketed);
        let v = value_items(&items, &prices());
        assert_eq!((v.items.len(), v.unvalued, v.total_chaos), (1, 1, 30.0));
        // A snapshot says what the socketed gems come to, so it is never compared with one that
        // left them out: the difference would look like a gain.
        let fetch = StashFetch { items: items.clone(), ..Default::default() };
        let snap = StashSnapshot::from_fetch("A#0001", "Standard", &fetch, &prices());
        assert_eq!(snap.socketed_chaos, Some(30.0));
        let older = StashSnapshot { socketed_chaos: None, ..snap.clone() };
        assert!(snap.is_comparable_with(&snap.clone()) && !snap.is_comparable_with(&older) && !older.is_comparable_with(&snap));
        let plain = StashSnapshot { socketed_chaos: Some(0.0), ..snap.clone() };
        assert!(plain.is_comparable_with(&older));

        // So are gems in what a character wears.
        let character = format!(r#"{{"character":{{"name":"Hero","league":"Standard"}},"items":[{{"w":2,"h":3,"typeLine":"Vaal Regalia",
            "baseType":"Vaal Regalia","identified":true,"frameType":2,"inventoryId":"BodyArmour","socketedItems":[{gem}]}}]}}"#);
        let carried = parse_character_items(&character, "Hero").unwrap().items;
        assert_eq!(carried.iter().map(|i| (i.type_line.as_str(), i.character.as_deref())).collect::<Vec<_>>(),
            vec![("Vaal Regalia", Some("Hero")), ("Empower Support", Some("Hero"))]);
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
    // ---- Special tabs, variants and characters ----
    // Hand-written from the shapes named in the module documentation (no login was
    // available); the prices they are valued against are real poe.ninja recordings.
    const SPECIAL0: &str = include_str!("../../../testdata/net/stash_poe1_special_tab0.json");
    const SPECIAL_MAP: &str = include_str!("../../../testdata/net/stash_poe1_special_tab1_map.json");
    const SPECIAL_UNIQUE: &str = include_str!("../../../testdata/net/stash_poe1_special_tab2_unique.json");
    const SPECIAL_QUAD: &str = include_str!("../../../testdata/net/stash_poe1_special_tab3_quad.json");
    const SPECIAL_EMPTY: &str = include_str!("../../../testdata/net/stash_poe1_special_tab4_empty.json");
    const CHARACTERS: &str = include_str!("../../../testdata/net/stash_characters.json");
    const CHARACTER_ITEMS: &str = include_str!("../../../testdata/net/stash_character_items.json");

    fn covens_prices() -> PriceIndex {
        let mut idx = PriceIndex::new(Game::Poe1, "Covens");
        idx.add_exchange_overview("Currency", include_str!("../../../testdata/net/ninja_poe1_exchange_currency_covens.json")).unwrap();
        for (kind, json) in [
            ("Map", include_str!("../../../testdata/net/ninja_poe1_item_map.json")),
            ("BlightedMap", include_str!("../../../testdata/net/ninja_poe1_item_blightedmap.json")),
            ("ClusterJewel", include_str!("../../../testdata/net/ninja_poe1_item_clusterjewel.json")),
            ("UniqueAccessory", include_str!("../../../testdata/net/ninja_poe1_item_uniqueaccessory.json")),
            ("ForbiddenJewel", include_str!("../../../testdata/net/ninja_poe1_item_forbiddenjewel.json")),
            ("UniqueArmour", include_str!("../../../testdata/net/ninja_poe1_item_uniquearmour_foil.json")),
        ] {
            idx.add_item_overview(kind, json).unwrap();
        }
        idx.missing_types = vec!["Scarab".into()];
        idx
    }

    #[test]
    fn tab_types_layouts_and_flags() {
        let page = parse_stash_page(SPECIAL0, 0).unwrap();
        let kinds: Vec<(&str, String, Option<u32>)> = page.tabs.iter().map(|t| (t.kind.as_str(), t.kind_label(), t.grid_size())).collect();
        assert_eq!(kinds, vec![
            ("CurrencyStash", "Currency".to_string(), None),
            ("MapStash", "Map".to_string(), None),
            ("UniqueStash", "Unique".to_string(), None),
            ("QuadStash", "Quad".to_string(), Some(24)),
            ("PremiumStash", "Premium".to_string(), Some(12)),
        ]);
        assert!(page.tabs[3].is_quad() && page.tabs[3].is_grid() && !page.tabs[0].is_grid());
        assert!(page.tabs[1].is_unreadable_kind() && page.tabs[2].is_unreadable_kind() && !page.tabs[0].is_unreadable_kind());
        assert!(page.tabs[0].selected && !page.tabs[1].selected);
        assert!(page.tabs[4].hidden && !page.tabs[0].hidden);
        // The currency tab's fixed slots.
        let layout = page.layout.as_ref().unwrap();
        assert_eq!((layout.kind.as_str(), layout.slots.len()), ("currencyLayout", 30));
        assert_eq!(layout.slots.iter().map(|s| s.key.as_str()).take(3).collect::<Vec<_>>(), vec!["0", "1", "2"]);
        let mirror = page.items.iter().find(|i| i.type_line == "Mirror of Kalandra").unwrap();
        let slot = layout.slot_of(mirror).unwrap();
        assert_eq!((slot.key.as_str(), slot.scale, slot.hidden), ("29", Some(0.7), true));
        assert!(layout.slot_of(&page.items[0]).unwrap().x > 100.0);
        assert!(layout.raw.get("29").is_some());
        assert!(!page.quad_layout);
        // Layouts with a nested `layout` and with sections.
        let map = parse_stash_page(SPECIAL_MAP, 1).unwrap();
        let l = map.layout.unwrap();
        assert_eq!((l.kind.as_str(), l.slots.len(), l.slots[0].section.as_deref()), ("mapLayout", 2, Some("Atlas")));
        let uniq = parse_stash_page(SPECIAL_UNIQUE, 2).unwrap().layout.unwrap();
        assert_eq!((uniq.slots.len(), uniq.slots[0].section.as_deref(), uniq.slots[0].h), (1, Some("flask"), 2.0));
        let quad = parse_stash_page(SPECIAL_QUAD, 3).unwrap();
        assert!(quad.quad_layout && quad.layout.is_none());
        assert_eq!(quad.items.last().map(|i| (i.x, i.y)), Some((23, 23)));
    }

    #[test]
    fn items_keep_mods_influences_and_notes() {
        let items = parse_stash_page(SPECIAL_QUAD, 3).unwrap().items;
        let hh = items.iter().find(|i| i.name == "Foulborn Headhunter").unwrap();
        let mods = hh.mod_lines();
        assert!(mods.contains(&"Culling Strike".to_string()) && mods.contains(&"+33 to maximum Life".to_string()), "{mods:?}");
        assert_eq!(hh.inventory_id.as_deref(), Some("Stash4"));
        let foil = items.iter().find(|i| i.frame_type == FRAME_FOIL).unwrap();
        assert_eq!(foil.influences(), ["shaper".to_string()]);
        assert_eq!(foil.links, Some(6));
        let rare = items.iter().find(|i| i.name == "Dread Shell").unwrap();
        assert_eq!(rare.note(), Some("~price 5 chaos"));
        let jewel = items.iter().find(|i| i.base_type == "Large Cluster Jewel").unwrap();
        assert!(jewel.mod_lines().iter().any(|l| l.contains("Added Small Passive Skills grant")));
        assert!(items.iter().find(|i| i.name == "Forbidden Flesh").unwrap().corrupted);
        // The whole item survives a snapshot's disk format.
        let back: StashItem = serde_json::from_str(&serde_json::to_string(hh).unwrap()).unwrap();
        assert_eq!(back.mod_lines(), mods);
    }

    #[test]
    fn values_variants_cluster_jewels_and_maps() {
        let prices = covens_prices();
        let items = parse_stash_page(SPECIAL_QUAD, 3).unwrap().items;
        let v = value_items(&items, &prices);
        let find = |name: &str| v.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("{name} not valued: {:?}", v.unvalued_items));
        let mb = find("Mageblood");
        assert_eq!((mb.unit_chaos, mb.variant.as_deref(), mb.ambiguous, mb.category.as_str()), (60025.0, Some("4 Flasks"), false, "UniqueAccessory"));
        let hh = find("Foulborn Headhunter");
        assert_eq!((hh.unit_chaos, hh.variant.as_deref()), (227432.0, Some("Culling Strike")));
        let jewel = find("Blight Spark");
        assert_eq!((jewel.unit_chaos, jewel.variant.as_deref(), jewel.category.as_str()), (20.0, Some("8 passives"), "ClusterJewel"));
        let maps = find("Map (Tier 16)");
        assert_eq!((maps.count, maps.unit_chaos, maps.total_chaos), (2, 3.0, 6.0));
        assert_eq!(find("Blighted Map (Tier 16)").unit_chaos, 10.0);
        assert_eq!(find("Forbidden Flesh").unit_chaos, 82872.0);
        // Foil and normal copies of one unique are separate entries at separate prices.
        let guises: Vec<(f64, Option<u8>)> = v.items.iter().filter(|i| i.name == "Doppelgänger Guise").map(|i| (i.unit_chaos, i.links)).collect();
        assert_eq!(guises, vec![(1454.0, Some(6)), (1038.0, None)]);
        // No modifier on the Impresence says which element it is: priced, but marked.
        let imp = find("Impresence");
        assert!(imp.ambiguous);
        assert_eq!(imp.confidence, Confidence::Low);
        assert_eq!(v.ambiguous().count(), 1);
        assert_eq!(find("Divine Orb").count, 2);
        // The rare is the only thing without a price, and the reason is given.
        assert_eq!(v.unvalued, 1);
        assert_eq!(v.unvalued_items[0].name, "Dread Shell");
        assert_eq!(v.unvalued_by_reason(), vec![(Unpriced::RareGear, 1)]);
        assert_eq!(v.missing_price_types, vec!["Scarab".to_string()]);
        assert_eq!(v.items.len() + v.unvalued, items.len() - 1); // two maps merged
    }

    fn special_client() -> (Arc<MockTransport>, StashClient) {
        let mock = Arc::new(MockTransport::default());
        let c = client(&mock, limiter(&[], 5).0);
        (mock, c)
    }

    #[test]
    fn unreadable_tabs_make_the_fetch_partial() {
        let (mock, c) = special_client();
        for body in [SPECIAL0, SPECIAL_MAP, SPECIAL_UNIQUE, SPECIAL_QUAD, SPECIAL_EMPTY] {
            mock.push(200, &[], body);
        }
        let fetch = c.fetch_all("Wanderer#4821", "Covens", &mut |_| true).unwrap();
        assert!(fetch.is_complete());
        assert_eq!(fetch.requested, vec![0, 1, 2, 3, 4]);
        // The map and unique tabs came back without items: unknown, not empty.
        assert_eq!(fetch.unreadable, vec![1, 2]);
        assert_eq!(fetch.unreadable_tabs().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Maps", "Uniques"]);
        assert!(fetch.is_partial());
        assert!(fetch.missing_tabs().is_empty());
        // An ordinary empty tab is just empty.
        assert!(!fetch.unreadable.contains(&4));
        assert_eq!(fetch.layout(0).unwrap().kind, "currencyLayout");
        assert_eq!(fetch.layout(1).unwrap().kind, "mapLayout");
        assert!(fetch.layout(3).is_none());

        let prices = covens_prices();
        let snap = StashSnapshot::from_fetch("Wanderer-4821", "Covens", &fetch, &prices);
        assert!(snap.partial);
        assert_eq!(snap.unreadable_tabs, vec!["Maps", "Uniques"]);
        assert_eq!(snap.account.as_deref(), Some("Wanderer#4821"));
        assert_eq!(snap.covered_tabs.len(), 5);
        assert_eq!(snap.prices_fetched_at, Some(prices.fetched_at));
        assert!((snap.chaos_per_divine.unwrap() - 1.0 / 0.004814).abs() < 1e-6);
        // Every entry is kept, not only the most valuable ones.
        assert_eq!(snap.items.len(), value_items(&fetch.items, &prices).items.len());
        assert!(snap.items.len() > 10);
        assert_eq!(snap.unvalued_by_reason, vec![(Unpriced::RareGear, 1)]);
        let back: StashSnapshot = serde_json::from_str(&serde_json::to_string(&snap).unwrap()).unwrap();
        assert_eq!((back.partial, back.items.len(), back.unreadable_tabs.len(), back.account), (true, snap.items.len(), 2, snap.account.clone()));
        // A snapshot written before these fields existed still loads, as complete.
        let old: StashSnapshot = serde_json::from_str(r#"{"taken_at":1,"league":"Standard","total_chaos":5.0,"total_divine":null,"tabs":[["$",5.0]],"top":[]}"#).unwrap();
        assert!(!old.partial && old.items.is_empty() && old.account.is_none());
    }

    #[test]
    fn selected_tabs_only() {
        let (mock, c) = special_client();
        mock.push(200, &[], &SPECIAL_QUAD.replacen("\"numTabs\": 5,", &format!("\"numTabs\": 5, \"tabs\": {},", serde_json::from_str::<Value>(SPECIAL0).unwrap()["tabs"]), 1));
        mock.push(200, &[], SPECIAL0);
        let mut seen = Vec::new();
        let fetch = c
            .fetch_tabs("Wanderer#4821", "Covens", &[3, 0, 3, 99], &mut |p| {
                seen.push((p.done, p.total, p.tab.name.clone()));
                true
            })
            .unwrap();
        assert_eq!(fetch.requested, vec![3, 0]);
        assert_eq!(fetch.fetched, vec![3, 0]);
        assert_eq!(fetch.tabs.len(), 5);
        assert!(fetch.is_complete() && !fetch.is_partial());
        assert_eq!(seen.iter().map(|s| s.2.as_str()).collect::<Vec<_>>(), vec!["Sell", "$"]);
        let urls: Vec<String> = mock.sent().iter().map(|r| r.url.rsplit_once("&tabs=").unwrap().1.to_string()).collect();
        assert_eq!(urls, vec!["1&tabIndex=3", "0&tabIndex=0"]);
        assert_eq!(fetch.items.iter().filter(|i| i.tab_index == 3).count(), 12);
        assert_eq!(fetch.items.iter().filter(|i| i.tab_index == 0).count(), 3);
        // The snapshot covers exactly the chosen tabs.
        let snap = StashSnapshot::from_fetch("Wanderer#4821", "Covens", &fetch, &covens_prices());
        assert!(!snap.partial);
        assert_eq!(snap.covered_tabs, vec!["$", "Sell"]);

        // With the tab list read already, the first tab is not asked for again.
        let listing = parse_stash_page(SPECIAL0, 0).unwrap();
        let before = mock.sent().len();
        mock.push(200, &[], SPECIAL_QUAD);
        let fetch = c.fetch_tabs_listed("Wanderer#4821", "Covens", listing, &[3, 0], &mut |_| true).unwrap();
        assert_eq!((fetch.fetched.clone(), fetch.tabs.len()), (vec![0, 3], 5));
        assert!(fetch.is_complete());
        let urls: Vec<String> = mock.sent()[before..].iter().map(|r| r.url.rsplit_once("&tabs=").unwrap().1.to_string()).collect();
        assert_eq!(urls, vec!["0&tabIndex=3"]);
        assert_eq!(fetch.items.iter().filter(|i| i.tab_index == 0).count(), 3);

        assert!(matches!(c.fetch_tabs("a#0001", "Covens", &[], &mut |_| true), Err(NetError::InvalidInput(_))));
        mock.push(200, &[], SPECIAL0);
        assert!(matches!(c.fetch_tabs("a#0001", "Covens", &[77], &mut |_| true), Err(NetError::InvalidInput(_))));
        // A stop part-way leaves the chosen-but-missing tabs named.
        mock.push(200, &[], SPECIAL0);
        mock.push_err(NetError::Offline("down".into()));
        let cut = c.fetch_tabs("a#0001", "Covens", &[0, 3], &mut |_| true).unwrap();
        assert!(cut.is_partial());
        assert_eq!(cut.missing_tabs().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Sell"]);
        let snap = StashSnapshot::from_fetch("a#0001", "Covens", &cut, &covens_prices());
        assert!(snap.partial);
        assert_eq!(snap.missing_tabs, vec!["Sell"]);
    }

    #[test]
    fn only_like_snapshots_are_compared() {
        let prices = covens_prices();
        let tabs = parse_stash_page(SPECIAL0, 0).unwrap().tabs;
        let mut items = parse_stash_page(SPECIAL_QUAD, 3).unwrap().items;
        let fetch_of = |items: &[StashItem]| StashFetch { tabs: tabs.clone(), items: items.to_vec(), fetched: vec![3], requested: vec![3], ..Default::default() };
        let before = StashSnapshot::from_fetch("A#0001", "Covens", &fetch_of(&items), &prices);
        // One map sold, three Divine Orbs gained.
        let sold = items.iter().position(|i| i.type_line == "Map (Tier 16)").unwrap();
        items.remove(sold);
        items.iter_mut().find(|i| i.type_line == "Divine Orb").unwrap().stack_size = Some(5);
        let after = StashSnapshot::from_fetch("A#0001", "Covens", &fetch_of(&items), &prices);
        assert!(after.is_comparable_with(&before));
        let changes = after.changes_since(&before).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!((changes[0].name.as_str(), changes[0].count_change), ("Divine Orb", 3));
        assert!((changes[0].chaos_change - 3.0 * 207.7).abs() < 1e-6);
        assert_eq!((changes[1].name.as_str(), changes[1].count_change, changes[1].chaos_change), ("Map (Tier 16)", -1, -3.0));

        // A reading saved and loaded again is the same reading: nothing changed, in either
        // direction, whatever the file did to the last digit of an amount.
        let saved: StashSnapshot = serde_json::from_str(&serde_json::to_string(&after).unwrap()).unwrap();
        assert_eq!(saved.changes_since(&after).unwrap(), Vec::new());
        assert_eq!(after.changes_since(&saved).unwrap(), Vec::new());
        assert_eq!(saved.items.len(), after.items.len());
        for (a, b) in saved.items.iter().zip(&after.items) {
            assert_eq!(a.total_chaos.to_bits(), b.total_chaos.to_bits(), "{}: amounts survive the file exactly", a.name);
        }
        // The real changes are still there after the older reading went through a file.
        let before_saved: StashSnapshot = serde_json::from_str(&serde_json::to_string(&before).unwrap()).unwrap();
        let again = after.changes_since(&before_saved).unwrap();
        assert_eq!(again.iter().map(|c| (c.name.as_str(), c.count_change)).collect::<Vec<_>>(), vec![("Divine Orb", 3), ("Map (Tier 16)", -1)]);
        // Amounts that cannot be written exactly, large stacks split over many entries and
        // added up in another order: still no change, while a real price move still shows.
        let mut awkward = after.clone();
        let template = awkward.items[0].clone();
        awkward.items = (0..400u32)
            .map(|i| ValuedItem { name: format!("Thing {}", i % 7), variant: None, count: 1 + i % 3, total_chaos: (f64::from(i) * 0.1 + 0.2) * 12_345.678_9 / 3.0, ..template.clone() })
            .collect();
        let mut shuffled = awkward.clone();
        shuffled.items.reverse();
        shuffled.items.rotate_left(137);
        let shuffled: StashSnapshot = serde_json::from_str(&serde_json::to_string(&shuffled).unwrap()).unwrap();
        assert_eq!(shuffled.changes_since(&awkward).unwrap(), Vec::new(), "the same items in another order are not a change");
        let mut repriced = awkward.clone();
        repriced.items[3].total_chaos *= 1.000_01;
        let moved = repriced.changes_since(&awkward).unwrap();
        assert_eq!(moved.len(), 1, "a price that moved by a thousandth of a percent is a change");
        assert_eq!((moved[0].name.as_str(), moved[0].count_change), ("Thing 3", 0));

        // Another account, another league, other tabs or a partial read: not comparable.
        let other_account = StashSnapshot { account: Some("B#0002".into()), ..after.clone() };
        let other_league = StashSnapshot { league: "Standard".into(), ..after.clone() };
        let other_tabs = StashSnapshot { covered_tabs: vec!["$".into()], ..after.clone() };
        let partial = StashSnapshot { partial: true, ..after.clone() };
        for s in [&other_account, &other_league, &other_tabs, &partial] {
            assert!(!s.is_comparable_with(&before));
            assert!(s.changes_since(&before).is_none());
        }
        let mut history = vec![before.clone(), other_account, partial, other_league, after.clone()];
        {
            let usable = comparable_snapshots(&history, &after);
            assert_eq!(usable.len(), 2);
            assert!(std::ptr::eq(usable[0], &history[0]) && std::ptr::eq(usable[1], &history[4]));
        }
        // The cap is per account and league: three A/Covens snapshots become the newest
        // two, and the other series are untouched.
        cap_history_per_series(&mut history, 2);
        let series: Vec<(Option<&str>, &str, bool)> = history.iter().map(|s| (s.account.as_deref(), s.league.as_str(), s.partial)).collect();
        assert_eq!(series, vec![(Some("B#0002"), "Covens", false), (Some("A#0001"), "Covens", true), (Some("A#0001"), "Standard", false), (Some("A#0001"), "Covens", false)]);
        cap_history_per_series(&mut history, 0);
        assert!(history.is_empty());
    }

    #[test]
    fn characters_and_what_they_carry() {
        let (mock, c) = special_client();
        mock.push(200, &[], CHARACTERS);
        let chars = c.characters().unwrap();
        assert_eq!(mock.sent()[0].url, "https://www.pathofexile.com/character-window/get-characters?realm=pc");
        assert_eq!(chars.len(), 2);
        assert_eq!((chars[0].name.as_str(), chars[0].league.as_str(), chars[0].class.as_str(), chars[0].level, chars[0].last_active), ("Wander_Arrow", "Covens", "Deadeye", 96, true));
        assert_eq!((chars[0].class_id, chars[0].ascendancy_class, chars[0].experience), (Some(2), Some(2), Some(3_190_575_767)));
        assert_eq!(chars[0].extra.get("pinnable"), Some(&Value::Bool(true)));
        assert!(!chars[1].last_active);

        mock.push(200, &[], CHARACTER_ITEMS);
        let inv = c.character_items("Wanderer-4821", "Wander_Arrow").unwrap();
        assert_eq!(mock.sent()[1].url, "https://www.pathofexile.com/character-window/get-items?accountName=Wanderer%234821&character=Wander_Arrow&realm=pc");
        assert!(mock.sent()[1].headers.contains(&("Cookie".to_string(), format!("POESESSID={SESSION}"))));
        assert_eq!(inv.character.as_ref().unwrap().level, 96);
        assert_eq!(inv.items.len(), 3);
        assert!(inv.items.iter().all(|i| i.tab_index == CHARACTER_TAB && i.character.as_deref() == Some("Wander_Arrow")));
        assert_eq!(inv.items[0].inventory_id.as_deref(), Some("Belt"));
        // Character items are valued like stash items and show up under their own heading.
        let v = value_items(&inv.items, &covens_prices());
        assert_eq!(v.items.iter().map(|i| (i.name.as_str(), i.unit_chaos, i.count)).collect::<Vec<_>>(), vec![("Headhunter", 19939.0, 1), ("Divine Orb", 207.7, 4)]);
        assert_eq!(v.items[0].character.as_deref(), Some("Wander_Arrow"));
        assert_eq!(v.unvalued_by_reason(), vec![(Unpriced::RareGear, 1)]);
        assert_eq!(v.tab_subtotals(&[]), vec![("Characters".to_string(), 19939.0 + 4.0 * 207.7)]);

        assert!(matches!(c.character_items("", "x"), Err(NetError::InvalidInput(_))));
        assert!(matches!(c.character_items("a#0001", " "), Err(NetError::InvalidInput(_))));
        mock.push(403, &[], "");
        assert!(matches!(c.characters(), Err(NetError::SessionExpired)));
        assert!(matches!(parse_characters("false"), Err(NetError::Api { .. })));
        assert!(matches!(parse_characters(r#"{"error":{"code":1,"message":"Resource not found"}}"#), Err(NetError::Api { code: 1, .. })));
        assert!(matches!(parse_character_items("false", "x"), Err(NetError::Api { .. })));
        assert_eq!(parse_character_items(r#"{"items":[{"typeLine":"Chaos Orb","frameType":5}]}"#, "Fallback").unwrap().items[0].character.as_deref(), Some("Fallback"));
    }

    #[test]
    fn session_check_needs_no_league() {
        let (mock, c) = special_client();
        mock.push(200, &[], MY_ACCOUNT);
        assert_eq!(c.validate_session().unwrap().as_deref(), Some("Wanderer#4821"));
        assert_eq!(mock.sent()[0].url, "https://www.pathofexile.com/my-account");
        // The page loaded but names nobody: the session was not refused.
        mock.push(200, &[], "<html>account</html>");
        assert_eq!(c.validate_session().unwrap(), None);
        mock.push(401, &[], "");
        assert!(matches!(c.validate_session(), Err(NetError::SessionExpired)));
        mock.push(302, &[("Location", "/login")], "");
        assert!(matches!(c.validate_session(), Err(NetError::SessionExpired)));
        mock.push_err(NetError::Offline("down".into()));
        assert!(c.validate_session().unwrap_err().is_offline());
    }
}
