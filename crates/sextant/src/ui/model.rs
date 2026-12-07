//! Plain display data the engine hands to the views. Nothing here knows about the trade API or
//! the item parser: the engine translates, the views draw.

/// Item rarity / frame type, used for the title colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rarity {
    #[default]
    Normal,
    Magic,
    Rare,
    Unique,
    Gem,
    Currency,
    Card,
    Quest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Good,
    Warn,
    Bad,
    Info,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tag {
    pub text: String,
    pub tone: Tone,
}

impl Tag {
    pub fn new(text: impl Into<String>, tone: Tone) -> Tag {
        Tag { text: text.into(), tone }
    }
}

/// The header and inspect data of the item being looked at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemView {
    pub name: String,
    /// Base type line; empty when the name already is the base type.
    pub base: String,
    pub rarity: Rarity,
    /// Short facts under the title: item level, quality, corrupted, influences, sockets.
    pub tags: Vec<Tag>,
    /// Label → value rows on the inspect tab (armour, DPS, requirements...).
    pub props: Vec<(String, String)>,
    /// Modifier lines with tier information, for the inspect tab.
    pub mods: Vec<ModView>,
    /// Map / waystone warnings.
    pub warnings: Vec<WarningView>,
    /// External links: label → URL.
    pub links: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModView {
    pub text: String,
    /// `implicit`, `prefix`, `suffix`, `crafted`, `fractured`, `enchant`, `rune`, ...
    pub kind: String,
    /// `T1`, `T3`, or empty when unknown.
    pub tier: String,
    /// 0–1 position of the roll inside its range, when the advanced copy told us the range.
    pub roll: Option<f32>,
    /// The roll range as text, e.g. `85–99`.
    pub range: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WarningView {
    pub text: String,
    pub note: String,
    pub tone: Tone,
}

/// One stat filter the user can toggle and bound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatRow {
    pub text: String,
    /// `implicit`, `explicit`, `pseudo`, `crafted`, `fractured`, `enchant`, `rune`, ...
    pub kind: String,
    pub tier: String,
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The item's own value, shown as a hint beside the inputs.
    pub value: Option<f64>,
    /// False when no trade stat matched; the row is shown greyed out and cannot be enabled.
    pub searchable: bool,
}

/// A yes/no/any filter (corrupted, mirrored, identified...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toggle {
    pub id: String,
    pub label: String,
    /// `None` = any.
    pub state: Option<bool>,
}

/// A numeric min/max filter (item level, quality, links, gem level, map tier...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RangeFilter {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// A pick-one filter (listing status, listed within, price currency, rarity...).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub options: Vec<String>,
    pub selected: usize,
}

/// The editable search for one item, as suggested by the engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryView {
    pub profiles: Vec<String>,
    pub profile: usize,
    pub stats: Vec<StatRow>,
    pub toggles: Vec<Toggle>,
    pub ranges: Vec<RangeFilter>,
    pub choices: Vec<Choice>,
    /// True for currency-like items priced through the bulk exchange (no stat filters).
    pub bulk: bool,
}

/// What the user changed, sent back with a search request. Indexes match `QueryView`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryEdits {
    pub stats: Vec<(bool, Option<f64>, Option<f64>)>,
    pub toggles: Vec<Option<bool>>,
    pub ranges: Vec<(bool, Option<f64>, Option<f64>)>,
    pub choices: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Money {
    pub amount: f64,
    /// Trade currency id (`chaos`, `divine`, `exalted`...).
    pub currency: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Presence {
    Online,
    Afk,
    #[default]
    Offline,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListingRow {
    pub price: Option<Money>,
    /// How many consecutive listings by the same seller at the same price were merged in.
    pub count: u32,
    pub seller: String,
    pub character: String,
    pub presence: Presence,
    /// `5m`, `3h`, `2d`.
    pub age: String,
    /// Extra detail: item level, stack size, the differing roll.
    pub detail: String,
    /// Instant buyout / securable listing.
    pub instant: bool,
    pub can_whisper: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum SearchStatus {
    #[default]
    Idle,
    Loading,
    Done,
    /// Wait this many seconds before the next request is allowed.
    RateLimited(u32),
    Error(String),
}

/// A price opinion from one source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Estimate {
    /// `poe.ninja`, `poeprices.info`, `Trade`.
    pub source: String,
    /// Headline, e.g. `≈ 1.2 div` or `35–48 chaos`.
    pub value: String,
    /// Secondary line: `12 listings · 7-day +4%`, `confidence 82%`.
    pub detail: String,
    pub tone: Tone,
    /// Sparkline points, oldest first; empty when the source has none.
    pub trend: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchView {
    pub status: SearchStatus,
    pub total: u32,
    pub listings: Vec<ListingRow>,
    /// Price distribution of the fetched listings: (label, count).
    pub histogram: Vec<(String, u32)>,
    pub can_load_more: bool,
}

/// One trade notification card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TradeCard {
    pub id: u64,
    pub incoming: bool,
    pub player: String,
    pub item: String,
    pub price: Option<Money>,
    pub league: String,
    /// `Stash tab "Sell" · left 3, top 5`.
    pub location: String,
    /// Free text the buyer appended.
    pub message: String,
    /// `12s`, `3m`.
    pub age: String,
    pub joined: bool,
    pub repeats: u32,
    pub highlighted: bool,
    pub expanded: bool,
}

/// The guide + session widget.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudView {
    /// The game the guide and session belong to.
    pub poe2: bool,
    pub show_guide: bool,
    pub show_session: bool,
    pub act: String,
    pub steps: Vec<GuideStep>,
    pub area: String,
    pub area_time: String,
    /// Label → value pairs: maps/hour, deaths, session time.
    pub stats: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuideStep {
    pub text: String,
    pub zone: String,
    pub current: bool,
    pub done: bool,
    pub optional: bool,
    pub tags: Vec<Tag>,
    /// The current step's instructions in order: text, optional, hints.
    pub tasks: Vec<(String, bool, Vec<String>)>,
}

/// Stash cell highlight in screen points, plus the optional full grid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridView {
    /// Game window rectangle on its output: x, y, w, h.
    pub game: [f32; 4],
    /// Stash grid origin and size inside the game window.
    pub grid: [f32; 4],
    /// Which game's stash layout to assume when the window rectangle is unknown.
    pub poe2: bool,
    pub cells: u32,
    /// Highlighted cell: column, row, width, height in cells (1-based column/row).
    pub cell: Option<[u32; 4]>,
    pub label: String,
    pub show_grid: bool,
}

/// One row of the market history list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrendRow {
    pub name: String,
    pub value: Option<Money>,
    /// Seven-day change in percent.
    pub change: Option<f32>,
    /// Seven-day sparkline, oldest first.
    pub trend: Vec<f32>,
    /// Icon registry key; empty when there is none.
    pub icon: String,
    pub detail: String,
}

/// Market history: what things are worth and how that moved over the last week.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrendsView {
    pub categories: Vec<String>,
    pub category: usize,
    pub rows: Vec<TrendRow>,
    /// Status line: data age, or why there is no data.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashRow {
    pub name: String,
    pub count: u32,
    pub total: Money,
    pub tab: String,
    pub icon: String,
}

/// The stash tracker.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashView {
    /// False for Path of Exile 2, which has no stash API.
    pub supported: bool,
    pub signed_in: bool,
    /// `Reading tab 3 of 24`, or empty when idle.
    pub progress: String,
    pub error: String,
    pub total: Option<Money>,
    /// The total in the other common currency, e.g. `≈ 12.4 div`.
    pub total_alt: String,
    /// Total value of past snapshots, oldest first.
    pub history: Vec<f32>,
    /// Change since the previous snapshot, as text.
    pub delta: String,
    /// Tab name → value text.
    pub tabs: Vec<(String, String)>,
    pub items: Vec<StashRow>,
    pub updated: String,
    pub unvalued: u32,
}

/// The account section of the settings window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountView {
    /// The secret store has been opened.
    pub ready: bool,
    pub signed_in: bool,
    pub name: String,
    /// Secrets survive a restart (system keyring) rather than living in memory.
    pub persistent: bool,
    /// Why the keyring is not used, when it is not.
    pub reason: String,
    pub busy: bool,
    pub error: String,
    /// A Telegram bot token is held in the secret store.
    pub telegram_stored: bool,
}

pub fn fmt_amount(v: f64) -> String {
    if v >= 100.0 || (v - v.round()).abs() < 0.005 {
        format!("{}", v.round() as i64)
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Short label for a trade currency id.
pub fn currency_short(id: &str) -> &str {
    match id {
        "chaos" => "chaos",
        "divine" => "div",
        "exalted" => "ex",
        "mirror" => "mirror",
        "alch" => "alch",
        "alt" => "alt",
        "vaal" => "vaal",
        "regal" => "regal",
        "gcp" => "gcp",
        "chance" => "chance",
        "fusing" => "fuse",
        "jewellers" => "jew",
        "chrome" => "chrom",
        "annul" => "annul",
        "aug" => "aug",
        "transmute" => "trans",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_compact() {
        assert_eq!(fmt_amount(5.0), "5");
        assert_eq!(fmt_amount(1.5), "1.5");
        assert_eq!(fmt_amount(0.25), "0.25");
        assert_eq!(fmt_amount(12.34), "12.3");
        assert_eq!(fmt_amount(1234.5), "1235");
        assert_eq!(fmt_amount(0.333333), "0.33");
    }
}
