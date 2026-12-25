//! Messages from the UI (and hotkeys, CLI, tray) to the engine thread.

use std::sync::mpsc::Sender;

use crate::action::Action;
use crate::ui::model::QueryEdits;

/// Everything the engine reacts to. The UI never does I/O itself; it sends one of these.
#[derive(Debug)]
pub enum Cmd {
    /// A hotkey, CLI trigger, tray item or compositor keybind fired.
    Action(Action),
    /// The Inspect tab was opened for the item of generation `generation`.
    InspectOpen { generation: u64 },
    /// An action delivered by the GlobalShortcuts portal (as opposed to the tray, IPC or the
    /// input devices), so the engine can tell a portal that delivers from one that does not.
    Portal(Action),
    /// Run the search for the item generation `generation` with the user's current edits.
    Search { generation: u64, edits: QueryEdits },
    /// The trade site's lists changed while item generation `generation` was open: read it again
    /// with the new ones, or say `note` when the user has changed the search.
    ReadAgain { generation: u64, edits: QueryEdits, note: String },
    /// Switch the query profile (rebuilds the suggested filters; Broad keeps the user's choices,
    /// including the edits not searched yet).
    Profile { generation: u64, profile: usize, edits: QueryEdits },
    /// Load ten more listings.
    LoadMore { generation: u64 },
    /// Paste the listing's whisper into game chat and send it.
    /// Open the current search on the trade site.
    OpenTradeSite { generation: u64 },
    /// Open an arbitrary link in the browser.
    OpenUrl(String),
    /// Switch the active game by hand (`true` = Path of Exile 2).
    SetGame(bool),
    /// Market history tab: show this category, filtered, in this order.
    Trends(crate::ui::model::TrendsQuery),
    /// Market history: star an entry, or take its star away.
    TrendStar(String),
    /// Save the current search of the price tab or the market tab. The price tab sends what
    /// is in its editor (item generation, edits), so the search is saved as it reads on screen
    /// and not as it was last sent.
    SaveSearch { market: bool, edits: Option<(u64, QueryEdits)> },
    /// Run / delete a saved search by id.
    RunSaved(u64),
    DeleteSaved(u64),
    /// Give a saved search another name.
    RenameSaved { id: u64, name: String },
    /// Move a saved search one place up (`-1`) or down (`1`) its list.
    MoveSaved { id: u64, by: i32 },
    /// Put back the saved search that was deleted last.
    RestoreSaved,
    /// Open a saved search on the trade site instead of running it here.
    OpenSaved(u64),
    /// Watch a saved search for new listings, or stop watching it.
    LiveStart(u64),
    LiveStop(u64),
    /// Show what a watched search found.
    LiveShow(u64),
    /// Copy one saved search, or all of this game's, as a code to share.
    ShareSaved(Option<u64>),
    /// Read such a code from the clipboard.
    PasteSaved,
    /// Open the Market tab's current results on the trade site.
    OpenMarketSite,
    /// Stash tab opened: show what is known. Refresh: read the stash again.
    StashOpen,
    StashRefresh,
    /// Settings: store the account name and, when given, a new session cookie.
    SignIn { account: String, session: Option<sextant_net::secrets::Secret> },
    SignOut,
    /// Build tab opened: refresh it.
    BuildOpen,
    /// Import a build from a link, a Path of Building code or a .build document.
    BuildImport(String),
    BuildSelect(u64),
    BuildDelete(u64),
    /// Show another gear set of the active build.
    BuildSet(usize),
    /// Write the active build into the game's BuildPlanner folder.
    BuildExport,
    /// Everything else the Build tab and the tree viewer ask for.
    Build(BuildCmd),
    ToolsOpen,
    /// Regex builder: cycle a map mod through untouched, avoid, want.
    RegexToggle(usize),
    /// Clear the regex builder; `true` starts from the mods marked dangerous.
    RegexReset(bool),
    /// A minimum for one of the numbers above a map's modifiers (`quantity`...); 0 for none.
    RegexMinimum { id: String, min: u32 },
    /// Keep the map regex as a search string.
    RegexSave,
    /// Inspect tab: pick a crafting currency, its grade or an omen.
    Craft(crate::engine::craft::CraftOp),
    Sheet(usize),
    /// Something was copied from a panel; say so.
    Copied,
    /// Type a search string into the game's open search box.
    PasteSearch(String),
    /// Sales tab: show a time window (0 today, 1 week, 2 month, 3 all) with a filter.
    Sales { window: usize, filter: String },
    SalesRefresh,
    /// Write the sale log as CSV under this file name in the state directory.
    SalesExport(String),
    /// Stash tab: narrow the item list.
    StashFilter(crate::ui::model::StashFilter),
    /// Mark what a stash tab's items are worth on the stash itself; the same tab again stops.
    StashShow(u32),
    /// Stash tab: compare the newest reading with the one taken at this time (0 = the previous one).
    StashCompare(u64),
    /// Stash tab: write the newest reading's priced items to a CSV file.
    StashExport,
    /// Tools: search every reference sheet.
    SheetSearch(String),
    /// Tools: open a sheet found by the search (`poe2`, sheet id) at a row.
    SheetJump { poe2: bool, sheet: String, row: Option<usize> },
    /// Map profile of the active build: rate a built-in rule (0 built-in rating, 1 ignore,
    /// 2 wanted, 3 info, 4 warning, 5 cannot run).
    ProfileRule { id: String, state: u8 },
    /// Add a rule of the build's own: pattern (`/…/` for a regular expression), severity, label.
    ProfileAddRule { pattern: String, severity: String, label: String },
    ProfileRemoveRule(usize),
    /// Take over what the build suggests.
    ProfileApplySuggestion,
    /// Drop the build's profile; the general settings apply again.
    ProfileReset,
    /// Open the passive tree viewer on the active build.
    TreeOpen,
    TreeClose,
    /// Show another of the build's tree stages.
    TreeSpec(usize),
    /// Open the panel on a tab: `price`, `inspect`, `market`, `history`, `stash`.
    ShowTab(String),
    /// Settings: remove the Telegram bot token, or the Discord webhook, from the keyring.
    ForgetTelegram,
    ForgetDiscord,
    /// Market tab: free-text search.
    MarketSearch { text: String },
    /// Market tab: bulk exchange, `have` → `want` by exchange id.
    /// Market tab: bulk exchange with a wanted quantity and the exchange's other options.
    ExchangeWith { want: String, options: crate::ui::model::ExchangeOptions },
    /// Change the shape of the search being edited (add a stat, a group, a filter...).
    QueryOp { generation: u64, edits: QueryEdits, op: crate::ui::model::QueryOp },
    /// Find out what each ticked row of the search is worth, by searching again without it.
    TestValue { generation: u64, edits: QueryEdits },
    /// Look for stats to add to the search, by text.
    StatSearch { generation: u64, text: String },
    /// Act on a listing: travel, whisper, confirm, open on the site. `generation` is
    /// `u64::MAX` for the Market tab; `offer` picks one offer of a bulk exchange seller.
    Listing { generation: u64, row: usize, offer: usize, act: crate::ui::model::ListingAct },
    /// The panel wants the keyboard (a text field was focused) or gives it back to the game.
    PanelKeys(bool),
    /// The price panel was closed from its own UI.
    PanelClosed,
    /// Trade notification actions, by request id.
    Trade { id: u64, op: TradeOp },
    /// The user changed settings; persist and re-apply. `base` is the configuration the
    /// settings window had when the edits were made, so that what the engine changed since
    /// (an ignored player, a sign-in) is not undone by them.
    ConfigChanged { cfg: Box<crate::config::Config>, base: Box<crate::config::Config> },
    /// Price check this text as if it had just been copied in game (`sextant check`).
    CheckText(String),
    /// Check again an item from the Recent list, by its id.
    Recheck(u64),
    /// Campaign guide step navigation.
    Guide(i32),
    /// Guide: start at the first step of an act.
    GuideAct(u8),
    /// Guide: back to the very first step.
    GuideReset,
    /// Guide: the route variant (bandit choice by index into `Bandit::ALL`, league start).
    GuideOptions { bandit: usize, league_start: bool },
    /// Guide: move to the step of the area the character is standing in.
    GuideHere,
    /// Guide: follow the character when it enters an area out of order.
    GuideAutoResync(bool),
    /// Guide: make this step (position in the route) the current one.
    GuideJump(usize),
    /// Guide: forget the saved position of a character.
    GuideForget(String),
    /// Guide: show a guide of the user's own (by id) or the shipped route (`None`).
    GuideSelect(Option<String>),
    /// Guide: a new guide of the user's own, starting as a copy of the one shown.
    GuideNew,
    GuideRename(String),
    /// Guide: delete the guide of the user's own that is shown.
    GuideDelete,
    /// Guide: copy the guide shown as a code / add the guide in the code on the clipboard.
    GuideExport,
    GuideImport,
    /// Guide: the step whose edits are shown in the editor, by position in the route (`None`:
    /// the current step). Never moves the character's progress.
    GuideBrowse(Option<usize>),
    /// Guide: typing in the editor keeps it on the step it shows (by step key), even when
    /// the character moves on meanwhile.
    GuidePin(String),
    /// Guide: the note of an area (by step key).
    GuideNote { key: String, text: String },
    /// Guide: change the objectives of an area (by step key).
    GuideRow { key: String, op: crate::engine::guide_edit::RowOp },
    /// Guide: drop every edit of an area.
    GuideRestoreArea(String),
    /// Guide: show or hide a kind of quest reward (see `guide_edit::REWARD_FILTERS`).
    GuideRewards { kind: String, shown: bool },
    /// Session: stop (`true`) or restart the session clock.
    SessionPause(bool),
    /// Session: start a new session now (totals, map history, log view).
    SessionReset,
    /// Campaign act splits: start over.
    SplitsReset,
    /// Forget the earlier sessions of the active game.
    EarlierSessionsClear,
    /// Follow this character of the active game (`None`: whoever the log shows playing).
    SetCharacter(Option<String>),
    /// Take a player off the trade ignore list.
    Unignore(String),
    /// The panel shows (or stopped showing) one of the Guide, Session and Trades sections.
    LogPanel(bool),
    /// Stop the engine.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TradeOp {
    Invite,
    TradeWith,
    Thanks,
    StillInterested,
    Busy,
    Sold,
    Kick,
    /// Leave the party (the seller's, after buying).
    Leave,
    Hideout,
    Whois,
    Quick(usize),
    Highlight(bool),
    Dismiss,
    Repeat,
    /// Put the player on the ignore list and drop their requests.
    Ignore,
}

/// Everything that wakes the engine thread.
pub enum Msg {
    Cmd(Cmd),
    /// News from the threads that find and read the game logs: where each Client.txt is, what
    /// was in it at start-up, and every line written since.
    Logs(crate::engine::logwatch::LogMsg),
    /// The focused window changed.
    Focus(sextant_platform::TrackerEvent),
    /// The evdev hotkey listener saw a bound chord or wheel step.
    Hotkey(sextant_platform::HotkeyEvent),
    /// The left, right or middle button was pressed in the game, at this time (see
    /// `sextant_platform::clicks`).
    Click(std::time::Instant),
    /// A background job finished.
    Done(crate::engine::Done),
}

/// Cloneable handle the UI keeps to reach the engine. Sending never blocks; a closed engine is
/// ignored (the app is shutting down).
#[derive(Clone)]
pub struct Bus(pub Sender<Msg>);

impl Bus {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.0.send(Msg::Cmd(cmd));
    }

    pub fn post(&self, msg: Msg) {
        let _ = self.0.send(msg);
    }

    /// A bus whose messages go nowhere, for previews and tests.
    pub fn dead() -> Bus {
        Bus(std::sync::mpsc::channel().0)
    }
}

/// Build library, import and tree viewer requests.
#[derive(Clone, Debug, PartialEq)]
pub enum BuildCmd {
    /// An import equals a saved build: replace that one, keep both, or drop the import.
    Duplicate(DuplicateChoice),
    Rename { id: u64, name: String },
    /// File a build under a folder; an empty name takes it out of its folder.
    Folder { id: u64, folder: String },
    /// Move a build one place up (`-1`) or down (`1`) the list; with `in_folder`, the list of
    /// its folder, which is what the user sees while a folder is picked.
    Move { id: u64, by: i32, in_folder: bool },
    /// Put back the build that was removed last.
    Restore,
    /// Download a build again from the link it came from.
    Refresh(u64),
    /// Show another skill set, configuration set, or tree stage in the Build tab.
    SkillSet(usize),
    ConfigSet(usize),
    /// Go back to the sets that fit the character's level (or the author's).
    FollowLevel,
    /// List the signed-in account's characters; import one by name.
    Characters,
    CharactersClose,
    ImportCharacter(String),
    /// Look through the game's BuildPlanner folders again.
    PlannerScan,
    /// Tree viewer: compare the stage shown with another one, or stop comparing.
    TreeCompare(Option<usize>),
    /// Open the tree viewer centred on a passive.
    TreeFocus(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DuplicateChoice {
    Update,
    KeepBoth,
    Cancel,
}
