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
    /// Merchant sales: polling and what a new sale does.
    pub sales: Sales,
    pub hud: Hud,
    pub map_check: MapCheck,
    pub builds: Builds,
    /// Chat commands, each bindable to a hotkey.
    pub commands: Vec<ChatCommand>,
    /// Saved stash / vendor search strings shown in the notes panel.
    pub notes: Vec<Note>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct General {
    /// `auto` shows the game being played and nothing of the other, switching when the other
    /// game's window takes focus; `both` shows the two side by side with a switch between them;
    /// `poe1` / `poe2` pins one.
    pub game: GameChoice,
    /// pathofexile.com account name, for the stash tracker. The session itself is never here.
    pub account: Option<String>,
    /// Panel opacity, 0.3–1.0.
    pub opacity: f32,
    /// Size of the panel, trade cards, HUD and notices in percent, 60–200.
    pub ui_scale: u32,
    /// Only react to game hotkeys while the game window has focus.
    pub require_game_focus: bool,
    /// Explicit Client.txt paths; discovered automatically when empty.
    pub poe1_log: Option<PathBuf>,
    pub poe2_log: Option<PathBuf>,
    /// The character you play in each game. Deaths, level-ups and the levelling guide follow
    /// it; `{char}` in chat commands is its name. Empty follows the first character the log
    /// shows levelling up or dying.
    pub poe1_character: Option<String>,
    pub poe2_character: Option<String>,
    /// Your own rules for recognising the game window, tried before the built-in ones: a game
    /// (`poe1` / `poe2`) with a window class and/or title, `*` matching anything.
    pub window_rules: Vec<sextant_platform::WindowRule>,
    /// HTTP(S) proxy for every request.
    pub proxy: Option<String>,
    /// Colours that do not rely on telling red from green (blue / yellow / vermilion).
    pub color_blind: bool,
    /// Turn off animations in every overlay and the settings window: things jump into place
    /// instead of sliding, and colours change with only a very short fade.
    pub reduce_motion: bool,
    /// Tell Sextant's price service once a day that one more player was here, and how many
    /// requests went to each site. Off unless the player turns it on; see `sextant_net::usage`.
    pub share_usage: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GameChoice {
    /// The game being played, and only it.
    #[default]
    Auto,
    /// Both games, with a switch between them.
    Both,
    Poe1,
    Poe2,
}

impl GameChoice {
    /// Whether the overlay shows `game` while `active` is the game in front.
    pub fn shows(self, game: sextant_core::Game, active: sextant_core::Game) -> bool {
        match self {
            GameChoice::Auto => game == active,
            GameChoice::Both => true,
            GameChoice::Poe1 => game == sextant_core::Game::Poe1,
            GameChoice::Poe2 => game == sextant_core::Game::Poe2,
        }
    }

    /// Whether `game` is played at all: watched, switched to, given data. In `Auto` that is
    /// either game, since the one played can change.
    pub fn plays(self, game: sextant_core::Game) -> bool {
        match self {
            GameChoice::Auto | GameChoice::Both => true,
            GameChoice::Poe1 => game == sextant_core::Game::Poe1,
            GameChoice::Poe2 => game == sextant_core::Game::Poe2,
        }
    }

    /// Whether the active game follows the focused game window.
    pub fn follows_focus(self) -> bool {
        matches!(self, GameChoice::Auto | GameChoice::Both)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Leagues {
    pub poe1: String,
    pub poe2: String,
    /// The league was looked up, not typed: it follows the current challenge league, checked at
    /// each start, so a new league (or the end of one) is picked up without the user.
    pub auto_poe1: bool,
    pub auto_poe2: bool,
}

impl Leagues {
    /// Whether game `i` (0 for PoE 1, 1 for PoE 2) follows the current league by itself.
    pub fn is_auto(&self, i: usize) -> bool {
        if i == 0 { self.auto_poe1 } else { self.auto_poe2 }
    }

    /// Sets game `i`'s league; `auto` says it was looked up rather than chosen.
    pub fn set(&mut self, i: usize, name: String, auto: bool) {
        if i == 0 {
            (self.poe1, self.auto_poe1) = (name, auto);
        } else {
            (self.poe2, self.auto_poe2) = (name, auto);
        }
    }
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
    /// Action id → chord (`ctrl+d`, `ctrl+shift+f5`). An empty chord leaves the action unbound.
    pub bindings: BTreeMap<String, String>,
    /// Which set of default bindings `bindings` was last brought up to (see
    /// [`Hotkeys::migrate`]). A file from before this field existed reads as 0.
    #[serde(default)]
    pub defaults_version: u32,
    /// Ctrl+mouse wheel switches stash tabs (needs the evdev listener to see the wheel).
    pub stash_scroll: bool,
    /// Windows only: while the game has focus, the keyboard and mouse hooks keep a hotkey's keys
    /// (and a bound Ctrl+wheel) from reaching the game too. Ignored on Linux, where evdev only
    /// observes and the portal or compositor decides.
    pub swallow: bool,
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
    /// Profiles for kinds of items, by kind (`relic`, `unique`, `map`, `gem`, `unmodifiable`,
    /// `base`, `magic`, `rare`; see `CheckKind`). A kind that is not listed, or an empty value,
    /// starts with `default_profile`. When an item is several kinds, the most specific listed
    /// one decides, in that order.
    pub kind_profiles: BTreeMap<String, String>,
    /// Percent of the rolled value used as the default minimum (e.g. 90).
    pub min_roll_percent: u8,
    pub online_only: bool,
    /// Only instant-buyout ("securable") listings.
    pub instant_buyout_only: bool,
    /// `any`, or one of the trade site's ages: `1hour`, `3hours`, `12hours`, `1day`, `3days`,
    /// `1week`, `2weeks`, `1month`, `2months`.
    pub listed_within: String,
    pub include_item_level: bool,
    pub exclude_corrupted: bool,
    /// How many listings to fetch per search (multiples of 10, max 100).
    pub fetch_count: u8,
    /// The old default of 20 listings was lowered once: the second request for them is what used
    /// up the trade site's limits first. A file from before reads as `false` (not the struct's
    /// default, which is `true`).
    #[serde(default)]
    pub fetch_lowered: bool,
    /// Ask poeprices.info for a machine-learned estimate on PoE1 rares. Off by default: in
    /// December 2026 its address showed a domain parking page (see [`PriceCheck::migrate`]).
    pub poeprices: bool,
    /// The poeprices switch was turned off once, when the service's address was found parked; a
    /// file from before reads as `false` (not the struct's default, which is `true`).
    #[serde(default)]
    pub poeprices_retired: bool,
    /// Show poe.ninja values for uniques, gems, currency and other tracked items.
    pub ninja: bool,
    /// Where the panel opens over the game window: `auto` (left of the inventory, so neither the
    /// item nor its tooltip is covered), `left`, `right` or `center`.
    pub panel_side: String,
    /// Which sellers a search starts with: `available` (instant buyout and in person),
    /// `securable` (instant buyout), `onlineleague`, `online` or `any`. Empty: decided by
    /// `online_only` and `instant_buyout_only`.
    pub status: String,
    /// Buyout currency a search starts with (`chaos`, `divine`, `chaos_divine`, `exalted`...).
    /// Empty: any currency.
    pub price_currency: String,
    /// Show one listing per seller account.
    pub collapse_by_account: bool,
    /// Percent of the rolled value the Broad profile uses as the minimum.
    pub broad_roll_percent: u8,
    /// Broad was set below Quick once: both used to start at 90, which left Broad nothing to
    /// loosen. A file from before reads as `false` (not the struct's default, which is `true`).
    #[serde(default)]
    pub broad_widened: bool,
    /// The Exact profile also caps each stat at the item's own roll.
    pub exact_sets_max: bool,
    /// What a bulk exchange search pays with, as exchange ids (`chaos`, `divine`). Empty: the
    /// game's usual currencies.
    pub exchange_have: Vec<String>,
    /// When signed in, send whispers through the trade site instead of typing them into chat.
    pub direct_whisper: bool,
    /// A click in the game closes the panel (the click still reaches the game).
    pub close_on_click: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Trade {
    /// Show incoming / outgoing trade whisper notifications.
    pub notifications: bool,
    pub incoming: bool,
    pub outgoing: bool,
    /// Short cards: who, what tags and follow-up messages; the rest opens with the card.
    pub compact: bool,
    /// `top-right`, `top-left`, `bottom-right`, `bottom-left`, `top`, `bottom`.
    pub position: String,
    pub max_visible: u8,
    /// Play a sound on a new incoming request / when the buyer joins the hideout.
    pub sound_on_request: bool,
    pub sound_on_join: bool,
    /// Play a sound when a watched search finds a new listing.
    pub sound_on_live: bool,
    /// Highlight the sold item's stash cell when a card is expanded.
    pub highlight_stash: bool,
    /// Dismiss a card automatically after this many seconds (0 = never).
    pub auto_dismiss_secs: u32,
    /// Message templates. `{player}` (or `{buyer}`), `{item}`, `{price}`, `{league}` are
    /// substituted.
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
    /// Post incoming requests to a Discord channel through a webhook of its own. The address is
    /// as good as a password; it is kept in the keyring where there is one.
    pub discord_webhook: Option<String>,
    /// Forward only while the player is AFK or the game is not in front.
    pub forward_only_away: bool,
    /// Players whose trade whispers are dropped (character names, any letter case).
    pub ignored: Vec<String>,
    /// Close a buyer's card when they leave your hideout without trading.
    pub auto_dismiss_on_leave: bool,
    /// Your hideout's name in each game, so "the buyer is here" is not said in someone else's
    /// hideout. Empty lets Sextant take the hideout you enter most.
    pub poe1_hideout: Option<String>,
    pub poe2_hideout: Option<String>,
    /// Show a banner over the trade cards while the game is in AFK or Do Not Disturb mode.
    pub show_away: bool,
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
    /// Read the stash again every this many minutes while the game runs (0 = only on request;
    /// otherwise at least 10, so the site's rate limit is never the bottleneck).
    pub auto_refresh_minutes: u32,
    /// Names of the only tabs to read and value; empty reads every tab.
    pub only_tabs: Vec<String>,
    /// Also value what the league's characters wear and carry.
    pub characters: bool,
    /// Calibration of the highlight frame: horizontal and vertical shift in pixels of a
    /// 1080-pixel-high game window, and a size correction in percent (100 = as measured).
    pub grid_offset_x: f32,
    pub grid_offset_y: f32,
    pub grid_scale_percent: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sales {
    /// Ask the trade site for new merchant sales every this many minutes while the game runs
    /// (0 = only on request; otherwise at least 15, the endpoint's budget is small).
    pub poll_minutes: u32,
    /// Show a toast when a sale is found.
    pub notify: bool,
    /// Play a sound when a sale is found.
    pub sound: bool,
    /// Currency totals and the income chart are converted into (trade id: `chaos`, `divine`,
    /// `exalted`); empty picks divine.
    pub currency: String,
    /// Minutes east of UTC that a day starts at for the income chart; empty uses this
    /// computer's time zone.
    pub utc_offset_minutes: Option<i32>,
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
    /// Lines of the session widget, each on its own switch: the area with its kind and time,
    /// the character's level, the experience penalty, AFK / Do Not Disturb, the map timer,
    /// campaign act splits, monsters remaining, and the session totals.
    pub area: bool,
    pub level: bool,
    pub xp: bool,
    pub away: bool,
    pub map_timer: bool,
    pub splits: bool,
    pub monsters: bool,
    pub stats: bool,
    /// Bandit quest choice the guide's route is written for: `kill-all`, `alira`, `kraityn`
    /// or `oak` (Path of Exile).
    pub bandit: String,
    /// The guide's route: on is a fresh league start, which collects every waypoint, trial
    /// and quest reward; off is a rerun with twink gear, which skips what it does not need.
    pub league_start: bool,
    /// Folder with zone layout pictures of your own. None are bundled; when the folder holds
    /// the files the guide names for a zone, they are shown under the current step.
    pub layout_dir: Option<PathBuf>,
    /// Kinds of quest reward the guide and its HUD card leave out: `gem`, `flask`, `gear`,
    /// `other`, `vendor`. Empty shows every reward. Quest items and books of skill are always
    /// shown, and no step or objective is ever hidden by this.
    pub hide_rewards: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MapCheck {
    /// Show map / waystone modifier warnings when inspecting.
    pub enabled: bool,
    /// Extra rules on top of the built-in list.
    pub rules: Vec<MapRule>,
    /// Ids of built-in rules to ignore (older files named them by label; those are rewritten to
    /// ids when the file is loaded, and entries that match nothing are kept and reported).
    pub ignore: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MapRule {
    /// Text matched against each modifier line: plain text is a case-insensitive substring;
    /// `/…/` is a case-insensitive regular expression.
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
    /// Chat text. `{last}` is the last character that whispered you, `{char}` your own
    /// character (known once the game log has named it).
    pub text: String,
    /// Press Enter after pasting; otherwise the text is left in the chat box for editing.
    #[serde(default = "yes")]
    pub send: bool,
    /// Which game it applies to: `poe1` or `poe2`; both when absent.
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
            // Empty on a fresh install: the engine then picks the current challenge league.
            leagues: Leagues { poe1: String::new(), poe2: String::new(), ..Leagues::default() },
            hotkeys: Hotkeys::default(),
            price_check: PriceCheck::default(),
            trade: Trade::default(),
            stash: Stash::default(),
            sales: Sales::default(),
            hud: Hud::default(),
            map_check: MapCheck::default(),
            builds: Builds::default(),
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
            opacity: 0.96,
            ui_scale: 100,
            require_game_focus: true,
            poe1_log: None,
            poe2_log: None,
            poe1_character: None,
            poe2_character: None,
            window_rules: Vec::new(),
            proxy: None,
            color_blind: false,
            reduce_motion: false,
            share_usage: false,
        }
    }
}

impl Default for Leagues {
    fn default() -> Self {
        Leagues { poe1: "Standard".into(), poe2: "Standard".into(), auto_poe1: false, auto_poe2: false }
    }
}

/// The current set of default bindings; see [`Hotkeys::migrate`].
pub const HOTKEY_DEFAULTS_VERSION: u32 = 2;

/// Version 1: Path of Exile 2's WASD movement puts W, A, S, D, Q, E, R, T and F under the left
/// hand, and players hold Alt (item labels) while moving and casting, so Alt+W, Alt+D and Alt+Q
/// fired by accident. Price check moves to Ctrl+D, the key other overlays use; inspect, wiki and
/// PoEDB start unbound. (action, old default, new default; empty is unbound.)
const HOTKEY_DEFAULTS_V1: &[(&str, &str, &str)] = &[("price-check", "alt+d", "ctrl+d"), ("inspect", "alt+q", ""), ("wiki", "alt+w", ""), ("poedb", "alt+g", "")];

/// Version 2: inspect gets a key again, one off the movement and skill keys. Not Ctrl+V, which is
/// paste everywhere and what Sextant itself sends to paste into the game. (action, new default.)
const HOTKEY_DEFAULTS_V2: &[(&str, &str)] = &[("inspect", "alt+v")];

impl Hotkeys {
    /// Brings bindings written under older defaults up to the current ones. Only a binding that
    /// still holds the old default changes: one the user picked is kept, and so is an old default
    /// whose new chord is already taken by another action. An action that gets its first default
    /// is bound only if it has no entry at all. Returns whether anything changed.
    pub fn migrate(&mut self) -> bool {
        if self.defaults_version >= HOTKEY_DEFAULTS_VERSION {
            return false;
        }
        let mut changed = false;
        let same_chord = |a: &str, b: &str| sextant_platform::Chord::parse(a.trim()).ok().zip(sextant_platform::Chord::parse(b.trim()).ok()).is_some_and(|(a, b)| a == b);
        for (action, old, new) in HOTKEY_DEFAULTS_V1.iter().filter(|_| self.defaults_version < 1) {
            if !self.bindings.get(*action).is_some_and(|c| same_chord(c, old)) {
                continue;
            }
            if new.is_empty() {
                self.bindings.remove(*action);
            } else if self.bindings.iter().any(|(a, c)| a != action && same_chord(c, new)) {
                continue;
            } else {
                self.bindings.insert((*action).to_owned(), (*new).to_owned());
            }
            changed = true;
        }
        for (action, new) in HOTKEY_DEFAULTS_V2 {
            let chord = sextant_platform::Chord::parse(new).ok();
            if self.bindings.contains_key(*action) || self.bindings.values().any(|c| sextant_platform::Chord::parse(c.trim()).ok() == chord) {
                continue;
            }
            self.bindings.insert((*action).to_owned(), (*new).to_owned());
            changed = true;
        }
        self.defaults_version = HOTKEY_DEFAULTS_VERSION;
        changed
    }
}

impl Default for Hotkeys {
    fn default() -> Self {
        // Kept off Alt with the movement and skill keys (see HOTKEY_DEFAULTS_V1).
        let pairs: &[(&str, &str)] = &[
            ("price-check", "ctrl+d"),
            ("inspect", "alt+v"),
            ("market", "alt+m"),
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
            defaults_version: HOTKEY_DEFAULTS_VERSION,
            stash_scroll: true,
            swallow: true,
        }
    }
}

impl PriceCheck {
    /// Brings a config from before December 2026 up to date, each change once. Returns whether
    /// anything changed.
    ///
    /// * poeprices.info is turned off: its address now shows a domain parking page, and the item
    ///   text would go to whoever holds the domain. It can be turned on again in Settings.
    /// * Broad moves below Quick where both still hold the old default of 90.
    /// * A search loads 10 listings where it still holds the old default of 20.
    pub fn migrate(&mut self) -> bool {
        let mut changed = false;
        if !std::mem::replace(&mut self.poeprices_retired, true) {
            changed |= std::mem::replace(&mut self.poeprices, false);
        }
        if !std::mem::replace(&mut self.broad_widened, true) && (self.min_roll_percent, self.broad_roll_percent) == (90, 90) {
            self.broad_roll_percent = Self::default().broad_roll_percent;
            changed = true;
        }
        if !std::mem::replace(&mut self.fetch_lowered, true) && self.fetch_count == 20 {
            self.fetch_count = Self::default().fetch_count;
            changed = true;
        }
        changed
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
            kind_profiles: BTreeMap::new(),
            min_roll_percent: 90,
            online_only: true,
            instant_buyout_only: false,
            listed_within: "any".into(),
            include_item_level: false,
            exclude_corrupted: true,
            fetch_count: 10,
            fetch_lowered: true,
            poeprices: false,
            poeprices_retired: true,
            ninja: true,
            panel_side: "auto".into(),
            status: String::new(),
            price_currency: String::new(),
            collapse_by_account: false,
            broad_roll_percent: 75,
            broad_widened: true,
            exact_sets_max: true,
            exchange_have: Vec::new(),
            direct_whisper: true,
            close_on_click: true,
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
            sound_on_live: true,
            highlight_stash: true,
            auto_dismiss_secs: 0,
            msg_thanks: "Thank you, good luck!".into(),
            msg_still_interested: "Hi, are you still interested in {item} for {price}?".into(),
            msg_busy: "I'm busy right now — I'll invite you in a moment.".into(),
            msg_sold: "Sorry, {item} is already sold.".into(),
            quick_replies: vec![
                QuickReply { label: "1 min".into(), text: "One minute, please.".into(), dismiss: false },
            ],
            history_days: 14,
            telegram_bot_token: None,
            telegram_chat_id: None,
            discord_webhook: None,
            forward_only_away: false,
            ignored: Vec::new(),
            auto_dismiss_on_leave: false,
            poe1_hideout: None,
            poe2_hideout: None,
            show_away: true,
        }
    }
}

/// The Build tab and the passive tree viewer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Builds {
    /// The game's `BuildPlanner` folder, when Sextant should not look for it itself.
    pub planner_dir: Option<String>,
    /// Draw the passives with the game's own icons (downloaded once into the cache).
    pub tree_art: bool,
    /// The Path of Building folder for each game, when Sextant should not look for it itself.
    /// Sextant runs it, without its window, to compare an item with the build's gear.
    pub poe1_pob: Option<PathBuf>,
    pub poe2_pob: Option<PathBuf>,
    /// Ask Path of Building what the inspected item would do to the whole character.
    pub pob_compare: bool,
}

impl Default for Builds {
    fn default() -> Self {
        Builds { planner_dir: None, tree_art: true, poe1_pob: None, poe2_pob: None, pob_compare: true }
    }
}

impl Builds {
    /// The Path of Building folder set for `game`.
    pub fn pob_dir(&self, game: sextant_core::Game) -> Option<&Path> {
        match game {
            sextant_core::Game::Poe1 => self.poe1_pob.as_deref(),
            sextant_core::Game::Poe2 => self.poe2_pob.as_deref(),
        }
    }
}

impl Default for Stash {
    fn default() -> Self {
        Stash {
            quad_tabs: Vec::new(),
            highlight_color: "#ffb347".into(),
            show_grid: false,
            auto_refresh_minutes: 0,
            only_tabs: Vec::new(),
            characters: true,
            grid_offset_x: 0.0,
            grid_offset_y: 0.0,
            grid_scale_percent: 100.0,
        }
    }
}

impl Default for Sales {
    fn default() -> Self {
        Sales { poll_minutes: 15, notify: true, sound: true, currency: String::new(), utc_offset_minutes: None }
    }
}

impl Default for Hud {
    fn default() -> Self {
        Hud {
            guide: false,
            session: false,
            position: "top-left".into(),
            optional_steps: true,
            area: true,
            level: true,
            xp: true,
            away: true,
            map_timer: true,
            splits: true,
            monsters: true,
            stats: true,
            bandit: "kill-all".into(),
            league_start: true,
            layout_dir: None,
            hide_rewards: Vec::new(),
        }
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
        // In Path of Exile 2 the town of that name is part of the campaign, reached by waypoint.
        ChatCommand { game: Some("poe1".into()), ..cmd("kingsmarch", "Go to Kingsmarch", "/kingsmarch", true) },
        cmd("invite-last", "Invite last whisperer", "/invite {last}", true),
        cmd("whois-last", "Look up last whisperer (/whois)", "/whois {last}", true),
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
#[cfg(unix)]
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    // `mode` only applies to a new file; an old temporary file keeps its own.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(bytes)
}

/// Writes a file only its owner can read: its DACL is replaced by a protected one that names
/// only this user (and SYSTEM), so the profile folder's inherited entries (Administrators) no
/// longer apply. The new DACL is set before any byte is written, and survives the rename that
/// [`Config::save_to`] and the store do afterwards.
#[cfg(windows)]
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    // WRITE_DAC to replace the DACL, READ_CONTROL to go with it, and plain writing.
    const WRITE_DAC: u32 = 0x0004_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).access_mode(FILE_GENERIC_WRITE | WRITE_DAC | READ_CONTROL).open(path)?;
    crate::os::win::restrict_file(&f)?;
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
    /// parse is reported and defaults are used for this run; the file itself is never lost,
    /// because [`Config::save_to`] copies an unparseable file aside before replacing it.
    pub fn load() -> (Config, Option<String>) {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> (Config, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut cfg) => {
                    cfg.sanitize();
                    // In memory only, like everything else here: the file changes on the next save.
                    cfg.hotkeys.migrate();
                    cfg.price_check.migrate();
                    if cfg.trade.telegram_bot_token.is_some() || cfg.trade.discord_webhook.is_some() {
                        // A hand-written file may be world-readable; it holds a secret.
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt as _;
                            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
                        }
                        // A file copied in keeps the ACL it came with; make it owner-only.
                        #[cfg(windows)]
                        let _ = crate::os::win::restrict_path(path);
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
        // A hand-edited file with a typo holds work (commands, replies, rules) that the defaults
        // about to be written do not: keep it.
        // That includes a file that is not UTF-8 text (saved in Latin-1 by an editor).
        match std::fs::read(path) {
            Ok(old) if std::str::from_utf8(&old).ok().is_none_or(|text| toml::from_str::<Config>(text).is_err()) => {
                let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let aside = path.with_extension(format!("toml.bad-{secs}"));
                write_private(&aside, &old).map_err(|e| format!("{}: {e} (the unreadable config was not replaced)", aside.display()))?;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            // A file that cannot even be read (left owned by root, say) is moved aside whole:
            // the defaults this run started with must not take its place unseen.
            Err(e) => {
                crate::store::quarantine(path).ok_or_else(|| format!("{}: {e} (it could not be moved aside, so it was not replaced)", path.display()))?;
            }
        }
        let tmp = path.with_extension("toml.tmp");
        // Private: the file can hold a Telegram bot token or a Discord webhook on systems without a keyring.
        write_private(&tmp, text.as_bytes()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Clamp values a hand-edited file may have pushed out of range.
    pub fn sanitize(&mut self) {
        // `clamp` lets NaN through.
        self.general.opacity = if self.general.opacity.is_nan() { 0.96 } else { self.general.opacity.clamp(0.3, 1.0) };
        self.general.ui_scale = self.general.ui_scale.clamp(60, 200);
        self.price_check.min_roll_percent = self.price_check.min_roll_percent.clamp(1, 100);
        self.price_check.broad_roll_percent = self.price_check.broad_roll_percent.clamp(1, 100);
        self.price_check.exchange_have.retain(|h| !h.trim().is_empty());
        self.price_check.kind_profiles.retain(|kind, profile| !profile.trim().is_empty() && sextant_core::CheckKind::ALL.iter().any(|k| k.id() == kind));
        self.price_check.fetch_count = (self.price_check.fetch_count.clamp(10, 100) / 10) * 10;
        self.price_check.clipboard_timeout_ms = self.price_check.clipboard_timeout_ms.clamp(50, 3000);
        self.trade.max_visible = self.trade.max_visible.clamp(1, 12);
        if self.stash.auto_refresh_minutes != 0 {
            self.stash.auto_refresh_minutes = self.stash.auto_refresh_minutes.clamp(10, 24 * 60);
        }
        if self.sales.poll_minutes != 0 {
            self.sales.poll_minutes = self.sales.poll_minutes.clamp(15, 24 * 60);
        }
        let finite = |v: f32, lo: f32, hi: f32, or: f32| if v.is_finite() { v.clamp(lo, hi) } else { or };
        self.stash.grid_offset_x = finite(self.stash.grid_offset_x, -400.0, 400.0, 0.0);
        self.stash.grid_offset_y = finite(self.stash.grid_offset_y, -400.0, 400.0, 0.0);
        self.stash.grid_scale_percent = finite(self.stash.grid_scale_percent, 50.0, 200.0, 100.0);
        self.sales.utc_offset_minutes = self.sales.utc_offset_minutes.map(|m| m.clamp(-14 * 60, 14 * 60));
        // Two chat commands written by hand with one id would share one hotkey row, and every
        // Save would find that key "bound to both". The later ones are numbered, keeping their
        // text; the hotkey stays with the first.
        let mut seen = std::collections::HashSet::new();
        for i in 0..self.commands.len() {
            if seen.insert(self.commands[i].id.clone()) {
                continue;
            }
            let base = self.commands[i].id.clone();
            let id = (2..).map(|n| format!("{base}-{n}")).find(|id| !self.commands.iter().any(|c| &c.id == id) && !seen.contains(id)).unwrap_or(base);
            seen.insert(id.clone());
            self.commands[i].id = id;
        }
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

/// Windows has no XDG directories: settings go to `%APPDATA%\Sextant` (roaming with the
/// profile), cache and state to `%LOCALAPPDATA%\Sextant\{cache,state}` (see `os::windows_dirs`).
#[cfg(windows)]
fn xdg(var: &str, _fallback: &str) -> PathBuf {
    let dirs = crate::os::windows_user_dirs();
    match var {
        "XDG_CACHE_HOME" => dirs.cache,
        "XDG_STATE_HOME" => dirs.state,
        _ => dirs.config,
    }
}

#[cfg(not(windows))]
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

/// `theirs`, with every value `mine` changed from `old` taken from `mine`. The settings window
/// keeps its edits not saved yet over what the engine wrote; the engine keeps what it wrote
/// over a Save made on an older copy. A list of plain values both changed (the ignored players:
/// one typed in Settings, one ignored from a trade notice) gets the additions and removals of
/// `mine` applied to `theirs`, so neither side's is lost.
pub fn merge_changes(old: &Config, mine: &Config, theirs: &Config) -> Config {
    use serde_json::Value;
    fn plain(list: &[Value]) -> bool {
        list.iter().all(|v| !v.is_object() && !v.is_array())
    }
    fn merge(old: &Value, mine: &Value, theirs: &mut Value) {
        if mine == old {
            return;
        }
        if let (Value::Array(o), Value::Array(m), Value::Array(t)) = (old, mine, &mut *theirs)
            && *t != *o
            && plain(o)
            && plain(m)
            && plain(t)
        {
            t.retain(|v| m.contains(v) || !o.contains(v));
            for v in m {
                if !o.contains(v) && !t.contains(v) {
                    t.push(v.clone());
                }
            }
            return;
        }
        let (Value::Object(o), Value::Object(m), Value::Object(t)) = (old, mine, &mut *theirs) else {
            *theirs = mine.clone();
            return;
        };
        for (k, mv) in m {
            if let (Some(ov), Some(tv)) = (o.get(k), t.get_mut(k)) {
                merge(ov, mv, tv);
                continue;
            }
            t.insert(k.clone(), mv.clone());
        }
        for (k, ov) in o {
            if !m.contains_key(k) && t.get(k) == Some(ov) {
                t.remove(k);
            }
        }
    }
    if mine == old {
        return theirs.clone();
    }
    let (Ok(o), Ok(m), Ok(mut t)) = (serde_json::to_value(old), serde_json::to_value(mine), serde_json::to_value(theirs)) else { return theirs.clone() };
    merge(&o, &m, &mut t);
    serde_json::from_value(t).unwrap_or_else(|_| theirs.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_game_played_is_shown_unless_both_are_asked_for() {
        use sextant_core::Game::{Poe1, Poe2};
        // The default: the game in front, nothing of the other, which still counts as played.
        assert_eq!(Config::default().general.game, GameChoice::Auto);
        assert!(GameChoice::Auto.shows(Poe2, Poe2) && !GameChoice::Auto.shows(Poe1, Poe2));
        assert!(GameChoice::Auto.plays(Poe1) && GameChoice::Auto.follows_focus());
        assert!(GameChoice::Both.shows(Poe1, Poe2) && GameChoice::Both.shows(Poe2, Poe2));
        assert!(!GameChoice::Poe2.plays(Poe1) && !GameChoice::Poe2.shows(Poe1, Poe1) && !GameChoice::Poe2.follows_focus());
        for (text, choice) in [("auto", GameChoice::Auto), ("both", GameChoice::Both), ("poe2", GameChoice::Poe2)] {
            let cfg: Config = toml::from_str(&format!("[general]\ngame = \"{text}\"\n")).unwrap();
            assert_eq!(cfg.general.game, choice);
        }
    }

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
        assert!(!cfg.leagues.is_auto(1), "a league in an older file counts as chosen");
    }

    #[test]
    fn a_looked_up_league_is_remembered_as_such() {
        let mut leagues = Leagues::default();
        leagues.set(1, "Covens".into(), true);
        assert!(leagues.is_auto(1) && !leagues.is_auto(0));
        let back: Leagues = toml::from_str(&toml::to_string(&leagues).unwrap()).unwrap();
        assert_eq!(back, leagues);
        leagues.set(1, "Standard".into(), false);
        assert!(!leagues.is_auto(1) && leagues.poe2 == "Standard");
    }

    #[test]
    fn bound_actions_skip_unbound_and_unknown() {
        let mut cfg = Config::default();
        cfg.hotkeys.bindings.insert("market".into(), "".into());
        cfg.hotkeys.bindings.insert("bogus".into(), "alt+z".into());
        cfg.hotkeys.bindings.insert("command:missing".into(), "alt+y".into());
        let bound = cfg.bound_actions();
        assert!(bound.iter().any(|(a, c)| *a == Action::PriceCheck && c == "ctrl+d"));
        assert!(!bound.iter().any(|(a, _)| *a == Action::Market));
        assert!(!bound.iter().any(|(_, c)| c == "alt+z" || c == "alt+y"));
    }

    #[test]
    fn old_default_hotkeys_move_off_the_wasd_keys() {
        let old = "[hotkeys.bindings]\nprice-check = \"alt+d\"\ninspect = \"alt+q\"\nwiki = \"Alt+W\"\npoedb = \"alt+g\"\nmarket = \"alt+m\"\n\"command:hideout\" = \"f5\"\n";
        let mut cfg: Config = toml::from_str(old).unwrap();
        assert_eq!(cfg.hotkeys.defaults_version, 0, "a file without the field is from before it");
        assert!(cfg.hotkeys.migrate());
        let b = &cfg.hotkeys.bindings;
        assert_eq!(b.get("price-check").map(String::as_str), Some("ctrl+d"));
        assert_eq!(b.get("inspect").map(String::as_str), Some("alt+v"));
        assert!(!b.contains_key("wiki") && !b.contains_key("poedb"));
        assert_eq!(b.get("market").map(String::as_str), Some("alt+m"));
        assert_eq!(b.get("command:hideout").map(String::as_str), Some("f5"));
        assert!(!cfg.hotkeys.migrate(), "runs once");
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.hotkeys.defaults_version, HOTKEY_DEFAULTS_VERSION);
    }

    #[test]
    fn poeprices_is_turned_off_once() {
        // Written before its address was found parked: on, as it was by default.
        let mut cfg: Config = toml::from_str("[price_check]\npoeprices = true\n").unwrap();
        assert!(cfg.price_check.poeprices && !cfg.price_check.poeprices_retired);
        assert!(cfg.price_check.migrate());
        assert!(!cfg.price_check.poeprices);
        // Turned on again afterwards, it stays on.
        cfg.price_check.poeprices = true;
        let mut back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert!(!back.price_check.migrate());
        assert!(back.price_check.poeprices);
        assert!(!Config::default().price_check.poeprices && !Config::default().price_check.clone().migrate());
        // Loading a file runs it.
        let dir = std::env::temp_dir().join(format!("sextant-config-poeprices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[price_check]\npoeprices = true\n").unwrap();
        assert!(!Config::load_from(&path).0.price_check.poeprices);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broad_is_set_below_quick_once() {
        // Both used to start at 90: after Quick, Broad sent the very same search.
        let pc = Config::default().price_check;
        assert!(pc.broad_roll_percent < pc.min_roll_percent && pc.broad_widened);
        let load = |text: &str| {
            let mut cfg: Config = toml::from_str(text).unwrap();
            let changed = cfg.price_check.migrate();
            (cfg.price_check.min_roll_percent, cfg.price_check.broad_roll_percent, changed)
        };
        let old = "[price_check]\npoeprices_retired = true\n";
        assert_eq!(load(&format!("{old}min_roll_percent = 90\nbroad_roll_percent = 90\n")), (90, 75, true));
        // What the player chose stays, then and later.
        assert_eq!(load(&format!("{old}min_roll_percent = 85\nbroad_roll_percent = 90\n")), (85, 90, false));
        assert_eq!(load(&format!("{old}min_roll_percent = 90\nbroad_roll_percent = 60\n")), (90, 60, false));
        assert_eq!(load(&format!("{old}broad_widened = true\nmin_roll_percent = 90\nbroad_roll_percent = 90\n")), (90, 90, false));
    }

    #[test]
    fn fewer_listings_are_loaded_once() {
        let load = |text: &str| {
            let mut cfg: Config = toml::from_str(&format!("[price_check]\npoeprices_retired = true\nbroad_widened = true\n{text}")).unwrap();
            let changed = cfg.price_check.migrate();
            (cfg.price_check.fetch_count, changed)
        };
        assert_eq!(load("fetch_count = 20\n"), (10, true));
        assert_eq!(load("fetch_count = 40\n"), (40, false));
        assert_eq!(load("fetch_count = 20\nfetch_lowered = true\n"), (20, false), "chosen since");
    }

    #[test]
    fn hotkeys_the_user_chose_survive_the_migration() {
        let old = "[hotkeys.bindings]\nprice-check = \"alt+d\"\nmarket = \"ctrl+d\"\ninspect = \"mouse5\"\nwiki = \"\"\n";
        let mut cfg: Config = toml::from_str(old).unwrap();
        cfg.hotkeys.migrate();
        let b = &cfg.hotkeys.bindings;
        assert_eq!(b.get("price-check").map(String::as_str), Some("alt+d"), "ctrl+d is taken, so the old key stays");
        assert_eq!(b.get("inspect").map(String::as_str), Some("mouse5"));
        assert_eq!(b.get("wiki").map(String::as_str), Some(""));
    }

    #[test]
    fn inspect_gets_its_key_only_where_nothing_was_chosen() {
        let migrated = |bindings: &str| {
            let mut cfg: Config = toml::from_str(&format!("[hotkeys]\ndefaults_version = 1\n[hotkeys.bindings]\n{bindings}")).unwrap();
            let changed = cfg.hotkeys.migrate();
            assert_eq!(cfg.hotkeys.defaults_version, HOTKEY_DEFAULTS_VERSION);
            (changed, cfg.hotkeys.bindings)
        };
        let (changed, b) = migrated("price-check = \"alt+d\"\n");
        assert!(changed);
        assert_eq!(b.get("inspect").map(String::as_str), Some("alt+v"));
        assert_eq!(b.get("price-check").map(String::as_str), Some("alt+d"), "chosen after version 1");
        assert_eq!(migrated("inspect = \"mouse5\"\n").1.get("inspect").map(String::as_str), Some("mouse5"));
        assert_eq!(migrated("inspect = \"\"\n").1.get("inspect").map(String::as_str), Some(""));
        assert!(!migrated("market = \"Alt + V\"\n").1.contains_key("inspect"), "the key is taken");
    }

    /// Version 1 bindings are compared as keys, not as text.
    #[test]
    fn migration_compares_chords_as_keys() {
        let mut cfg: Config = toml::from_str("[hotkeys.bindings]\nprice-check = \"alt+d\"\nmarket = \"Ctrl + D\"\n").unwrap();
        assert!(cfg.hotkeys.migrate());
        assert_eq!(cfg.hotkeys.bindings.get("price-check").map(String::as_str), Some("alt+d"), "ctrl+d is taken");
        let mut cfg: Config = toml::from_str("[hotkeys.bindings]\nprice-check = \"Alt + D\"\n").unwrap();
        assert!(cfg.hotkeys.migrate());
        assert_eq!(cfg.hotkeys.bindings.get("price-check").map(String::as_str), Some("ctrl+d"));
    }

    #[test]
    fn new_and_partial_configs_start_on_the_current_defaults() {
        assert!(!Config::default().hotkeys.clone().migrate());
        let mut cfg: Config = toml::from_str("[hotkeys]\nstash_scroll = false\n").unwrap();
        cfg.hotkeys.migrate();
        assert_eq!(cfg.hotkeys.bindings, Hotkeys::default().bindings);
        let cfg: Config = toml::from_str("[leagues]\npoe2 = \"Standard\"\n").unwrap();
        assert_eq!(cfg.hotkeys.defaults_version, HOTKEY_DEFAULTS_VERSION);
    }

    #[test]
    fn a_config_that_does_not_parse_is_kept_when_settings_are_saved() {
        let dir = std::env::temp_dir().join(format!("sextant-config-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let hand_written = "[[commands]]\nid = \"hideout\"\ntext = \"/hideout\"\nlabel = oops no quotes\n";
        std::fs::write(&path, hand_written).unwrap();
        let (cfg, warning) = Config::load_from(&path);
        assert!(warning.is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), hand_written, "loading never touches the file");
        cfg.save_to(&path).unwrap();
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("config.toml.bad-")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), hand_written);
        assert!(Config::load_from(&path).1.is_none());

        // Not UTF-8 at all: kept too, byte for byte.
        for e in &kept {
            std::fs::remove_file(e.path()).unwrap();
        }
        let latin1 = b"[[commands]]\nlabel = \"caf\xe9\"\n".to_vec();
        std::fs::write(&path, &latin1).unwrap();
        assert!(Config::load_from(&path).1.is_some());
        Config::default().save_to(&path).unwrap();
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("config.toml.bad-")).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read(kept[0].path()).unwrap(), latin1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_made_on_an_older_copy_keeps_what_the_engine_changed_since() {
        let base = Config::default();
        let mut saved = base.clone();
        saved.general.opacity = 0.5;
        let mut engine = base.clone();
        engine.trade.ignored.push("Spammer".into());
        let merged = merge_changes(&base, &saved, &engine);
        assert_eq!((merged.general.opacity, merged.trade.ignored.as_slice()), (0.5, ["Spammer".to_owned()].as_slice()));
        // A list both changed: what each side added (and the save removed) is kept.
        let mut saved_list = saved.clone();
        saved_list.trade.ignored = vec!["Other".into()];
        assert_eq!(merge_changes(&base, &saved_list, &engine).trade.ignored, ["Spammer", "Other"]);
        let mut old = base.clone();
        old.trade.ignored = vec!["Gone".into(), "Kept".into()];
        let mut mine = old.clone();
        mine.trade.ignored = vec!["Kept".into(), "Typed".into()];
        let mut theirs = old.clone();
        theirs.trade.ignored.push("Spammer".into());
        assert_eq!(merge_changes(&old, &mine, &theirs).trade.ignored, ["Kept", "Spammer", "Typed"]);
        // Only one side changed it: that side's, order and all.
        mine.trade.ignored = vec!["Kept".into(), "Gone".into()];
        assert_eq!(merge_changes(&old, &mine, &old).trade.ignored, ["Kept", "Gone"]);
    }

    #[test]
    fn chat_commands_sharing_an_id_are_told_apart() {
        let text = "[[commands]]\nid = \"hideout\"\nlabel = \"Hideout\"\ntext = \"/hideout\"\n[[commands]]\nid = \"hideout\"\nlabel = \"Guild hideout\"\ntext = \"/guild\"\n[[commands]]\nid = \"hideout-2\"\nlabel = \"Other\"\ntext = \"/other\"\n";
        let mut cfg: Config = toml::from_str(text).unwrap();
        cfg.sanitize();
        let ids: Vec<&str> = cfg.commands.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["hideout", "hideout-3", "hideout-2"]);
        assert_eq!(cfg.command("hideout-3").map(|c| c.text.as_str()), Some("/guild"));
    }

    #[cfg(unix)]
    #[test]
    fn a_config_that_cannot_be_read_is_moved_aside_not_replaced() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("sextant-config-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[[commands]]\nid = \"hideout\"\ntext = \"/hideout\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway; then there is nothing to test.
        if std::fs::read(&path).is_ok() {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let (cfg, warning) = Config::load_from(&path);
        assert!(warning.is_some());
        cfg.save_to(&path).unwrap();
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("config.toml.bad-")).collect();
        assert_eq!(kept.len(), 1, "the unreadable file is kept beside the new one");
        std::fs::set_permissions(kept[0].path(), std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(std::fs::read_to_string(kept[0].path()).unwrap().contains("hideout"));
        assert!(Config::load_from(&path).1.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_without_kind_profiles_starts_every_item_as_before() {
        let cfg: Config = toml::from_str("[price_check]\ndefault_profile = \"exact\"\n").unwrap();
        assert!(cfg.price_check.kind_profiles.is_empty());
        assert_eq!(cfg.price_check.default_profile, "exact");
        let mut cfg: Config = toml::from_str("[price_check.kind_profiles]\nunique = \"exact\"\nbase = \"\"\nnonsense = \"broad\"\n").unwrap();
        cfg.sanitize();
        assert_eq!(cfg.price_check.kind_profiles.into_iter().collect::<Vec<_>>(), vec![("unique".to_owned(), "exact".to_owned())]);
    }

    #[test]
    fn sanitize_clamps() {
        let mut cfg = Config::default();
        cfg.price_check.fetch_count = 37;
        cfg.sanitize();
        assert_eq!(cfg.price_check.fetch_count, 30);
        assert_eq!(cfg.general.ui_scale, 100);
        for (given, kept) in [(0, 60), (135, 135), (900, 200)] {
            cfg.general.ui_scale = given;
            cfg.sanitize();
            assert_eq!(cfg.general.ui_scale, kept);
        }
    }
}
