//! Messages from the UI (and hotkeys, CLI, tray) to the engine thread.

use std::sync::mpsc::Sender;

use crate::action::Action;
use crate::ui::model::QueryEdits;

/// Everything the engine reacts to. The UI never does I/O itself; it sends one of these.
#[derive(Debug)]
pub enum Cmd {
    /// A hotkey, CLI trigger, tray item or compositor keybind fired.
    Action(Action),
    /// Run the search for the item generation `generation` with the user's current edits.
    Search { generation: u64, edits: QueryEdits },
    /// Switch the query profile (rebuilds the suggested filters).
    Profile { generation: u64, profile: usize },
    /// Load ten more listings.
    LoadMore { generation: u64 },
    /// Paste the listing's whisper into game chat and send it.
    Whisper { generation: u64, listing: usize },
    /// Open the current search on the trade site.
    OpenTradeSite { generation: u64 },
    /// Open an arbitrary link in the browser.
    OpenUrl(String),
    /// Switch the active game by hand (`true` = Path of Exile 2).
    SetGame(bool),
    /// Market history tab: show this category, filtered by name.
    Trends { category: usize, filter: String },
    /// Save the current search of the price tab or the market tab.
    SaveSearch { market: bool },
    /// Run / delete a saved search by id.
    RunSaved(u64),
    DeleteSaved(u64),
    /// Stash tab opened: show what is known. Refresh: read the stash again.
    StashOpen,
    StashRefresh,
    /// Settings: store the account name and, when given, a new session cookie.
    SignIn { account: String, session: Option<sextant_net::secrets::Secret> },
    SignOut,
    /// Open the panel on a tab: `price`, `inspect`, `market`, `history`, `stash`.
    ShowTab(String),
    /// Settings: remove the Telegram bot token from the keyring.
    ForgetTelegram,
    /// Market tab: free-text search.
    MarketSearch { text: String },
    /// Market tab: bulk exchange, `have` → `want` by exchange id.
    Exchange { have: String, want: String },
    /// The panel wants the keyboard (a text field was focused) or gives it back to the game.
    PanelKeys(bool),
    /// The price panel was closed from its own UI.
    PanelClosed,
    /// Trade notification actions, by request id.
    Trade { id: u64, op: TradeOp },
    /// The user changed settings; persist and re-apply.
    ConfigChanged(Box<crate::config::Config>),
    /// Price check this text as if it had just been copied in game (`sextant check`).
    CheckText(String),
    /// Campaign guide step navigation.
    Guide(i32),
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
    Hideout,
    Whois,
    Quick(usize),
    Highlight(bool),
    Dismiss,
    Repeat,
}

/// Everything that wakes the engine thread.
pub enum Msg {
    Cmd(Cmd),
    /// A line of the game's Client.txt.
    Log(sextant_log::LogEvent),
    /// The focused window changed.
    Focus(sextant_platform::FocusEvent),
    /// The evdev hotkey listener saw a bound chord or wheel step.
    Hotkey(sextant_platform::HotkeyEvent),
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
