//! The user's configuration: `~/.config/sextant/config.toml`.
//!
//! Every field has a default, so a missing or partial file is fine. Unknown keys are ignored so a
//! newer config still loads in an older build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::action::Action;

/// Layer-shell namespace prefix and portal/desktop application id.
pub const APP_ID: &str = "dev.sextant.Sextant";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub leagues: Leagues,
    pub hotkeys: Hotkeys,
    pub price_check: PriceCheck,
    pub trade: Trade,
    pub stash: Stash,
    pub hud: Hud,
    pub map_check: MapCheck,
    /// Chat commands, each bindable to a hotkey.
    pub commands: Vec<ChatCommand>,
    /// Saved stash / vendor search strings shown in the notes panel.
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct General {
    /// `auto` follows whichever game window is focused; `poe1` / `poe2` pins one.
    pub game: GameChoice,
    /// pathofexile.com account name, for the stash tracker. The session itself is never here.
    pub account: Option<String>,
    /// UI scale multiplier applied on top of the output's scale.
    pub ui_scale: f32,
    /// Panel opacity, 0.3–1.0.
    pub opacity: f32,
    /// Only react to game hotkeys while the game window has focus.
    pub require_game_focus: bool,
    /// Explicit Client.txt paths; discovered automatically when empty.
    pub poe1_log: Option<PathBuf>,
    pub poe2_log: Option<PathBuf>,
    /// HTTP(S) proxy for every request.
    pub proxy: Option<String>,
    /// Higher contrast colours that do not rely on red/green.
    pub color_blind: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GameChoice {
    #[default]
    Auto,
    Poe1,
    Poe2,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Leagues {
    pub poe1: String,
    pub poe2: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum HotkeyBackend {
    /// Portal when a GlobalShortcuts backend exists, else evdev when readable, else none.
    #[default]
    Auto,
    /// xdg-desktop-portal GlobalShortcuts (Umbriel, KDE, GNOME, Hyprland, niri, COSMIC).
    Portal,
    /// Read `/dev/input` directly (needs the `input` group). Keys are observed, never swallowed.
    Evdev,
    /// No listener: bind keys in the compositor to `sextant trigger <action>`.
    None,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Hotkeys {
    pub backend: HotkeyBackend,
    /// Action id → chord (`alt+d`, `ctrl+shift+f5`). An empty chord leaves the action unbound.
    pub bindings: BTreeMap<String, String>,
    /// Ctrl+mouse wheel switches stash tabs (needs the evdev listener to see the wheel).
    pub stash_scroll: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PriceCheck {
    /// Use the game's advanced copy (Ctrl+Alt+C) so mod tiers and roll ranges are known.
    pub advanced_copy: bool,
    /// Milliseconds to wait for the game to put the item on the clipboard.
    pub clipboard_timeout_ms: u64,
    /// Put the previous clipboard contents back afterwards.
    pub restore_clipboard: bool,
    /// Search automatically when the panel opens.
    pub auto_search: bool,
    /// `quick`, `exact`, `broad` or `base`.
    pub default_profile: String,
    /// Percent of the rolled value used as the default minimum (e.g. 90).
    pub min_roll_percent: u8,
    pub online_only: bool,
    /// Only instant-buyout ("securable") listings.
    pub instant_buyout_only: bool,
    /// `any`, `1day`, `3days`, `1week`, `2weeks`.
    pub listed_within: String,
    pub include_item_level: bool,
    pub exclude_corrupted: bool,
    /// How many listings to fetch per search (multiples of 10, max 100).
    pub fetch_count: u8,
    /// Ask poeprices.info for a machine-learned estimate on PoE1 rares.
    pub poeprices: bool,
    /// Show poe.ninja values for uniques, gems, currency and other tracked items.
    pub ninja: bool,
    /// Where the panel opens: `auto` (opposite the cursor), `left`, `right`, `center`.
    pub panel_side: String,
    /// Close the panel when the game regains keyboard input and the pointer leaves it.
    pub close_on_game_input: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Trade {
    /// Show incoming / outgoing trade whisper notifications.
    pub notifications: bool,
    pub incoming: bool,
    pub outgoing: bool,
    /// One-line cards instead of full ones.
    pub compact: bool,
    /// `top-right`, `top-left`, `bottom-right`, `bottom-left`, `top`, `bottom`.
    pub position: String,
    pub max_visible: u8,
    /// Play a sound on a new incoming request / when the buyer joins the hideout.
    pub sound_on_request: bool,
    pub sound_on_join: bool,
    /// Highlight the sold item's stash cell when a card is expanded.
    pub highlight_stash: bool,
    /// Dismiss a card automatically after this many seconds (0 = never).
    pub auto_dismiss_secs: u32,
    /// Leave the party and say thanks automatically once the trade is accepted.
    pub auto_thanks: bool,
    /// Message templates. `{buyer}`, `{item}`, `{price}`, `{league}` are substituted.
    pub msg_thanks: String,
    pub msg_still_interested: String,
    pub msg_busy: String,
    pub msg_sold: String,
    /// Extra quick replies shown as buttons on each card.
    pub quick_replies: Vec<QuickReply>,
    /// Days of trade history to keep.
    pub history_days: u32,
    /// Forward incoming requests to a Telegram chat via a bot (both must be set).
    pub telegram_bot_token: Option<String>,
    pub telegram_chat_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct QuickReply {
    pub label: String,
    pub text: String,
    /// Close the notification after sending.
    #[serde(default)]
    pub dismiss: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Stash {
    /// Stash tabs the trade highlighter treats as quad tabs (24×24), by name.
    pub quad_tabs: Vec<String>,
    /// Colour of the highlight frame, `#rrggbb`.
    pub highlight_color: String,
    /// Draw the whole stash grid, not just the highlighted cell.
    pub show_grid: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Hud {
    /// Campaign guide widget.
    pub guide: bool,
    /// Session statistics (maps per hour, deaths, time in area).
    pub session: bool,
    /// `top-left`, `top-right`, `bottom-left`, `bottom-right`.
    pub position: String,
    /// Show optional quest steps in the guide.
    pub optional_steps: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MapCheck {
    /// Show map / waystone modifier warnings when inspecting.
    pub enabled: bool,
    /// Extra rules on top of the built-in list.
    pub rules: Vec<MapRule>,
    /// Ids or patterns of built-in rules to ignore.
    pub ignore: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MapRule {
    /// Case-insensitive regular expression matched against each modifier line.
    pub pattern: String,
    /// `deadly`, `warning`, `good` or `info`.
    pub severity: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ChatCommand {
    /// Stable id: bind it as `command:<id>`.
    pub id: String,
    pub label: String,
    /// Chat text. `{last}` is the last character that whispered you, `{char}` your character.
    pub text: String,
    /// Press Enter after pasting; otherwise the text is left in the chat box for editing.
    #[serde(default = "yes")]
    pub send: bool,
    /// Which game it applies to; both when absent.
    #[serde(default)]
    pub game: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    pub title: String,
    pub body: String,
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Config {
            general: General::default(),
            leagues: Leagues::default(),
            hotkeys: Hotkeys::default(),
            price_check: PriceCheck::default(),
            trade: Trade::default(),
            stash: Stash::default(),
            hud: Hud::default(),
            map_check: MapCheck::default(),
            commands: default_commands(),
            notes: default_notes(),
        }
    }
}

impl Default for General {
    fn default() -> Self {
        General {
            game: GameChoice::Auto,
            account: None,
            ui_scale: 1.0,
            opacity: 0.96,
            require_game_focus: true,
            poe1_log: None,
            poe2_log: None,
            proxy: None,
            color_blind: false,
        }
    }
}

impl Default for Leagues {
    fn default() -> Self {
        Leagues { poe1: "Standard".into(), poe2: "Standard".into() }
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        let pairs: &[(&str, &str)] = &[
            ("price-check", "alt+d"),
            ("inspect", "alt+q"),
            ("market", "alt+m"),
            ("wiki", "alt+w"),
            ("poedb", "alt+g"),
            ("stash-search", "alt+f"),
            ("toggle-overlay", "alt+f8"),
            ("settings", "alt+f7"),
            ("toggle-hud", "alt+f6"),
            ("command:hideout", "f5"),
            ("command:dnd", "f6"),
        ];
        Hotkeys {
            backend: HotkeyBackend::Auto,
            bindings: pairs.iter().map(|(a, c)| ((*a).to_owned(), (*c).to_owned())).collect(),
            stash_scroll: true,
        }
    }
}

impl Default for PriceCheck {
    fn default() -> Self {
        PriceCheck {
            advanced_copy: true,
            clipboard_timeout_ms: 350,
            restore_clipboard: true,
            auto_search: true,
            default_profile: "quick".into(),
            min_roll_percent: 90,
            online_only: true,
            instant_buyout_only: false,
            listed_within: "any".into(),
            include_item_level: false,
            exclude_corrupted: false,
            fetch_count: 20,
            poeprices: true,
            ninja: true,
            panel_side: "auto".into(),
            close_on_game_input: false,
        }
    }
}

impl Default for Trade {
    fn default() -> Self {
        Trade {
            notifications: true,
            incoming: true,
            outgoing: true,
            compact: false,
            position: "top-right".into(),
            max_visible: 5,
            sound_on_request: true,
            sound_on_join: true,
            highlight_stash: true,
            auto_dismiss_secs: 0,
            auto_thanks: false,
            msg_thanks: "Thank you, good luck!".into(),
            msg_still_interested: "Hi, are you still interested in {item} for {price}?".into(),
            msg_busy: "I'm busy right now, I'll invite you in a moment.".into(),
            msg_sold: "Sorry, {item} is already sold.".into(),
            quick_replies: vec![
                QuickReply { label: "1 min".into(), text: "One minute please.".into(), dismiss: false },
                QuickReply { label: "Sold".into(), text: "Sorry, {item} is already sold.".into(), dismiss: true },
            ],
            history_days: 14,
            telegram_bot_token: None,
            telegram_chat_id: None,
        }
    }
}

impl Default for Stash {
    fn default() -> Self {
        Stash { quad_tabs: Vec::new(), highlight_color: "#ffb347".into(), show_grid: false }
    }
}

impl Default for Hud {
    fn default() -> Self {
        Hud { guide: false, session: false, position: "top-left".into(), optional_steps: true }
    }
}

impl Default for MapCheck {
    fn default() -> Self {
        MapCheck { enabled: true, rules: Vec::new(), ignore: Vec::new() }
    }
}

fn default_commands() -> Vec<ChatCommand> {
    let cmd = |id: &str, label: &str, text: &str, send: bool| ChatCommand {
        id: id.into(),
        label: label.into(),
        text: text.into(),
        send,
        game: None,
    };
    vec![
        cmd("hideout", "Go to hideout", "/hideout", true),
        cmd("dnd", "Toggle Do Not Disturb", "/dnd", true),
        cmd("afk", "Toggle AFK", "/afk", true),
        cmd("leave", "Leave party", "/leave", true),
        cmd("exit", "Exit to character selection", "/exit", true),
        cmd("remaining", "Monsters remaining", "/remaining", true),
        cmd("passives", "Passive points summary", "/passives", true),
        cmd("played", "Time played", "/played", true),
        cmd("deaths", "Death count", "/deaths", true),
        cmd("kingsmarch", "Go to Kingsmarch", "/kingsmarch", true),
        cmd("invite-last", "Invite last whisperer", "/invite {last}", true),
        cmd("whois-last", "Who is last whisperer", "/whois {last}", true),
        cmd("reply", "Reply to last whisper", "@{last} ", false),
    ]
}

fn default_notes() -> Vec<Note> {
    vec![
        Note {
            title: "Vendor: movement speed boots".into(),
            body: "\"nne|rint\"".into(),
        },
        Note {
            title: "Vendor: linked sockets".into(),
            body: "\"-\\w-.-|(-\\w){4}\"".into(),
        },
    ]
}

/// Writes a file only its owner can read.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    // `mode` only applies to a new file; an old temporary file keeps its own.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(bytes)
}

impl Config {
    /// `$XDG_CONFIG_HOME/sextant` (or `~/.config/sextant`).
    pub fn dir() -> PathBuf {
        xdg("XDG_CONFIG_HOME", ".config")
    }

    /// `$XDG_CACHE_HOME/sextant`: downloaded game data and price indexes.
    pub fn cache_dir() -> PathBuf {
        xdg("XDG_CACHE_HOME", ".cache")
    }

    /// `$XDG_STATE_HOME/sextant`: trade history, guide progress.
    pub fn state_dir() -> PathBuf {
        xdg("XDG_STATE_HOME", ".local/state")
    }

    pub fn path() -> PathBuf {
        Self::dir().join("config.toml")
    }

    /// Loads the config, falling back to defaults when the file is missing. A file that fails to
    /// parse is reported and left untouched; defaults are used for this run.
    pub fn load() -> (Config, Option<String>) {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    if cfg.trade.telegram_bot_token.is_some() {
                        // A hand-written file may be world-readable; it holds a token.
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                    }
                    (cfg, None)
                }
                Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(format!("{}: {e}", path.display()))),
        }
    }

    /// Writes atomically (temp file + rename) so a crash never leaves half a config.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("toml.tmp");
        // Private: the file can hold a Telegram bot token on systems without a keyring.
        write_private(&tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Clamp values a hand-edited file may have pushed out of range.
    pub fn sanitize(&mut self) {
        self.general.ui_scale = self.general.ui_scale.clamp(0.5, 3.0);
        self.general.opacity = self.general.opacity.clamp(0.3, 1.0);
        self.price_check.min_roll_percent = self.price_check.min_roll_percent.clamp(1, 100);
        self.price_check.fetch_count = (self.price_check.fetch_count.clamp(10, 100) / 10) * 10;
        self.price_check.clipboard_timeout_ms = self.price_check.clipboard_timeout_ms.clamp(50, 3000);
        self.trade.max_visible = self.trade.max_visible.clamp(1, 12);
    }

    /// Bound actions with their chords, skipping unbound and unknown ones.
    pub fn bound_actions(&self) -> Vec<(Action, String)> {
        self.hotkeys
            .bindings
            .iter()
            .filter(|(_, chord)| !chord.trim().is_empty())
            .filter_map(|(id, chord)| Some((Action::parse(id)?, chord.trim().to_lowercase())))
            .filter(|(action, _)| match action {
                Action::Command(id) => self.commands.iter().any(|c| &c.id == id),
                _ => true,
            })
            .collect()
    }

    pub fn chord_for(&self, action: &Action) -> Option<&str> {
        self.hotkeys.bindings.get(&action.id()).map(String::as_str).filter(|c| !c.trim().is_empty())
    }

    pub fn command(&self, id: &str) -> Option<&ChatCommand> {
        self.commands.iter().find(|c| c.id == id)
    }
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
            home.join(fallback)
        })
        .join("sextant")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_round_trips_through_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let cfg: Config = toml::from_str("[leagues]\npoe2 = \"Runes of Aldur\"\n").unwrap();
        assert_eq!(cfg.leagues.poe2, "Runes of Aldur");
        assert_eq!(cfg.leagues.poe1, "Standard");
        assert!(cfg.trade.notifications);
        assert!(!cfg.commands.is_empty());
    }

    #[test]
    fn bound_actions_skip_unbound_and_unknown() {
        let mut cfg = Config::default();
        cfg.hotkeys.bindings.insert("market".into(), "".into());
        cfg.hotkeys.bindings.insert("bogus".into(), "alt+z".into());
        cfg.hotkeys.bindings.insert("command:missing".into(), "alt+y".into());
        let bound = cfg.bound_actions();
        assert!(bound.iter().any(|(a, c)| *a == Action::PriceCheck && c == "alt+d"));
        assert!(!bound.iter().any(|(a, _)| *a == Action::Market));
        assert!(!bound.iter().any(|(_, c)| c == "alt+z" || c == "alt+y"));
    }

    #[test]
    fn sanitize_clamps() {
        let mut cfg = Config::default();
        cfg.general.ui_scale = 40.0;
        cfg.price_check.fetch_count = 37;
        cfg.sanitize();
        assert_eq!(cfg.general.ui_scale, 3.0);
        assert_eq!(cfg.price_check.fetch_count, 30);
    }
}
