//! Everything a hotkey, the CLI, the tray or a compositor keybind can ask the app to do.

use std::fmt;

/// A user-triggerable action. `id()` is the stable name used in the config file, on the CLI
/// (`sextant trigger <id>`) and as the portal shortcut id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// Copy the hovered item and open the price panel.
    PriceCheck,
    /// Copy the hovered item and open the panel on the inspect tab (map mods, links, DPS).
    Inspect,
    /// Open the market search panel.
    Market,
    /// Open the hovered item's wiki page in the browser.
    Wiki,
    /// Open the hovered item on PoEDB in the browser.
    PoeDb,
    /// Highlight the hovered item's name through the game's stash search (Ctrl+F).
    StashSearch,
    /// Close the topmost panel, like Escape.
    Dismiss,
    /// Hide or show every overlay.
    ToggleOverlay,
    /// Open the settings window.
    Settings,
    /// Go to the other game's side of the overlay.
    SwitchGame,
    /// Start or stop the stopwatch in the session widget.
    TimerToggle,
    /// Set the stopwatch back to zero.
    TimerReset,
    /// Open the Build tab.
    Build,
    /// Open the build's passive tree, full screen.
    Tree,
    /// Open the market history tab.
    History,
    /// Open the Tools tab.
    Tools,
    /// Open the stash value tab (Path of Exile).
    Stash,
    /// Open the merchant sales tab.
    Sales,
    /// Read the stash again and record its value.
    StashRefresh,
    /// Reopen the last price check.
    RepeatCheck,
    /// Show what the searches being watched found last.
    LiveShow,

    /// Hide or show the guide / session widget, keeping which of the two is turned on.
    ToggleHud,
    /// Advance or rewind the campaign guide by one step.
    GuideNext,
    GuidePrev,
    /// Open the whole route with the current step in full (Tools → Guide).
    Guide,
    /// Open the session view: totals, map history, levels, the session log (Tools → Session).
    Session,
    /// Stop the session clock, or start it again.
    SessionPause,
    /// Start a new session now.
    SessionReset,
    /// Stash tab navigation (sent as arrow keys while the stash is open).
    StashTabPrev,
    StashTabNext,
    /// Act on the expanded trade notification, or the oldest incoming one.
    TradeInvite,
    TradeStart,
    TradeThanks,
    TradeStillInterested,
    TradeDismiss,
    TradeBusy,
    TradeSold,
    TradeKick,
    TradeHideout,
    /// Choose which trade notification those act on.
    TradeNext,
    TradePrev,
    /// Run a chat command from the config by its id (`hideout`, `dnd`, ...).
    Command(String),
    /// Exit the app.
    Quit,
}

impl Action {
    /// Built-in actions in the order the settings window lists them.
    pub const BUILTIN: &'static [Action] = &[
        Action::PriceCheck,
        Action::Inspect,
        Action::Market,
        Action::Wiki,
        Action::PoeDb,
        Action::StashSearch,
        Action::Dismiss,
        Action::ToggleOverlay,
        Action::Settings,
        Action::SwitchGame,
        Action::Build,
        Action::Tree,
        Action::History,
        Action::Tools,
        Action::Stash,
        Action::Sales,
        Action::StashRefresh,
        Action::RepeatCheck,
        Action::LiveShow,
        Action::TimerToggle,
        Action::TimerReset,
        Action::ToggleHud,
        Action::GuideNext,
        Action::GuidePrev,
        Action::Guide,
        Action::Session,
        Action::SessionPause,
        Action::SessionReset,
        Action::StashTabPrev,
        Action::StashTabNext,
        Action::TradeInvite,
        Action::TradeStart,
        Action::TradeThanks,
        Action::TradeStillInterested,
        Action::TradeDismiss,
        Action::TradeBusy,
        Action::TradeSold,
        Action::TradeKick,
        Action::TradeHideout,
        Action::TradeNext,
        Action::TradePrev,
    ];

    pub fn id(&self) -> String {
        match self {
            Action::PriceCheck => "price-check".into(),
            Action::Inspect => "inspect".into(),
            Action::Market => "market".into(),
            Action::Wiki => "wiki".into(),
            Action::PoeDb => "poedb".into(),
            Action::StashSearch => "stash-search".into(),
            Action::Dismiss => "dismiss".into(),
            Action::ToggleOverlay => "toggle-overlay".into(),
            Action::Settings => "settings".into(),
            Action::SwitchGame => "switch-game".into(),
            Action::Build => "build".into(),
            Action::Tree => "tree".into(),
            Action::History => "history".into(),
            Action::Tools => "tools".into(),
            Action::Stash => "stash".into(),
            Action::Sales => "sales".into(),
            Action::StashRefresh => "stash-refresh".into(),
            Action::RepeatCheck => "repeat-check".into(),
            Action::LiveShow => "live-show".into(),
            Action::TradeBusy => "trade-busy".into(),
            Action::TradeSold => "trade-sold".into(),
            Action::TradeKick => "trade-kick".into(),
            Action::TradeHideout => "trade-hideout".into(),
            Action::TradeNext => "trade-next".into(),
            Action::TradePrev => "trade-prev".into(),
            Action::TimerToggle => "timer-toggle".into(),
            Action::TimerReset => "timer-reset".into(),
            Action::ToggleHud => "toggle-hud".into(),
            Action::GuideNext => "guide-next".into(),
            Action::GuidePrev => "guide-prev".into(),
            Action::Guide => "guide".into(),
            Action::Session => "session".into(),
            Action::SessionPause => "session-pause".into(),
            Action::SessionReset => "session-reset".into(),
            Action::StashTabPrev => "stash-tab-prev".into(),
            Action::StashTabNext => "stash-tab-next".into(),
            Action::TradeInvite => "trade-invite".into(),
            Action::TradeStart => "trade-start".into(),
            Action::TradeThanks => "trade-thanks".into(),
            Action::TradeStillInterested => "trade-still-interested".into(),
            Action::TradeDismiss => "trade-dismiss".into(),
            Action::Command(id) => format!("command:{id}"),
            Action::Quit => "quit".into(),
        }
    }

    pub fn parse(id: &str) -> Option<Action> {
        if let Some(cmd) = id.strip_prefix("command:") {
            return (!cmd.is_empty()).then(|| Action::Command(cmd.to_owned()));
        }
        if id == "quit" {
            return Some(Action::Quit);
        }
        Action::BUILTIN.iter().find(|a| a.id() == id).cloned()
    }

    /// One-line description shown in settings and in the portal's shortcut dialog.
    pub fn describe(&self) -> String {
        match self {
            Action::PriceCheck => "Price check the item under the cursor".into(),
            Action::Inspect => "Inspect the item under the cursor (map modifiers, DPS, links)".into(),
            Action::Market => "Open market search".into(),
            Action::Wiki => "Open the item's wiki page".into(),
            Action::PoeDb => "Open the item on PoEDB".into(),
            Action::StashSearch => "Search the stash for the hovered item".into(),
            Action::Dismiss => "Close the topmost panel".into(),
            Action::ToggleOverlay => "Show or hide all overlays".into(),
            Action::Settings => "Open settings".into(),
            Action::SwitchGame => "Switch between Path of Exile and Path of Exile 2".into(),
            Action::Build => "Open your build".into(),
            Action::Tree => "Open the passive tree viewer".into(),
            Action::History => "Open market history".into(),
            Action::Tools => "Open tools (search strings, sheets, timers)".into(),
            Action::Stash => "Open the stash tracker".into(),
            Action::Sales => "Open merchant sales".into(),
            Action::StashRefresh => "Refresh the stash tracker".into(),
            Action::RepeatCheck => "Reopen the last price check".into(),
            Action::LiveShow => "Live search: show the latest results".into(),
            Action::TradeBusy => "Trade: say you are busy".into(),
            Action::TradeSold => "Trade: say the item is sold".into(),
            Action::TradeKick => "Trade: kick the buyer from the party".into(),
            Action::TradeHideout => "Trade: go to the seller's hideout".into(),
            Action::TradeNext => "Trade: select the next notification".into(),
            Action::TradePrev => "Trade: select the previous notification".into(),
            Action::TimerToggle => "Start or stop the stopwatch".into(),
            Action::TimerReset => "Reset the stopwatch".into(),
            Action::ToggleHud => "Show or hide the HUD (guide and session widget)".into(),
            Action::GuideNext => "Campaign guide: next step".into(),
            Action::GuidePrev => "Campaign guide: previous step".into(),
            Action::Guide => "Campaign guide: open the whole route".into(),
            Action::Session => "Session: open totals, map history and the session log".into(),
            Action::SessionPause => "Session: pause or resume the clock".into(),
            Action::SessionReset => "Session: start a new session".into(),
            Action::StashTabPrev => "Previous stash tab".into(),
            Action::StashTabNext => "Next stash tab".into(),
            Action::TradeInvite => "Trade: invite the buyer".into(),
            Action::TradeStart => "Trade: open the trade window".into(),
            Action::TradeThanks => "Trade: say thanks and record the trade".into(),
            Action::TradeStillInterested => "Trade: ask if still interested".into(),
            Action::TradeDismiss => "Trade: dismiss the notification".into(),
            Action::Command(id) => format!("Chat command “{id}”"),
            Action::Quit => "Quit Sextant".into(),
        }
    }

    /// Whether the action only makes sense while the game has keyboard focus. Hotkeys for these
    /// are ignored (and, with the evdev backend, never even considered) in other windows.
    pub fn needs_game_focus(&self) -> bool {
        !matches!(self, Action::Settings | Action::ToggleOverlay | Action::Quit | Action::Dismiss | Action::Market | Action::SwitchGame | Action::Build | Action::TimerToggle | Action::TimerReset | Action::Tree | Action::History | Action::Tools | Action::Stash | Action::Sales | Action::StashRefresh | Action::RepeatCheck | Action::LiveShow | Action::Guide | Action::Session | Action::SessionPause | Action::SessionReset)
    }
}

impl Action {
    /// Whether running the action types into whatever window has the keyboard.
    pub fn sends_keys(&self) -> bool {
        matches!(
            self,
            Action::PriceCheck
                | Action::Inspect
                | Action::Wiki
                | Action::PoeDb
                | Action::StashSearch
                | Action::StashTabPrev
                | Action::StashTabNext
                | Action::TradeInvite
                | Action::TradeStart
                | Action::TradeThanks
                | Action::TradeStillInterested
                | Action::TradeBusy
                | Action::TradeSold
                | Action::TradeKick
                | Action::TradeHideout
                | Action::Command(_)
        )
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for a in Action::BUILTIN {
            assert_eq!(Action::parse(&a.id()).as_ref(), Some(a));
        }
        assert_eq!(Action::parse("command:hideout"), Some(Action::Command("hideout".into())));
        assert_eq!(Action::parse("command:"), None);
        assert_eq!(Action::parse("nope"), None);
    }
}
