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
    /// The whole map / waystone check, when the item is one and the check is on.
    pub map: Option<MapCheckView>,
}

/// One modifier of a checked map with the rule that rated it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapLineView {
    pub text: String,
    /// The rule's short label (`Reflect`).
    pub label: String,
    /// The rule's longer explanation; may be empty.
    pub note: String,
    pub tone: Tone,
    /// Built-in rule id, or empty for one of the player's own rules.
    pub rule: String,
}

/// Everything the map check found on one item: nothing is left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapCheckView {
    /// `2 deadly modifiers, and 1 warning`, `Nothing dangerous`.
    pub headline: String,
    pub tone: Tone,
    pub dangers: Vec<MapLineView>,
    pub good: Vec<MapLineView>,
    /// Modifiers the catalogue knows and no rule reports (harmless, or switched off).
    pub recognised: Vec<String>,
    /// Modifiers nothing recognises: not checked, which is not the same as safe.
    pub unknown: Vec<String>,
    /// Whose ratings these are: `Ice Shot Deadeye's map profile`, or the general settings.
    pub profile: String,
    /// Rules of the player's that are broken and were left out.
    pub broken_rules: Vec<String>,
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
    /// Why the row cannot be searched, when it cannot.
    pub reason: String,
    /// The item's own value(s) as text: `92`, `12–24`.
    pub have: String,
    /// The range the value could have rolled in, e.g. `85–99`; empty when unknown.
    pub roll: String,
    /// Index of the stat group the row belongs to (0 is the default "and" group).
    pub group: usize,
    /// Weight inside a weighted-sum group.
    pub weight: Option<f64>,
    /// Added by the user rather than read from the item: it can be removed again.
    pub custom: bool,
}

/// One stat group of the search: how its stats combine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatGroupRow {
    /// Index into [`QueryView::group_kinds`].
    pub kind: usize,
    pub label: String,
    /// The group takes a min / max of its own (count, weighted sum).
    pub has_value: bool,
    /// Each stat of the group takes a weight.
    pub weighted: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub enabled: bool,
}

/// Which editor a trade-site filter needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterEditor {
    #[default]
    Range,
    Option,
    OptionRange,
    Sockets,
    Input,
    KnownItem,
}

/// One filter of the trade site's own filter list, as added to a search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterRow {
    pub group: String,
    pub id: String,
    pub label: String,
    /// The site's tooltip for the filter.
    pub tip: String,
    pub editor: FilterEditor,
    /// Choices of an option filter: id, text.
    pub options: Vec<(String, String)>,
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Chosen option id; empty for none.
    pub option: String,
    /// Text of an input / known-item filter.
    pub text: String,
    /// Red, green, blue and white socket counts.
    pub sockets: [Option<u32>; 4],
    /// The item's own number for this filter.
    pub item_value: Option<f64>,
}

/// What the user set on one [`FilterRow`], in the same order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterEdit {
    pub enabled: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub option: String,
    pub text: String,
    pub sockets: [Option<u32>; 4],
}

/// A filter of the trade site that can be added to a search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilterChoice {
    pub group: String,
    pub id: String,
    pub label: String,
    /// Title of the group it belongs to on the site (`Miscellaneous`, `Heist Filters`...).
    pub section: String,
}

/// A stat found by the "add a stat" search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatHit {
    pub id: String,
    /// Which option of an option stat ("Allocates #" has one per notable).
    pub option: Option<i64>,
    pub text: String,
    /// `explicit`, `implicit`, `pseudo`...
    pub kind: String,
}

/// Bulk exchange options of a search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExchangeOptions {
    /// What is paid with: exchange ids or names, comma separated. Empty = the usual currencies.
    pub have: String,
    /// How many are wanted; `None` = one lot.
    pub quantity: Option<u32>,
    /// Also show sellers whose stock does not cover one whole lot.
    pub include_unfulfillable: bool,
    /// One offer per seller account.
    pub collapse: bool,
}

/// A structural change to the search being edited; the engine applies the pending edits first.
#[derive(Clone, Debug, PartialEq)]
pub enum QueryOp {
    /// Add the stat with this trade id, and option for an option stat.
    AddStat(String, Option<i64>),
    /// Remove a stat the user added, by row index.
    RemoveStat(usize),
    /// Add a stat group of this kind (index into [`QueryView::group_kinds`]).
    AddGroup(usize),
    RemoveGroup(usize),
    /// Change what kind of group this is.
    GroupKind { group: usize, kind: usize },
    /// Move a stat to a group.
    StatGroup { stat: usize, group: usize },
    /// Add a filter of the trade site's list.
    AddFilter { group: String, id: String },
    /// Remove an added filter, by row index.
    RemoveFilter(usize),
}

/// What to do with a listing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListingAct {
    /// The best the listing offers: travel to the hideout, whisper through the site, or paste the whisper.
    #[default]
    Best,
    /// Go ahead with a travel the site asked to confirm.
    Confirm,
    /// Do not travel after all.
    Cancel,
    /// Paste the whisper into game chat even when the site could send it.
    Chat,
    /// Open the listing's search on the trade site.
    Site,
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
    /// Stat groups; the first is the default "and" group every stat starts in.
    pub groups: Vec<StatGroupRow>,
    /// Labels of the group kinds the trade site offers.
    pub group_kinds: Vec<String>,
    /// Filters added from the trade site's list, or suggested from the item (heist, ultimatum...).
    pub filters: Vec<FilterRow>,
    /// Asking price bounds, in the chosen currency.
    pub price_min: Option<f64>,
    pub price_max: Option<f64>,
    /// Only this seller account.
    pub account: String,
    /// Bulk exchange options, when `bulk`.
    pub exchange: Option<ExchangeOptions>,
}

/// What the user changed, sent back with a search request. Indexes match `QueryView`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueryEdits {
    pub stats: Vec<(bool, Option<f64>, Option<f64>)>,
    pub toggles: Vec<Option<bool>>,
    pub ranges: Vec<(bool, Option<f64>, Option<f64>)>,
    pub choices: Vec<usize>,
    /// Weight of each stat, for stats in a weighted group.
    pub weights: Vec<Option<f64>>,
    /// Each stat group: enabled, min, max.
    pub groups: Vec<(bool, Option<f64>, Option<f64>)>,
    pub filters: Vec<FilterEdit>,
    pub price_min: Option<f64>,
    pub price_max: Option<f64>,
    pub account: String,
    pub exchange: Option<ExchangeOptions>,
    /// The user changed the bulk quantity field, so its number asks for that much stock even
    /// when it is the stack it started as.
    pub quantity_typed: bool,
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
    /// The item's full name; empty when every row is the same item (bulk exchange).
    pub name: String,
    pub rarity: Rarity,
    /// What the row's button does.
    pub action: RowAction,
    /// The listing was sold or removed between search and fetch.
    pub gone: bool,
    /// Gold the merchant takes for an instant buyout.
    pub fee: Option<u64>,
    /// The site asked whether to travel anyway; the row shows the question.
    pub confirm: bool,
    /// Everything else the listing says, shown when the row is opened: kind, text. The kind is a
    /// modifier kind (`explicit`, `crafted`...), `prop` for a property or `info` for a fact about
    /// the seller or the listing.
    pub lines: Vec<(String, String)>,
    /// Bulk exchange: every offer of the seller, best first.
    pub offers: Vec<OfferRow>,
}

/// What pressing a listing's button does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowAction {
    /// Paste the whisper into game chat.
    #[default]
    Whisper,
    /// Send the whisper through the trade site (signed in).
    DirectWhisper,
    /// Travel to the seller's hideout (instant buyout, signed in).
    Travel,
    /// Nothing can be done from here; open the trade site.
    Site,
}

/// One offer of a bulk exchange seller, scaled to the wanted quantity.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OfferRow {
    /// Which of the seller's offers this is, as the listing numbers them.
    pub index: usize,
    /// Price of one wanted item.
    pub unit: Money,
    /// `3 : 1`, `1 : 150`.
    pub ratio: String,
    pub stock: Option<u64>,
    /// Whole lots to buy for the wanted quantity, and what that comes to.
    pub lots: u32,
    pub receive: f64,
    pub pay: f64,
    /// Currency paid and item received, as trade ids.
    pub pay_currency: String,
    pub get_currency: String,
    /// False when the seller's stock is short of the wanted quantity.
    pub covers: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum SearchStatus {
    #[default]
    Idle,
    Loading,
    Done,
    /// The list is incomplete: this many seconds until the next request is allowed.
    RateLimited(u32),
    /// The trade site's limits refused the search; it is sent in this many seconds. What is
    /// listed meanwhile is the search before.
    Waiting(u32),
    Error(String),
}

/// One of the uniques an unidentified one can turn out to be.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    pub name: String,
    /// `≈ 12 chaos`.
    pub price: String,
    /// Few are listed: the price is a rough hint.
    pub unsure: bool,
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
    /// Further lines under the estimate: what drives it, a warning from the source.
    pub notes: Vec<String>,
    /// What the source says the price comes from: stat, share of it (0–1).
    pub parts: Vec<(String, f32)>,
    /// A stash price note asking this price (`~b/o 55 chaos`), to paste on the item; empty
    /// where none fits.
    pub note: String,
}

/// An item checked lately, to go back to without copying it again.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecentCheck {
    pub id: u64,
    pub name: String,
    pub rarity: Rarity,
    /// What it was worth: the trade estimate when one came, else poe.ninja's (`≈ 1.2 div`).
    pub worth: String,
    /// The item the panel is showing.
    pub current: bool,
}

/// How much one row of the search matters to the price.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    /// 3: sets the price, 2: adds to it, 1: minor, 0: does not matter.
    pub level: u8,
    pub why: String,
    /// The market was asked; otherwise it is a rule of thumb.
    pub measured: bool,
}

/// How far an estimate can be trusted, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Certainty {
    Low,
    Medium,
    High,
}

/// One thing the price comes from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Driver {
    pub label: String,
    /// Length of its bar, 0–1.
    pub share: f32,
    pub note: String,
    pub why: String,
}

/// The market test of the open search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestView {
    pub possible: bool,
    /// Rows tested so far, of how many, while it runs.
    pub progress: Option<(usize, usize)>,
    /// The drivers are what the test found.
    pub measured: bool,
    pub note: String,
}

/// Why the item is worth what the estimates say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ValueView {
    /// One per row of [`QueryView::stats`] and [`QueryView::ranges`].
    pub stats: Vec<Mark>,
    pub ranges: Vec<Mark>,
    pub certainty: Option<Certainty>,
    /// Why it is (not) certain; the main reason first.
    pub reasons: Vec<String>,
    /// How the trade estimate was worked out, a sentence each.
    pub how: Vec<String>,
    pub drivers: Vec<Driver>,
    pub test: TestView,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchView {
    pub status: SearchStatus,
    pub total: u32,
    pub listings: Vec<ListingRow>,
    /// How many of the listings the estimate counts ask each price, cheapest first.
    pub histogram: Vec<PriceBar>,
    /// What `histogram` is, such as "Asking prices in chaos · 19 listings".
    pub histogram_title: String,
    pub can_load_more: bool,
    /// Listings found by the search but not loaded yet.
    pub remaining: u32,
    /// Matches the trade site did not return ids for (a search returns at most 100).
    pub not_returned: u32,
    /// Things the user should know about this result: inexact matches, a fetch that stopped
    /// early, prices left out of the estimate. Text and tone.
    pub notes: Vec<(String, Tone)>,
}

/// One bar of the price chart above the listings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PriceBar {
    /// The lowest price it holds.
    pub label: String,
    /// What it holds, in words.
    pub help: String,
    pub count: u32,
}

/// How far a trade has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TradeStage {
    #[default]
    Open,
    /// Traded and recorded; the card stays a moment for the goodbye.
    Done,
    /// The same, with nothing left to say: only the party is left to end.
    Thanked,
}

/// One trade notification card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TradeCard {
    pub id: u64,
    pub stage: TradeStage,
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
    /// The request names a league other than the one Sextant is set to.
    pub other_league: bool,
    pub guild: String,
    /// The other player was here and left again.
    pub left: bool,
    /// Trade windows cancelled so far.
    pub cancelled: u32,
    /// Whispers exchanged since the request, oldest first: `(mine, text)`.
    pub chat: Vec<(bool, String)>,
    /// Language of the whisper when it is not English (`German`, `Korean`, …).
    pub language: String,
    /// The original whisper is known, so it can be sent again.
    pub resend: bool,
    /// When the other player arrived, as a clock time; empty while they have not.
    pub joined_at: String,
    /// `≈ 558 chaos`, `≈ 42 chaos · 12% under poe.ninja`; empty when there is nothing to add.
    pub worth: String,
    pub worth_tone: Tone,
    /// The card the trade hotkeys act on, when there is more than one to choose from.
    pub selected: bool,
}

/// The guide + session widget.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudView {
    /// The game the guide and session belong to.
    pub poe2: bool,
    /// Name the game in the guide's heading: only when both games are shown.
    pub show_game: bool,
    pub show_guide: bool,
    pub show_session: bool,
    pub act: String,
    pub steps: Vec<GuideStep>,
    pub area: String,
    pub area_time: String,
    /// Label → value pairs: maps/hour, deaths, session time.
    pub stats: Vec<(String, String)>,
    /// `Level 38 · 4m at this level`, and what the area's level does to experience.
    pub level: String,
    pub xp_note: String,
    /// The area costs experience at this character level.
    pub xp_penalty: bool,
    /// The stopwatch, when it has been started: text, running.
    pub timer: Option<(String, bool)>,
    /// Gems of the active build to pick up now.
    pub gems: Vec<String>,
    /// `Map`, `Town`, `Hideout`… for the current area; empty when unknown.
    pub area_kind: String,
    /// AFK and Do Not Disturb, while on.
    pub away: Vec<Tag>,
    /// The running map: `T16 Mesa`, time in it. Empty outside maps.
    pub map: Option<(String, String)>,
    /// `More than 50 monsters remain`, from the last `/remaining` in this area.
    pub monsters: String,
    /// Campaign act splits: label, time.
    pub splits: Vec<(String, String)>,
    /// The session clock is stopped.
    pub paused: bool,
    /// `Step 14 of 212`, shown beside the act.
    pub progress: String,
    /// What the current step's area level means for this character.
    pub step_level: String,
    pub step_level_tone: Tone,
}

/// One step in the guide's list of an act.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuideRow {
    /// Position in the route.
    pub pos: usize,
    pub zone: String,
    pub objective: String,
    /// `13` or `12–14`: area level, or the recommended character level.
    pub level: String,
    /// 0 done, 1 current, 2 ahead.
    pub state: u8,
    pub optional: bool,
    pub tags: Vec<Tag>,
    /// The visit's key in a guide of the user's own (see `guide_edit::step_key`).
    pub key: String,
    /// The guide shown has edits for this visit.
    pub edited: bool,
    /// The guide editor shows this step.
    pub browsed: bool,
}

/// What handing in a quest gives, as far as it concerns the character.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestRewards {
    pub quest: String,
    pub npc: String,
    /// Rewards to choose from: name, is a gem.
    pub choose: Vec<(String, bool)>,
    /// What vendors sell afterwards.
    pub vendor: Vec<String>,
    /// Rewards left out by the reward filter.
    pub hidden: usize,
}

/// One objective in the guide editor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuideEditRow {
    pub text: String,
    /// Written by the user (can be changed and removed); else the route's own (can be hidden).
    pub custom: bool,
    pub hidden: bool,
    pub optional: bool,
}

/// The guide editor: one visit of an area in the guide shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuideEditView {
    pub key: String,
    pub zone: String,
    /// `Act 2 · step 14`.
    pub place: String,
    /// The step is the character's current one.
    pub current: bool,
    pub note: String,
    pub rows: Vec<GuideEditRow>,
    /// Objectives the edit names that the route no longer has.
    pub missing: usize,
    pub edited: bool,
}

/// Tools → Guide: the whole route, the current step in full, and the route's settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuidePanelView {
    /// `Mira_the_Witch · level 12 Witch`, or that no character is known yet.
    pub character: String,
    /// The class rewards are filtered for; empty when unknown (everything is shown).
    pub class: String,
    /// Acts: number, title, is the one shown.
    pub acts: Vec<(u8, String, bool)>,
    pub progress: String,
    pub fraction: f32,
    pub finished: bool,
    /// Bandit choice (index into `Bandit::ALL`); `None` where the game has no such quest.
    pub bandit: Option<usize>,
    pub league_start: bool,
    pub auto_resync: bool,
    /// The area the character is in when it is a step of the route other than the current one.
    pub here: String,
    pub steps: Vec<GuideRow>,
    /// The current step.
    pub zone: String,
    pub objective: String,
    pub level: String,
    pub level_tone: Tone,
    pub tags: Vec<Tag>,
    pub side_zones: Vec<String>,
    /// Instructions in order: text, optional, hints.
    pub tasks: Vec<(String, bool, Vec<String>)>,
    pub quests: Vec<QuestRewards>,
    pub recipes: Vec<String>,
    /// The class's first skill gem and the support from the first chest.
    pub start_gems: Option<(String, String)>,
    /// Gems of the active build within reach.
    pub build_gems: Vec<String>,
    /// Zone layout pictures found in the user's folder: registry keys.
    pub images: Vec<String>,
    /// What the layout picture hook found (or why it shows nothing).
    pub images_note: String,
    /// Other characters with a saved guide position: name, where they are.
    pub saved: Vec<(String, String)>,
    /// The current step's note in the guide shown.
    pub note: String,
    /// Guides of the user's own for this game: id, name.
    pub guides: Vec<(String, String)>,
    /// The guide shown: an id of `guides`, `None` for the shipped route.
    pub guide: Option<String>,
    /// Reward filters: setting id, label, shown.
    pub rewards: Vec<(String, String, bool)>,
    /// The guide editor's step.
    pub edit: Option<GuideEditView>,
}

/// One map instance of the session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapRow {
    pub name: String,
    /// `T16`, or the area level when the tier is unknown.
    pub tier: String,
    pub started: String,
    pub duration: String,
    /// `2 side areas · 3m 10s`, entries, kills, deaths, hideout, bosses heard.
    pub notes: Vec<Tag>,
    pub detail: String,
}

/// Tools → Session: everything the log says about this sitting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionPanelView {
    pub character: String,
    /// Whether the character was set by hand or picked up from the log, and what to do.
    pub character_note: String,
    /// Characters the log has shown playing: name, detail, is the one followed.
    pub candidates: Vec<(String, String, bool)>,
    /// A character is pinned in settings.
    pub pinned: bool,
    pub paused: bool,
    pub area: String,
    /// The session on one line, for the copy button; empty before there is anything to say.
    pub summary: String,
    /// Sessions that ended, newest first: when it started, the session on one line.
    pub earlier: Vec<(String, String)>,
    /// Label → value.
    pub totals: Vec<(String, String)>,
    /// Time per kind of area: label, time, share of the session.
    pub by_kind: Vec<(String, String, f32)>,
    pub level: Vec<(String, String)>,
    pub xp_note: String,
    pub xp_penalty: bool,
    /// Levels gained: level, when, time spent on the level before.
    pub levels: Vec<(String, String, String)>,
    pub maps: Vec<MapRow>,
    /// The map list as CSV, for the copy button.
    pub maps_csv: String,
    /// Campaign acts: label, reached at, time spent.
    pub splits: Vec<(String, String, String)>,
    pub splits_total: String,
    /// The session log, newest first: time, text, tone.
    pub feed: Vec<(String, String, Tone)>,
    /// The same with chat, whispers and instance-server connections in their places.
    pub feed_all: Vec<(String, String, Tone)>,
    /// How many chat and server lines are kept.
    pub chatter: usize,
    /// The log file: label → value.
    pub log: Vec<(String, String)>,
    /// The log file's full path, when it was found: the row of `log` with this value is shown
    /// shortened in the middle, with the whole path on hover and a copy button.
    pub log_path: String,
    /// Problems with the log (unsupported language, not found).
    pub log_warning: String,
}

/// Tools → Trades: away state, the ignore list, and completed trades.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TradesPanelView {
    /// AFK / Do Not Disturb lines with their tone.
    pub away: Vec<(String, Tone)>,
    /// Open requests: direction, player, item, price, state.
    pub open: Vec<[String; 5]>,
    pub ignored: Vec<String>,
    pub ignored_whispers: u32,
    /// The hideout taken as home, and whether it was set or guessed.
    pub hideout: String,
    /// Completed trades, newest first: when, direction, player, item, price, took.
    pub history: Vec<[String; 6]>,
    pub history_total: usize,
    /// Label → value over the kept history.
    pub history_stats: Vec<(String, String)>,
    pub csv: String,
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
    /// The current step's note in the guide shown.
    pub note: String,
    /// The current step's quest rewards, one line each, after the reward filter.
    pub rewards: Vec<String>,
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
    /// A slot of a special tab (currency, fragment…): x, y, width, height as fractions of the
    /// grid's side. Takes the place of `cell` when set.
    pub slot: Option<[f32; 4]>,
    /// Where the highlight's geometry comes from, when it is a guess (`tab type unknown`).
    pub note: String,
    /// What the tab's items are worth, marked on them. Drawn instead of a highlight.
    pub marks: Vec<GridMark>,
}

/// One item of a stash tab with what it is worth.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridMark {
    /// As [`GridView::cell`] and [`GridView::slot`].
    pub cell: Option<[u32; 4]>,
    pub slot: Option<[f32; 4]>,
    pub text: String,
    /// Among the most valuable of the tab.
    pub strong: bool,
}

/// A saved search of the game being played.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedRow {
    pub id: u64,
    pub name: String,
    /// A bulk exchange search: these cannot be watched.
    pub exchange: bool,
    /// Present while the search is watched for new listings, or after that ended badly.
    pub live: Option<LiveRow>,
}

/// How a watched search is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveRow {
    pub status: String,
    pub tone: Tone,
    pub running: bool,
    /// Listings found so far, and how many of them were not looked at yet.
    pub hits: usize,
    pub unseen: usize,
}

/// The order market history is listed in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrendSort {
    #[default]
    Worth,
    /// The largest rise over the week first.
    Rising,
    /// The largest fall over the week first.
    Falling,
}

impl TrendSort {
    pub const ALL: [(TrendSort, &'static str); 3] = [(TrendSort::Worth, "Worth"), (TrendSort::Rising, "Rising"), (TrendSort::Falling, "Falling")];
}

/// What market history is asked to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrendsQuery {
    pub category: usize,
    pub filter: String,
    pub sort: TrendSort,
    /// Only the starred entries, from every category.
    pub starred: bool,
}

/// One row of the market history list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrendRow {
    pub name: String,
    pub value: Option<Money>,
    /// The same worth in the game's base currency (chaos, exalted), which the list is sorted
    /// by, when `value` is quoted in another one (divines).
    pub base: Option<Money>,
    /// Seven-day change in percent.
    pub change: Option<f32>,
    /// Seven-day sparkline, oldest first.
    pub trend: Vec<f32>,
    /// Icon registry key; empty when there is none.
    pub icon: String,
    pub detail: String,
    /// What this entry is starred by (see `trend_key`).
    pub key: String,
    pub starred: bool,
}

/// Market history: what things are worth and how that moved over the last week.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrendsView {
    pub categories: Vec<String>,
    pub category: usize,
    pub rows: Vec<TrendRow>,
    pub sort: TrendSort,
    /// Only starred entries are listed.
    pub starred: bool,
    /// How many entries of this game are starred.
    pub stars: usize,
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
    /// What was priced: variant, links, `price is a guess between variants`.
    pub note: String,
    /// The price is a guess (several variants, or few listings).
    pub uncertain: bool,
}

/// One tab or character of a stash reading.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashTabRow {
    pub name: String,
    /// `Quad`, `Currency`, `Character · level 92 Deadeye`.
    pub kind: String,
    pub value: String,
    /// The tab's number, when its items can be marked on the stash.
    pub index: Option<u32>,
    /// They are marked now.
    pub shown: bool,
}

/// The kinds of item in a reading (poe.ninja's lists), for narrowing the item list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashKind {
    /// What the filter calls it.
    pub id: String,
    pub label: String,
    pub value: String,
}

/// How the Stash tab's item list is narrowed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashFilter {
    pub text: String,
    /// A [`StashKind::id`], or empty for all.
    pub kind: String,
    /// Index into [`STASH_MINIMUMS`].
    pub minimum: usize,
}

pub const STASH_MINIMUMS: [&str; 4] = ["Any value", "1+ chaos", "10+ chaos", "1+ divine"];

/// Items without a price, grouped by why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UnvaluedGroup {
    pub reason: String,
    pub count: usize,
    /// Name, where it is (`Dump 3`, `on Exile`), how many.
    pub items: Vec<(String, String, u32)>,
    /// Items of this group beyond the ones listed.
    pub more: usize,
}

/// One kind of item that changed between two readings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashChange {
    pub name: String,
    /// `+12`, `−3`, or empty when only the price moved.
    pub count: String,
    pub value: String,
    pub up: bool,
}

/// An earlier reading the newest one can (or cannot) be compared with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StashCompare {
    /// The reading's time, its identity.
    pub at: u64,
    pub label: String,
    pub selected: bool,
    /// Why the two cannot be compared; empty when they can.
    pub reason: String,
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
    /// The site refused the stored session.
    pub expired: bool,
    /// The reading does not cover everything that was asked for; the total is a lower bound.
    pub partial: bool,
    /// What it does not cover and why: name, reason.
    pub gaps: Vec<(String, String)>,
    /// Every tab read, in stash order, then the characters.
    pub tab_rows: Vec<StashTabRow>,
    /// `31 tabs · 2 characters`.
    pub coverage: String,
    pub unvalued_groups: Vec<UnvaluedGroup>,
    /// poe.ninja price lists that were missing when the stash was valued.
    pub missing_price_types: Vec<String>,
    /// Readings left out of the chart and why.
    pub history_note: String,
    pub changes: Vec<StashChange>,
    /// `Since 2h ago`.
    pub changes_title: String,
    /// Why there is no list of changes, when there is none.
    pub changes_note: String,
    pub compare: Vec<StashCompare>,
    /// `Reads itself every 30 min · next in 12 min`, or why it is paused.
    pub auto: String,
    /// Where the last export went, or why it did not.
    pub export_note: String,
    /// How old the prices were.
    pub prices_note: String,
    /// The item filter in effect, how many entries match and how many of them are not shown.
    pub filter: StashFilter,
    /// The kinds there are, most valuable first.
    pub kinds: Vec<StashKind>,
    /// What the matching entries come to.
    pub items_value: String,
    pub items_total: usize,
    pub items_more: usize,
    /// Entries priced by guessing between variants.
    pub ambiguous: usize,
}

/// One skill of a build with its supports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuildSkillView {
    pub label: String,
    /// Where it is socketed or when it is used; may be empty.
    pub detail: String,
    pub main: bool,
    /// Gem name, detail (`20 / 20`), is a support.
    pub gems: Vec<(String, String, bool)>,
    /// The author's notes on single gems.
    pub notes: Vec<String>,
    /// Short facts shown beside the label: `in full DPS`, `disabled`.
    pub tags: Vec<String>,
    /// For each of `gems`, everything else the source says about it (ids, variants, counts).
    pub gem_details: Vec<Vec<String>>,
    /// Everything else the source says about the group.
    pub details: Vec<String>,
    /// The author switched the group off.
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuildItemView {
    pub slot: String,
    pub name: String,
    pub base: String,
    pub rarity: Rarity,
    pub mods: Vec<String>,
    /// Short facts under the name: sockets, item level, influences, runes.
    pub tags: Vec<String>,
    /// How many of the leading `mods` are implicit.
    pub implicits: usize,
    /// The item as the source wrote it, for copying; empty when there is none.
    pub raw: String,
    /// What to type into the market search to find it; empty when a name search would not.
    pub market: String,
    /// Source attributes without a place of their own.
    pub details: Vec<String>,
}

/// One saved build in the library list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LibraryRow {
    pub id: u64,
    pub name: String,
    /// Class, source, where it was imported from.
    pub detail: String,
    pub active: bool,
    /// The folder the user filed it under; empty for none.
    pub folder: String,
    /// It came from a link and can be downloaded again.
    pub can_refresh: bool,
    /// `Checking…`, `Up to date`, or why the check failed; empty otherwise.
    pub refresh_note: String,
    pub refresh_failed: bool,
}

/// An import that matches a build already in the library, waiting for the user's choice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DuplicateView {
    /// Name of the build being imported.
    pub name: String,
    /// Name of the saved build it equals.
    pub existing: String,
}

/// The account's characters, for importing one as a build.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharactersView {
    pub loading: bool,
    /// Character name, `League · Class · level 92`.
    pub rows: Vec<(String, String)>,
    pub error: String,
}

/// One `.build` file in a BuildPlanner folder of the game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlannerFile {
    pub path: String,
    pub name: String,
    pub detail: String,
    /// Why the file could not be read; empty when it could.
    pub error: String,
    /// The same build is already in the library.
    pub in_library: bool,
}

/// The game's own build planner folders and what is in them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlannerView {
    pub loading: bool,
    /// Where it was found (`Steam`), path, exists.
    pub dirs: Vec<(String, String, bool)>,
    pub files: Vec<PlannerFile>,
}

/// What an export to the in-game planner wrote, left out and assumed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExportView {
    pub ok: bool,
    /// `Written to …`, or why nothing was written.
    pub headline: String,
    /// Label and value: passives written, skills written, what was skipped.
    pub counts: Vec<(String, String)>,
    pub assumed: Vec<String>,
    pub omitted: Vec<String>,
}

/// One configuration set of a Path of Building build.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConfigSetView {
    pub title: String,
    pub active: bool,
    pub inputs: Vec<(String, String)>,
    /// Values Path of Building assumed where the author entered none.
    pub placeholders: Vec<(String, String)>,
    pub custom_mods: Vec<String>,
}

/// The Build tab: the active build of this game and the saved ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuildView {
    /// Empty when no build is active.
    pub name: String,
    /// `Deadeye · level 92 · from Solved Exile`.
    pub subtitle: String,
    pub author: String,
    pub link: String,
    /// Headline numbers: label, value.
    pub summary: Vec<(String, String)>,
    pub skills: Vec<BuildSkillView>,
    /// Gear set titles, and the one shown.
    pub sets: Vec<String>,
    pub set: usize,
    pub items: Vec<BuildItemView>,
    /// Passive tree stages: title, detail, notes.
    pub trees: Vec<(String, String, String)>,
    pub notes: String,
    /// The numbers behind the build, in titled groups of label and value.
    pub stats: Vec<(String, Vec<(String, String)>)>,
    /// Saved builds of this game, in the user's order.
    pub library: Vec<LibraryRow>,
    /// Folders in use, for filing a build and for filtering the list.
    pub folders: Vec<String>,
    /// Name of the build removed last, while it can be put back.
    pub undo: Option<String>,
    pub duplicate: Option<DuplicateView>,
    /// Something that happened and is worth a line: `Updated from pobb.in`.
    pub notice: String,
    /// The account is signed in, so its characters can be listed.
    pub can_characters: bool,
    pub characters: Option<CharactersView>,
    pub planner: PlannerView,
    pub export: Option<ExportView>,
    /// What can be pasted into the import field.
    pub import_hint: String,
    /// The active build as a Path of Building code; empty when it has none.
    pub pob_code: String,
    /// Id of the active build.
    pub id: u64,
    /// The active build came from a link and can be downloaded again.
    pub can_refresh: bool,
    /// Where the build came from, label and value: link, realm, league, game version.
    pub source: Vec<(String, String)>,
    /// Everything else the source document holds, path and value.
    pub other: Vec<(String, String)>,
    /// Skill sets: title, detail (`levels 1–30 · the author's choice`), and the one shown.
    pub skill_sets: Vec<(String, String)>,
    pub skill_set: usize,
    /// For each of `sets`, its level range and weapon set.
    pub set_details: Vec<String>,
    /// Items in the source's item list that nothing wears.
    pub spare: Vec<BuildItemView>,
    pub config_sets: Vec<ConfigSetView>,
    pub config_set: usize,
    /// The tree stage shown, as an index into `trees`.
    pub spec: usize,
    /// The character's level, when the game log has told it.
    pub level: Option<u32>,
    /// `Showing the sets for level 34`, or empty.
    pub level_note: String,
    /// Gems to pick up at this level or the next two.
    pub upcoming: Vec<String>,
    /// The tree stage's allocated passives by kind, and what to take next.
    pub tree_lists: Vec<TreeList>,
    /// Why there are no lists yet, or what the tree could not show.
    pub tree_notes: Vec<String>,
    /// `Importing…`, or empty.
    pub progress: String,
    pub error: String,
    /// The game has an in-game build planner this build can be sent to.
    pub can_export: bool,
    pub export_note: String,
}

/// One map mod in the regex builder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegexMod {
    pub id: usize,
    pub text: String,
    /// 0 untouched, 1 avoid, 2 want.
    pub state: u8,
    /// Marked dangerous in the map check settings.
    pub dangerous: bool,
    /// Rated good (wanted) by the map check or the build's map profile.
    pub wanted: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegexView {
    pub mods: Vec<RegexMod>,
    pub result: String,
    pub len: usize,
    pub limit: usize,
    /// Mods that did not fit, or why there is no list.
    pub note: String,
    /// The numbers above the modifiers a minimum can be asked of.
    pub numbers: Vec<RegexNumber>,
    /// Changes when the minimums were cleared, so the fields empty too.
    pub numbers_rev: u64,
}

/// A number of the map (`Atlas Drops`) and the minimum asked of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegexNumber {
    /// `atlas-drops`, `pack-size`...
    pub id: String,
    /// Short name: `Atlas drops`.
    pub label: String,
    /// The line as the map shows it, for the tooltip: `Atlas Drops`.
    pub line: String,
    /// Only maps from before the game renamed the line carry it.
    pub old: bool,
    /// 0 when none is asked.
    pub min: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetView {
    pub title: String,
    pub source: String,
    pub columns: Vec<String>,
    /// Row label, cells.
    pub rows: Vec<(String, Vec<String>)>,
    pub notes: Vec<String>,
    pub category: String,
    /// Source and licence, shown at the foot of the sheet.
    pub attribution: String,
    pub source_url: String,
    /// Per row: emphasis (0 none, 1 good, 2 caution) and a short tag; empty when no row has any.
    pub marks: Vec<(u8, String)>,
    /// The row a search led to.
    pub highlight: Option<usize>,
    /// The sheet belongs to the other game (reached through search).
    pub other_game: bool,
}

/// One result of the search across sheets.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SheetHitView {
    pub sheet_id: String,
    pub sheet: String,
    pub poe2: bool,
    /// The hit is in a sheet of the game that is not the active one.
    pub other_game: bool,
    /// `None` when the sheet itself matched.
    pub row: Option<usize>,
    pub label: String,
    /// Heading of the column the words were found in.
    pub column: String,
    pub snippet: String,
}

/// One built-in rule in the map profile editor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileRuleView {
    pub id: String,
    pub label: String,
    /// `Player`, `Monsters`, `Boss`…
    pub group: String,
    /// The built-in rating: `deadly`, `warning`, `info`, `good`, or `not reported`.
    pub default: String,
    /// 0 built-in rating, 1 ignore, 2 wanted, 3 info, 4 warning, 5 cannot run.
    pub state: u8,
    pub note: String,
    pub example: String,
    /// Hidden under Settings → Widgets → Map check, which wins over the profile.
    pub hidden: bool,
}

/// The map profile of the active build.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapProfileView {
    /// Name of the active build; empty when there is none.
    pub build: String,
    /// The build has a profile of its own (otherwise the general settings apply).
    pub exists: bool,
    pub rules: Vec<ProfileRuleView>,
    /// The profile's own rules: pattern as typed, severity, label, what is wrong with it.
    pub own: Vec<(String, String, String, String)>,
    /// Everything `validate` found wrong with the profile.
    pub errors: Vec<String>,
    /// What the build suggests: rule label, rating, reason.
    pub suggestion: Vec<(String, String, String)>,
    pub suggestion_note: String,
    /// Problems with the general rules in Settings.
    pub settings_errors: Vec<String>,
    /// `3 cannot run · 2 wanted · 5 ignored`.
    pub summary: String,
}

/// The Tools tab.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolsView {
    pub regex: RegexView,
    /// Saved search strings: label, text.
    pub strings: Vec<(String, String)>,
    pub sheets: Vec<String>,
    pub sheet: usize,
    pub current: SheetView,
    /// Reference pages opened in the browser: label, url.
    pub links: Vec<(String, String)>,
    /// Sheets by category: category, then (index into `sheets`, title).
    pub sheet_groups: Vec<(String, Vec<(usize, String)>)>,
    /// The search across sheets: what was asked and what was found.
    pub sheet_query: String,
    pub sheet_hits: Vec<SheetHitView>,
    /// How many the search found; only the first are listed.
    pub sheet_found: usize,
    pub profile: MapProfileView,
}

/// A family of modifiers that can roll on the inspected item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModFamily {
    /// The best tier's text.
    pub text: String,
    pub have: bool,
    /// Which of `tiers` the item has, when that could be told: the best and the worst it can be.
    pub have_tiers: Option<(usize, usize)>,
    /// The family's share of its pool on this base; empty when the data has no weights.
    pub chance: String,
    /// Tier label, required item level, text, reachable at this item level.
    pub tiers: Vec<(String, u32, String, bool)>,
}

/// What can roll on the inspected item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModRefView {
    pub prefixes: Vec<ModFamily>,
    pub suffixes: Vec<ModFamily>,
    /// How many prefixes and suffixes the item has, `others` included.
    pub have: (usize, usize),
    /// The item's modifiers that its base does not roll by itself: text, and what is known of it
    /// (`prefix · desecrated`).
    pub others: Vec<(String, String)>,
    /// Loading, unavailable, or the data's version.
    pub note: String,
}

/// One stat of the inspected item beside the build's item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareRow {
    pub label: String,
    /// The build's item; `?` when it cannot be told.
    pub equipped: String,
    /// The inspected item.
    pub hovered: String,
    /// `+12`, `-3.5%`; empty when nothing changes or it cannot be told.
    pub change: String,
    /// Good for a gain, bad for a loss.
    pub tone: Tone,
}

/// What a calculation of the whole character makes of the swap, such as Path of Building's
/// damage and life with the inspected item in place of the build's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharacterDeltaView {
    /// What worked the numbers out (`Path of Building 2.69.1`).
    pub source: String,
    pub rows: Vec<CompareRow>,
    /// Anything the reader should know: what the calculation could not read.
    pub note: String,
}

/// The inspected item against one item of the active build.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareSlotView {
    /// `Ring 2`, `Weapon 1 Swap`.
    pub slot: String,
    pub name: String,
    pub base: String,
    pub rarity: Rarity,
    /// The items' own numbers.
    pub rows: Vec<CompareRow>,
    /// The build's item's modifiers, shown where there are no numbers to set side by side
    /// (flasks and charms).
    pub mods: Vec<String>,
    /// The whole character with the swap made; `None` until something has worked it out.
    pub character: Option<CharacterDeltaView>,
}

/// The inspected item beside what the active build wears in the same slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompareView {
    /// The build compared with, and its gear set when it has several; empty without one.
    pub build: String,
    pub slots: Vec<CompareSlotView>,
    /// What is missing, or why nothing is compared.
    pub note: String,
}

/// A currency, or a kind of craft, the inspected item can be crafted with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftOrb {
    pub label: String,
    pub icon: String,
    pub on: bool,
    /// Why it cannot be used on the item; empty when it can.
    pub blocked: String,
}

/// A version of the chosen currency: Normal, Greater, Perfect...
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftGrade {
    pub label: String,
    pub help: String,
    pub on: bool,
}

/// Something used together with the chosen currency: an omen, a fossil of the resonator. Any
/// number may be on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftOmen {
    /// What it does, in a word or two.
    pub label: String,
    pub name: String,
    pub icon: String,
    pub price: Option<Money>,
    pub on: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftTier {
    pub label: String,
    /// Modifier level.
    pub level: u32,
    pub text: String,
    /// Empty when not known.
    pub chance: String,
}

/// A modifier the chosen currency can add.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftRow {
    pub text: String,
    /// `7.6%`, `?` when its weight is not known, empty when no weight is.
    pub chance: String,
    /// The tiers that can come up, `T2–8`.
    pub span: String,
    /// What sets it apart: the Abyssal lord or influence it belongs to.
    pub mark: String,
    pub tiers: Vec<CraftTier>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftSide {
    pub title: String,
    pub rows: Vec<CraftRow>,
}

/// Something that adds one known modifier: an essence, a bench craft.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftEssence {
    pub name: String,
    pub icon: String,
    pub price: Option<Money>,
    /// What it costs, where that is not the price of one thing: `4 Divine Orb`.
    pub cost: String,
    /// The modifier it guarantees.
    pub text: String,
    /// `prefix`, `suffix`, or empty.
    pub side: String,
    pub blocked: String,
}

/// What the chosen currency does to the item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftChosen {
    pub name: String,
    pub price: Option<Money>,
    /// Why it cannot be used; empty when it can.
    pub blocked: String,
    pub grades: Vec<CraftGrade>,
    pub omens_title: String,
    pub omens: Vec<CraftOmen>,
    /// What can happen, with the chance of each where it is known.
    pub results: Vec<(String, String)>,
    pub targets_title: String,
    /// Modifiers of the item it may act on, with the chance of each.
    pub targets: Vec<(String, String)>,
    pub sides: Vec<CraftSide>,
    pub essences: Vec<CraftEssence>,
    pub notes: Vec<String>,
}

/// "Craft with" on the Inspect tab. No currencies: nothing to craft, and no section.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CraftView {
    pub orbs: Vec<CraftOrb>,
    pub chosen: Option<CraftChosen>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaleRow {
    /// The sale's stable id, to keep its details open while the list changes.
    pub id: String,
    pub item: String,
    pub detail: String,
    pub price: Option<Money>,
    pub when: String,
    pub icon: String,
    pub rarity: Rarity,
    /// Everything else known about the sale: league, item level, quality, sockets, note.
    pub facts: Vec<(String, String)>,
    /// The sold item's modifier lines.
    pub mods: Vec<String>,
}

/// Merchant sales of the active game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SalesView {
    pub signed_in: bool,
    pub rows: Vec<SaleRow>,
    /// Earned in the chosen window, per currency.
    pub totals: Vec<Money>,
    pub window: String,
    pub count: usize,
    pub progress: String,
    pub error: String,
    pub updated: String,
    /// The site refused the stored session.
    pub expired: bool,
    /// The window's income in one currency, when rates are known.
    pub converted: Option<Money>,
    /// What the converted figure leaves out, or why there is none.
    pub converted_note: String,
    /// Income per day, oldest first: date, amount in `days_currency`, sales.
    pub days: Vec<(String, f32, usize)>,
    pub days_currency: String,
    /// Said of the days' figures when some were not converted at the rates of their own time.
    pub days_note: String,
    /// Where the last export went, or why it failed.
    pub export_note: String,
    pub export_failed: bool,
    /// `Checks itself every 15 min · next in 4 min`, or why it is paused.
    pub poll: String,
    /// Rows matching beyond the ones shown.
    pub more: usize,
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
    /// And a Discord webhook.
    pub discord_stored: bool,
    /// The site refused the stored session; signing in again replaces it.
    pub expired: bool,
}

pub fn fmt_amount(v: f64) -> String {
    let a = v.abs();
    // What rounds to nothing shows as 0, never "-0".
    let trimmed = |s: String| match s.trim_end_matches('0').trim_end_matches('.') {
        "-0" | "-" => "0".to_owned(),
        s => s.to_owned(),
    };
    if a < 5e-9 || !a.is_finite() {
        "0".to_owned()
    } else if a >= 99.95 || (a >= 1.0 && (v - v.round()).abs() < 0.005) {
        format!("{}", v.round() as i64)
    } else if a >= 10.0 {
        trimmed(format!("{v:.1}"))
    } else if a >= 0.995 {
        trimmed(format!("{v:.2}"))
    } else {
        // Below one, two significant digits: a price of 1/250 divine is 0.004, not 0.
        let decimals = ((-a.log10()).floor() as usize + 2).clamp(2, 8);
        trimmed(format!("{v:.decimals$}"))
    }
}

/// A number to put in an edit box: what was there comes back when it is read, unlike
/// [`fmt_amount`], which rounds for show (a minimum of 150.5 must not become 151).
pub fn fmt_edit(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_owned() }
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
        "gcp" => "GCP",
        "chance" => "chance",
        "fusing" => "fuse",
        "jewellers" => "jewel",
        "chrome" => "chrom",
        "annul" => "annul",
        "aug" => "aug",
        "transmute" => "transm",
        other => other,
    }
}

/// A path as short as it can be said: the home folder becomes `~`.
pub fn home_short(path: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.starts_with('/') || rest.starts_with('\\')) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// How many characters at the end of a path must survive any shortening: from the game's own
/// folder (`Path of Exile 2/logs/Client.txt`) on, or else the file and its folder.
pub fn path_tail_len(path: &str) -> usize {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    let from = parts.iter().rposition(|p| p.to_ascii_lowercase().starts_with("path of exile")).unwrap_or(parts.len().saturating_sub(2));
    parts[from..].join("/").chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_path_keeps_the_game_folder_and_the_file() {
        let steam = "/home/tan/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt";
        assert_eq!(home_short(steam, "/home/tan"), "~/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt");
        assert_eq!(home_short(steam, "/home/tan/"), "~/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt");
        assert_eq!(home_short(steam, "/home/ta"), steam, "only a whole folder is the home folder");
        assert_eq!(home_short(steam, ""), steam);
        assert_eq!(path_tail_len(steam), "Path of Exile 2/logs/Client.txt".len());
        assert_eq!(path_tail_len(r"C:\Program Files (x86)\Grinding Gear Games\Path of Exile\logs\Client.txt"), "Path of Exile/logs/Client.txt".len());
        assert_eq!(path_tail_len("/games/poe/logs/Client.txt"), "logs/Client.txt".len(), "an unusual folder keeps the file and its folder");
        assert_eq!(path_tail_len("Client.txt"), "Client.txt".len());
    }

    #[test]
    fn amounts_are_compact() {
        assert_eq!(fmt_amount(5.0), "5");
        assert_eq!(fmt_amount(1.5), "1.5");
        assert_eq!(fmt_amount(0.25), "0.25");
        assert_eq!(fmt_amount(12.34), "12.3");
        assert_eq!((fmt_amount(10.04), fmt_amount(-25.02)), ("10".into(), "-25".into()));
        assert_eq!(fmt_amount(1234.5), "1235");
        assert_eq!(fmt_amount(0.333333), "0.33");
        assert_eq!(fmt_amount(0.004), "0.004");
        assert_eq!(fmt_amount(0.0123), "0.012");
        assert_eq!(fmt_amount(0.996), "1");
        assert_eq!(fmt_amount(99.96), "100");
        assert_eq!(fmt_amount(-0.004), "-0.004");
        assert_eq!(fmt_amount(0.0), "0");
        assert_eq!(fmt_amount(0.3 - (0.1 + 0.2)), "0");
        assert_eq!(fmt_amount(-0.000_000_001), "0");
        assert_eq!(fmt_amount(f64::NAN), "0");
        for (v, shown) in [(150.5, "150.5"), (1234.5, "1234.5"), (12.25, "12.25"), (72.0, "72"), (-9.0, "-9"), (0.1 + 0.2, "0.3"), (-0.00001, "0"), (2.5e-3, "0.0025")] {
            assert_eq!(fmt_edit(v), shown);
        }
    }
}

/// What a passive is, for drawing and for the tooltip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NodeKind {
    #[default]
    Small,
    Notable,
    Keystone,
    Mastery,
    Socket,
    Start,
}

impl NodeKind {
    pub fn label(self) -> &'static str {
        match self {
            NodeKind::Small => "Passive",
            NodeKind::Notable => "Notable",
            NodeKind::Keystone => "Keystone",
            NodeKind::Mastery => "Mastery",
            NodeKind::Socket => "Jewel socket",
            NodeKind::Start => "Class start",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TreeNodeView {
    /// Position in the tree's own units.
    pub pos: [f32; 2],
    pub kind: NodeKind,
    pub taken: bool,
    /// Part of an ascendancy rather than the main tree.
    pub ascendancy: bool,
    pub name: String,
    pub stats: Vec<String>,
    /// The attribute chosen for a Path of Exile 2 attribute passive: 1 strength, 2 dexterity,
    /// 3 intelligence.
    pub tint: u8,
    /// A line under the name: `Weapon set 2`, `Chosen mastery effect`.
    pub tag: String,
    /// The tree's id of the passive.
    pub id: u32,
    /// Grey explanatory lines.
    pub reminder: Vec<String>,
    pub flavour: String,
    /// Against the stage compared with: 1 taken only here, -1 taken only there.
    pub diff: i8,
    /// Icon art: index into [`TreeView::sheets`] and `[x, y, w, h]` in that sheet's pixels.
    pub art: Option<(u16, [u32; 4])>,
}

/// One row of a list beside the tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeListRow {
    pub name: String,
    pub detail: String,
    /// Where it is on the tree, to centre the view on it; `None` for rows that are nowhere.
    pub pos: Option<[f32; 2]>,
    pub id: u32,
    pub tone: Tone,
}

/// A titled list beside the tree: keystones, jewels, next passives.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeList {
    pub title: String,
    pub rows: Vec<TreeListRow>,
    /// A line above the rows: how the list was made, or what it could not show.
    pub note: String,
}

/// One passive tree, laid out and ready to draw.
#[derive(Clone, Debug, Default)]
pub struct TreeView {
    pub build: String,
    pub nodes: Vec<TreeNodeView>,
    /// Polylines in tree units (curved connections are already flattened); `true` when both
    /// ends are allocated.
    pub edges: Vec<(Vec<[f32; 2]>, bool)>,
    /// Min x, min y, max x, max y of every node.
    pub bounds: [f32; 4],
    /// What to frame first: the build's passives on the main tree.
    pub focus: Option<[f32; 4]>,
    /// The build's tree stages, and which one is shown.
    pub specs: Vec<String>,
    pub spec: usize,
    pub points: String,
    pub note: String,
    pub poe2: bool,
    /// For each of `specs`: point count and level range.
    pub spec_details: Vec<String>,
    /// The stage this one is compared with.
    pub compare: Option<usize>,
    /// Keystones, notables, jewels, cluster jewels, next passives and so on.
    pub lists: Vec<TreeList>,
    /// Everything the drawing cannot show, each said once.
    pub notes: Vec<String>,
    /// Art registry keys of the icon sheets `TreeNodeView::art` points into.
    pub sheets: Vec<String>,
    /// Box around the build's ascendancy passives.
    pub ascendancy: Option<[f32; 4]>,
}
