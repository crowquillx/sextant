//! The settings window. It is the app's primary (and only ordinary) window; its state also holds
//! what must live on the UI thread: the hotkey slot table and the sound players.

use std::path::PathBuf;

use rune::{AppHandle, AudioClip, AudioClipPlayer, Cx, El, ScrollSpec, TextEdit, Tx, col, edit_access, el, row, spacer, text, text_input};

use super::model::AccountView;
use super::theme::{self, Framed, Btn, pal};
use crate::action::Action;
use crate::bus::{Bus, Cmd};
use crate::config::{Config, GameChoice, HotkeyBackend};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// A buyer whispered.
    Request,
    /// The trade partner arrived.
    Join,
    /// A watched search found a new listing.
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Game1,
    Game2,
    General,
    Hotkeys,
    Price,
    Trade,
    Widgets,
    System,
}

/// The two games first, each with a page of its own; then what they share.
const GAMES: &[(Section, &str)] = &[(Section::Game1, "Path of Exile"), (Section::Game2, "Path of Exile 2")];

const SECTIONS: &[(Section, &str)] = &[
    (Section::General, "General"),
    (Section::Hotkeys, "Hotkeys"),
    (Section::Price, "Price check"),
    (Section::Trade, "Trade"),
    (Section::Widgets, "Widgets"),
    (Section::System, "System"),
];

/// Settings edited as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum F {
    League1,
    League2,
    Log1,
    Log2,
    Proxy,
    Opacity,
    UiScale,
    Timeout,
    MinRoll,
    BroadRoll,
    PriceCurrency,
    ExchangeHave,
    FetchCount,
    MaxVisible,
    AutoDismiss,
    HistoryDays,
    Thanks,
    Still,
    Busy,
    Sold,
    TgToken,
    TgChat,
    Discord,
    Quad,
    Color,
    PlannerDir,
    Pob1,
    Pob2,
    Char1,
    Char2,
    Hideout1,
    Hideout2,
    LayoutDir,
    StashAuto,
    StashOnly,
    GridX,
    GridY,
    GridScale,
    SalesPoll,
    SalesCurrency,
    SalesOffset,
}

const FIELDS: &[F] = &[
    F::League1, F::League2, F::Log1, F::Log2, F::Proxy, F::Opacity, F::UiScale, F::Timeout, F::MinRoll, F::BroadRoll, F::PriceCurrency, F::ExchangeHave, F::FetchCount, F::MaxVisible, F::AutoDismiss, F::HistoryDays, F::Thanks, F::Still, F::Busy,
    F::Sold, F::TgToken, F::TgChat, F::Discord, F::Quad, F::Color, F::PlannerDir, F::Pob1, F::Pob2, F::Char1, F::Char2, F::Hideout1, F::Hideout2, F::LayoutDir,
    F::StashAuto, F::StashOnly, F::GridX, F::GridY, F::GridScale, F::SalesPoll, F::SalesCurrency, F::SalesOffset,
];

/// What the game logs have shown, offered as choices beside the fields they belong to. Index 0
/// is Path of Exile, 1 Path of Exile 2.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogFacts {
    /// Characters seen levelling up or dying: name, `level 92 Deadeye · Standard`.
    pub characters: [Vec<(String, String)>; 2],
    /// Hideouts entered: area id, name.
    pub hideouts: [Vec<(String, String)>; 2],
    /// The hideout taken as home when none is set.
    pub hideout_guess: [String; 2],
    /// The Client.txt being followed.
    pub log: [String; 2],
}

/// Settings that are lists of rows: chat commands, quick replies, search strings, map rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum L {
    Commands,
    Replies,
    Notes,
    Rules,
    Ignore,
    Windows,
    TradeIgnore,
}

const LISTS: &[L] = &[L::Commands, L::Replies, L::Notes, L::Rules, L::Ignore, L::Windows, L::TradeIgnore];

/// One row of a list while it is being edited.
struct ListRow {
    /// Kept across edits so hotkeys bound to a chat command survive a rename.
    id: String,
    cells: Vec<TextEdit>,
    flag: bool,
}

struct ListSpec {
    /// Placeholder and width of each column; width 0 takes the remaining space.
    cols: &'static [(&'static str, f32)],
    /// Label of the per-row checkbox, when the list has one.
    flag: Option<&'static str>,
    add: &'static str,
    empty: &'static str,
}

fn list_spec(l: L) -> ListSpec {
    match l {
        L::Commands => ListSpec { cols: &[("Name", 190.0), ("Command (e.g. /hideout)", 0.0), ("Game (both)", 74.0)], flag: Some("Send"), add: "Add a chat command", empty: "No chat commands." },
        L::Replies => ListSpec { cols: &[("Button", 120.0), ("Message to the player", 0.0)], flag: Some("Dismiss"), add: "Add a quick reply", empty: "No quick replies." },
        L::Notes => ListSpec { cols: &[("Name", 150.0), ("Search string", 0.0)], flag: None, add: "Add a search string", empty: "No search strings saved." },
        L::Rules => ListSpec { cols: &[("Text or /regex/", 0.0), ("Severity", 70.0), ("Note shown beside it", 170.0)], flag: None, add: "Add a rule", empty: "No custom rules." },
        L::Ignore => ListSpec { cols: &[("Built-in rule ID or modifier text", 0.0)], flag: None, add: "Ignore a built-in warning", empty: "Every built-in warning is shown." },
        L::TradeIgnore => ListSpec { cols: &[("Character name", 0.0)], flag: None, add: "Ignore a player", empty: "Nobody is ignored. The Ignore button on a trade card adds the player here." },
        L::Windows => ListSpec { cols: &[("poe1 / poe2", 90.0), ("Window class (* matches anything)", 0.0), ("Window title", 200.0)], flag: None, add: "Add a window rule", empty: "The built-in rules are in use (Steam, standalone, Wine or Proton and GeForce NOW windows)." },
    }
}

fn list_row(id: &str, cells: &[&str], flag: bool) -> ListRow {
    ListRow { id: id.to_owned(), cells: cells.iter().map(|c| TextEdit::new(*c)).collect(), flag }
}

fn read_list(cfg: &Config, l: L) -> Vec<ListRow> {
    match l {
        L::Commands => cfg.commands.iter().map(|c| list_row(&c.id, &[&c.label, &c.text, c.game.as_deref().unwrap_or("")], c.send)).collect(),
        L::Replies => cfg.trade.quick_replies.iter().map(|q| list_row("", &[&q.label, &q.text], q.dismiss)).collect(),
        L::Notes => cfg.notes.iter().map(|n| list_row("", &[&n.title, &n.body], false)).collect(),
        L::Rules => cfg.map_check.rules.iter().map(|r| list_row("", &[&r.pattern, &r.severity, &r.note], false)).collect(),
        L::Ignore => cfg.map_check.ignore.iter().map(|i| list_row("", &[i], false)).collect(),
        L::TradeIgnore => cfg.trade.ignored.iter().map(|i| list_row("", &[i], false)).collect(),
        L::Windows => cfg.general.window_rules.iter().map(|r| list_row("", &[if r.game == sextant_platform::Game::Poe1 { "poe1" } else { "poe2" }, r.class.as_deref().unwrap_or(""), r.title.as_deref().unwrap_or("")], false)).collect(),
    }
}

/// `Leave Party!` → `leave-party`.
fn slug(label: &str) -> String {
    let mut out = String::new();
    for c in label.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn write_list(cfg: &mut Config, l: L, rows: &[ListRow]) -> Result<(), String> {
    let cell = |r: &ListRow, i: usize| r.cells.get(i).map(|c| c.text.trim().to_owned()).unwrap_or_default();
    // A row left entirely empty was added and abandoned.
    let rows: Vec<&ListRow> = rows.iter().filter(|r| r.cells.iter().any(|c| !c.text.trim().is_empty())).collect();
    match l {
        L::Commands => {
            let mut out: Vec<crate::config::ChatCommand> = Vec::new();
            for r in rows {
                let (label, text, game) = (cell(r, 0), cell(r, 1), cell(r, 2).to_lowercase());
                if text.is_empty() {
                    return Err(format!("Chat command “{label}” has no text to send"));
                }
                let label = if label.is_empty() { text.clone() } else { label };
                let game = match game.as_str() {
                    "" | "both" | "any" => None,
                    "1" | "poe1" | "poe 1" => Some("poe1".to_owned()),
                    "2" | "poe2" | "poe 2" => Some("poe2".to_owned()),
                    other => return Err(format!("Chat command “{label}”: game “{other}” should be poe1, poe2 or empty for both")),
                };
                let mut id = if r.id.is_empty() { slug(&label) } else { r.id.clone() };
                if id.is_empty() {
                    id = "command".into();
                }
                let base = id.clone();
                let mut n = 2;
                while out.iter().any(|c| c.id == id) {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                out.push(crate::config::ChatCommand { id, label, text, send: r.flag, game });
            }
            // Hotkeys of commands that were removed go with them.
            cfg.hotkeys.bindings.retain(|action, _| action.strip_prefix("command:").is_none_or(|id| out.iter().any(|c| c.id == id)));
            cfg.commands = out;
        }
        L::Replies => {
            let mut out = Vec::new();
            for r in rows {
                let (label, text) = (cell(r, 0), cell(r, 1));
                if text.is_empty() {
                    return Err(format!("Quick reply “{label}” has no message"));
                }
                out.push(crate::config::QuickReply { label: if label.is_empty() { text.chars().take(14).collect() } else { label }, text, dismiss: r.flag });
            }
            cfg.trade.quick_replies = out;
        }
        L::Notes => {
            let mut out = Vec::new();
            for r in rows {
                let (title, body) = (cell(r, 0), cell(r, 1));
                if body.is_empty() {
                    return Err(format!("Search string “{title}” is empty"));
                }
                out.push(crate::config::Note { title: if title.is_empty() { body.chars().take(24).collect() } else { title }, body });
            }
            cfg.notes = out;
        }
        L::Rules => {
            let mut out = Vec::new();
            for r in rows {
                let (pattern, severity, note) = (cell(r, 0), cell(r, 1).to_lowercase(), cell(r, 2));
                if pattern.is_empty() {
                    return Err("A map rule needs the text to look for".into());
                }
                let severity = match severity.as_str() {
                    "" => "warning".to_owned(),
                    "deadly" | "warning" | "good" | "info" => severity,
                    other => return Err(format!("Map rule “{pattern}”: severity “{other}” should be deadly, warning, good or info")),
                };
                // Between slashes it is a regular expression, and has to be a valid one.
                let (text, kind) = match pattern.strip_prefix('/').and_then(|rest| rest.strip_suffix('/')) {
                    Some(inner) if !inner.is_empty() => (inner, "regex"),
                    _ => (pattern.as_str(), "substring"),
                };
                if let Err(e) = sextant_core::DangerRule::from_config(text, kind, &severity, &note) {
                    return Err(format!("Map rule “{pattern}”: {}", e.problem()));
                }
                out.push(crate::config::MapRule { pattern, severity, note });
            }
            cfg.map_check.rules = out;
        }
        L::Ignore => cfg.map_check.ignore = rows.iter().map(|r| cell(r, 0)).collect(),
        L::TradeIgnore => {
            // Names compare without case in game; one entry per player.
            let mut out: Vec<String> = Vec::new();
            for r in rows {
                let name = cell(r, 0);
                if name.chars().any(char::is_whitespace) {
                    return Err(format!("Ignored player “{name}”: a character name has no spaces"));
                }
                if !out.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    out.push(name);
                }
            }
            cfg.trade.ignored = out;
        }
        L::Windows => {
            let mut out = Vec::new();
            for r in rows {
                let (game, class, title) = (cell(r, 0).to_lowercase(), cell(r, 1), cell(r, 2));
                let game = match game.as_str() {
                    "poe1" | "1" | "poe" => sextant_platform::Game::Poe1,
                    "poe2" | "2" => sextant_platform::Game::Poe2,
                    "" => return Err("Window rule: specify poe1 or poe2 in the first column".into()),
                    other => return Err(format!("Window rule: “{other}” should be poe1 or poe2")),
                };
                fn some(s: &str) -> Option<&str> {
                    (!s.is_empty()).then_some(s)
                }
                out.push(sextant_platform::WindowRule::new(game, some(&class), some(&title)).map_err(|e| format!("Window rule: {e}"))?);
            }
            cfg.general.window_rules = out;
        }
    }
    Ok(())
}

fn path_text(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.display().to_string()).unwrap_or_default()
}

fn read(cfg: &Config, f: F) -> String {
    match f {
        F::League1 => cfg.leagues.poe1.clone(),
        F::League2 => cfg.leagues.poe2.clone(),
        F::Log1 => path_text(&cfg.general.poe1_log),
        F::Log2 => path_text(&cfg.general.poe2_log),
        F::Proxy => cfg.general.proxy.clone().unwrap_or_default(),
        F::PlannerDir => cfg.builds.planner_dir.clone().unwrap_or_default(),
        F::Pob1 => path_text(&cfg.builds.poe1_pob),
        F::Pob2 => path_text(&cfg.builds.poe2_pob),
        F::Opacity => format!("{:.0}", cfg.general.opacity * 100.0),
        F::UiScale => cfg.general.ui_scale.to_string(),
        F::Timeout => cfg.price_check.clipboard_timeout_ms.to_string(),
        F::MinRoll => cfg.price_check.min_roll_percent.to_string(),
        F::BroadRoll => cfg.price_check.broad_roll_percent.to_string(),
        F::PriceCurrency => cfg.price_check.price_currency.clone(),
        F::ExchangeHave => cfg.price_check.exchange_have.join(", "),
        F::FetchCount => cfg.price_check.fetch_count.to_string(),
        F::MaxVisible => cfg.trade.max_visible.to_string(),
        F::AutoDismiss => cfg.trade.auto_dismiss_secs.to_string(),
        F::HistoryDays => cfg.trade.history_days.to_string(),
        F::Thanks => cfg.trade.msg_thanks.clone(),
        F::Still => cfg.trade.msg_still_interested.clone(),
        F::Busy => cfg.trade.msg_busy.clone(),
        F::Sold => cfg.trade.msg_sold.clone(),
        F::TgToken => cfg.trade.telegram_bot_token.clone().unwrap_or_default(),
        F::TgChat => cfg.trade.telegram_chat_id.clone().unwrap_or_default(),
        F::Discord => cfg.trade.discord_webhook.clone().unwrap_or_default(),
        F::Quad => cfg.stash.quad_tabs.join(", "),
        F::Color => cfg.stash.highlight_color.clone(),
        F::Char1 => cfg.general.poe1_character.clone().unwrap_or_default(),
        F::Char2 => cfg.general.poe2_character.clone().unwrap_or_default(),
        F::Hideout1 => cfg.trade.poe1_hideout.clone().unwrap_or_default(),
        F::Hideout2 => cfg.trade.poe2_hideout.clone().unwrap_or_default(),
        F::LayoutDir => path_text(&cfg.hud.layout_dir),
        F::StashAuto => cfg.stash.auto_refresh_minutes.to_string(),
        F::StashOnly => cfg.stash.only_tabs.join(", "),
        F::GridX => cfg.stash.grid_offset_x.to_string(),
        F::GridY => cfg.stash.grid_offset_y.to_string(),
        F::GridScale => cfg.stash.grid_scale_percent.to_string(),
        F::SalesPoll => cfg.sales.poll_minutes.to_string(),
        F::SalesCurrency => cfg.sales.currency.clone(),
        F::SalesOffset => cfg.sales.utc_offset_minutes.map(|m| format!("{:+}", f64::from(m) / 60.0)).unwrap_or_default(),
    }
}

fn write(cfg: &mut Config, f: F, text: &str) -> Result<(), String> {
    let t = text.trim();
    let opt = || (!t.is_empty()).then(|| t.to_owned());
    fn num<T: std::str::FromStr>(t: &str, what: &str) -> Result<T, String> {
        t.parse::<T>().map_err(|_| format!("{what}: “{t}” is not a valid number"))
    }
    match f {
        // Empty: the current challenge league is looked up and filled in.
        // Typed: it stays until changed (no longer follows the current league). Left as it
        // was, a league that follows the current one keeps following it.
        F::League1 | F::League2 => {
            let i = usize::from(f == F::League2);
            let current = if i == 0 { &cfg.leagues.poe1 } else { &cfg.leagues.poe2 };
            if current.as_str() != t {
                cfg.leagues.set(i, t.to_owned(), false);
            }
        }
        F::Log1 => cfg.general.poe1_log = opt().map(|p| crate::os::expand_home(&p)),
        F::Log2 => cfg.general.poe2_log = opt().map(|p| crate::os::expand_home(&p)),
        F::Proxy => cfg.general.proxy = opt(),
        F::PlannerDir => cfg.builds.planner_dir = opt(),
        F::Pob1 | F::Pob2 => {
            let game = if f == F::Pob1 { sextant_core::Game::Poe1 } else { sextant_core::Game::Poe2 };
            let dir = opt().map(|p| crate::os::expand_home(&p));
            if let Some(d) = &dir
                && let Err(e) = sextant_pob::locate::inspect(d, game)
            {
                return Err(format!("Path of Building folder: {}: {e}", d.display()));
            }
            *(if f == F::Pob1 { &mut cfg.builds.poe1_pob } else { &mut cfg.builds.poe2_pob }) = dir;
        }
        // Shown rounded: a value set finer by hand stays as it is until the number is changed.
        F::Opacity => {
            let percent = t.trim_end_matches('%').trim();
            if percent != format!("{:.0}", cfg.general.opacity * 100.0) {
                cfg.general.opacity = num::<f32>(percent, "Overlay opacity")? / 100.0;
            }
        }
        F::UiScale => cfg.general.ui_scale = num(t.trim_end_matches('%').trim(), "Overlay size")?,
        F::Timeout => cfg.price_check.clipboard_timeout_ms = num(t, "Clipboard wait")?,
        F::MinRoll => cfg.price_check.min_roll_percent = num(t.trim_end_matches('%').trim(), "Minimum roll")?,
        F::BroadRoll => cfg.price_check.broad_roll_percent = num::<u8>(t.trim_end_matches('%').trim(), "Broad minimum roll")?.clamp(1, 100),
        F::PriceCurrency => cfg.price_check.price_currency = t.to_lowercase(),
        F::ExchangeHave => cfg.price_check.exchange_have = t.split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect(),
        F::FetchCount => cfg.price_check.fetch_count = num(t, "Listings to load")?,
        F::MaxVisible => cfg.trade.max_visible = num(t, "Visible at once")?,
        F::AutoDismiss => cfg.trade.auto_dismiss_secs = num(t, "Auto-dismiss")?,
        F::HistoryDays => cfg.trade.history_days = num::<u32>(t, "Keep completed trades for")?.max(1),
        F::Thanks => cfg.trade.msg_thanks = t.to_owned(),
        F::Still => cfg.trade.msg_still_interested = t.to_owned(),
        F::Busy => cfg.trade.msg_busy = t.to_owned(),
        F::Sold => cfg.trade.msg_sold = t.to_owned(),
        F::TgToken => cfg.trade.telegram_bot_token = opt(),
        F::TgChat => cfg.trade.telegram_chat_id = opt(),
        F::Discord => {
            if !t.is_empty() && !crate::engine::valid_webhook(t) {
                return Err("Discord: that is not a webhook address. Copy it from the channel's settings, under Integrations → Webhooks; it starts with https://discord.com/api/webhooks/".into());
            }
            cfg.trade.discord_webhook = opt();
        }
        F::Quad => cfg.stash.quad_tabs = t.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        F::Color => {
            rune::color::hex(t).ok_or_else(|| format!("Highlight colour: “{t}” is not a hex colour like #ffb347"))?;
            cfg.stash.highlight_color = t.to_owned();
        }
        F::Char1 | F::Char2 => {
            if t.chars().any(char::is_whitespace) {
                return Err(format!("Your character: “{t}” has a space in it; write the character's name exactly as in game"));
            }
            *(if f == F::Char1 { &mut cfg.general.poe1_character } else { &mut cfg.general.poe2_character }) = opt();
        }
        F::Hideout1 => cfg.trade.poe1_hideout = opt(),
        F::Hideout2 => cfg.trade.poe2_hideout = opt(),
        F::LayoutDir => cfg.hud.layout_dir = opt().map(|p| crate::os::expand_home(&p)),
        F::StashAuto => {
            let n = if t.is_empty() { 0 } else { num::<u32>(t, "Read the stash every")? };
            if n != 0 && n < 10 {
                return Err("Read the stash every: 10 minutes is the shortest interval (0 turns the timer off); reading a large stash more often runs into the site's rate limit".into());
            }
            cfg.stash.auto_refresh_minutes = n;
        }
        F::StashOnly => cfg.stash.only_tabs = t.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        F::GridX => cfg.stash.grid_offset_x = if t.is_empty() { 0.0 } else { num(t, "Shift the highlight right")? },
        F::GridY => cfg.stash.grid_offset_y = if t.is_empty() { 0.0 } else { num(t, "Shift the highlight down")? },
        F::GridScale => {
            let v = if t.is_empty() { 100.0 } else { num::<f32>(t.trim_end_matches('%').trim(), "Highlight grid size")? };
            if !(50.0..=200.0).contains(&v) {
                return Err(format!("Highlight grid size: {v}% is outside 50–200%"));
            }
            cfg.stash.grid_scale_percent = v;
        }
        F::SalesPoll => {
            let n = if t.is_empty() { 0 } else { num::<u32>(t, "Check for sales every")? };
            if n != 0 && n < 15 {
                return Err("Check for sales every: 15 minutes is the shortest interval (0 turns the timer off); the trade site allows only a few readings per hour".into());
            }
            cfg.sales.poll_minutes = n;
        }
        F::SalesCurrency => cfg.sales.currency = t.to_lowercase(),
        F::SalesOffset => {
            cfg.sales.utc_offset_minutes = if t.is_empty() {
                None
            } else {
                let hours = num::<f64>(t.trim_start_matches("UTC").trim(), "Day starts at UTC")?;
                if !(-14.0..=14.0).contains(&hours) {
                    return Err(format!("Day starts at UTC: {hours} hours from UTC is outside −14 to +14"));
                }
                Some((hours * 60.0).round() as i32)
            }
        }
    }
    Ok(())
}

pub struct SettingsState {
    pub bus: Bus,
    /// The configuration in effect.
    pub cfg: Config,
    /// The copy being edited; toggles write here, text fields are merged in on Save.
    draft: Config,
    section: Section,
    fields: Vec<(F, TextEdit)>,
    /// Action id, description, chord text.
    hotkeys: Vec<(String, String, TextEdit)>,
    /// Hotkey bindings the running process registered at startup.
    started_with: std::collections::BTreeMap<String, String>,
    /// The hotkey backend and Ctrl+wheel setting the running process started with.
    started_input: (crate::config::HotkeyBackend, bool, bool),
    /// The proxy the running network clients were built with.
    started_proxy: Option<String>,
    /// Keybind lines for this compositor's own configuration; empty where not applicable.
    binds: String,
    /// Portal shortcut slots: slot index → action.
    pub slots: Vec<Action>,
    pub doctor: String,
    pub umbriel: String,
    /// League names offered by the trade site, per game.
    pub leagues: [Vec<String>; 2],
    status: Option<(String, bool)>,
    /// Set on the very first start, for the welcome text.
    first_run: bool,
    /// Which games have a page and their own options here: only the one being played, unless
    /// both are asked for (General → Games). From the engine.
    games: [bool; 2],
    /// Whether the menu entry and the autostart entry exist (checked when the page is built).
    installed: (bool, bool),
    lists: Vec<(L, Vec<ListRow>)>,
    /// The hotkey row waiting for the keys to be pressed.
    /// The action whose hotkey row is recording: by id, since rows move when commands change.
    recording: Option<String>,
    /// What works and what does not, from [`crate::status`].
    pub health: Vec<crate::status::Entry>,
    /// Characters, hideouts and log files the game logs have shown.
    pub log_facts: LogFacts,
    players: Option<[AudioClipPlayer; 3]>,
    audio_failed: bool,
    pub app: Option<AppHandle<SettingsState>>,
    pub account: AccountView,
    acct_name: TextEdit,
    /// The session cookie while it is being typed; wiped as soon as it is handed over.
    acct_session: TextEdit,
    /// What is wrong with the map check rules in effect (a hand-edited file can hold what the
    /// editor would refuse), from the engine.
    pub map_rule_errors: Vec<String>,
}

fn tone(freqs: &[(f32, f32)], secs: f32) -> Vec<f32> {
    const RATE: f32 = 48_000.0;
    let n = (RATE * secs) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE;
            let mut v = 0.0;
            for (f, start) in freqs {
                if t >= *start {
                    let lt = t - start;
                    let env = (1.0 - (-lt * 400.0).exp()) * (-lt * 9.0).exp();
                    v += (lt * f * std::f32::consts::TAU).sin() * env + 0.3 * (lt * f * 2.0 * std::f32::consts::TAU).sin() * env * (-lt * 14.0).exp();
                }
            }
            v * 0.22
        })
        .collect()
}

/// Whether two edited lists hold the same rows.
fn same_rows(a: &[ListRow], b: &[ListRow]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.flag == y.flag && x.cells.len() == y.cells.len() && x.cells.iter().zip(&y.cells).all(|(c, d)| c.text == d.text))
}

/// The proxy as the network clients read it: blank means none.
fn proxy_of(cfg: &Config) -> Option<String> {
    cfg.general.proxy.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned)
}

impl SettingsState {
    /// Which games are shown; a page of a game that is not shown is left for the one that is.
    pub fn set_games(&mut self, poe1: bool, poe2: bool) {
        self.games = [poe1, poe2];
        match self.section {
            Section::Game1 if !poe1 => self.section = Section::Game2,
            Section::Game2 if !poe2 => self.section = Section::Game1,
            _ => {}
        }
    }

    /// Opens a page by its sidebar name (development previews).
    pub fn preview_page(&mut self, name: &str) {
        if let Some((section, _)) = GAMES.iter().chain(SECTIONS).find(|(_, label)| label.eq_ignore_ascii_case(name)) {
            self.section = *section;
        }
    }

    fn both_games(&self) -> bool {
        self.games == [true, true]
    }

    pub fn new(bus: Bus, cfg: Config) -> SettingsState {
        let mut s = SettingsState {
            bus,
            started_with: cfg.hotkeys.bindings.clone(),
            started_input: (cfg.hotkeys.backend, cfg.hotkeys.stash_scroll, cfg.hotkeys.swallow),
            started_proxy: proxy_of(&cfg),
            binds: bind_help(&cfg),
            draft: cfg.clone(),
            cfg,
            section: Section::Game1,
            fields: Vec::new(),
            hotkeys: Vec::new(),
            slots: Vec::new(),
            doctor: String::new(),
            umbriel: String::new(),
            leagues: [Vec::new(), Vec::new()],
            status: None,
            health: Vec::new(),
            log_facts: LogFacts::default(),
            lists: Vec::new(),
            recording: None,
            first_run: false,
            games: [true, false],
            installed: (crate::install::menu_entry_installed(), crate::install::autostart_enabled()),
            players: None,
            audio_failed: false,
            app: None,
            account: AccountView::default(),
            acct_name: TextEdit::new(""),
            acct_session: TextEdit::new(""),
            map_rule_errors: Vec::new(),
        };
        s.rebuild();
        s
    }

    fn rebuild(&mut self) {
        self.fields = FIELDS.iter().map(|f| (*f, TextEdit::new(read(&self.draft, *f)))).collect();
        self.lists = LISTS.iter().map(|l| (*l, read_list(&self.draft, *l))).collect();
        let mut actions: Vec<Action> = Action::BUILTIN.to_vec();
        actions.extend(self.draft.commands.iter().map(|c| Action::Command(c.id.clone())));
        self.hotkeys = actions
            .into_iter()
            .map(|a| {
                let chord = self.draft.hotkeys.bindings.get(&a.id()).cloned().unwrap_or_default();
                let describe = match &a {
                    Action::Command(id) => self.draft.command(id).map(|c| format!("{} ({})", c.label, c.text)).unwrap_or_else(|| a.describe()),
                    _ => a.describe(),
                };
                (a.id(), describe, TextEdit::new(chord))
            })
            .collect();
    }

    /// The engine applied (or changed) the configuration: after a Save, or on its own (signing
    /// in, ignoring a player, the guide's options). What was changed here and not saved yet
    /// stays as it is; everything else takes the engine's values.
    pub fn set_config(&mut self, cfg: Config) {
        let old = std::mem::replace(&mut self.cfg, cfg);
        self.draft = crate::config::merge_changes(&old, &self.draft, &self.cfg);
        let (fields, lists, hotkeys) = (std::mem::take(&mut self.fields), std::mem::take(&mut self.lists), std::mem::take(&mut self.hotkeys));
        self.rebuild();
        for (f, edit) in fields {
            if edit.text != read(&old, f) {
                *self.field_mut(f) = edit;
            }
        }
        for (l, rows) in lists {
            if !same_rows(&rows, &read_list(&old, l))
                && let Some(slot) = self.lists.iter_mut().find(|(k, _)| *k == l)
            {
                slot.1 = rows;
            }
        }
        for (id, _, edit) in hotkeys {
            if edit.text != old.hotkeys.bindings.get(&id).cloned().unwrap_or_default()
                && let Some(slot) = self.hotkeys.iter_mut().find(|(k, _, _)| *k == id)
            {
                slot.2 = edit;
            }
        }
    }

    fn field_mut(&mut self, f: F) -> &mut TextEdit {
        let i = self.fields.iter().position(|(k, _)| *k == f).expect("every field is registered");
        &mut self.fields[i].1
    }

    fn field(&self, f: F) -> &TextEdit {
        &self.fields.iter().find(|(k, _)| *k == f).expect("every field is registered").1
    }

    /// Puts price check on the back thumb button and inspect on the forward one, away from the
    /// keyboard hand that moves the character. Another row holding either button gives it up.
    /// Like Record, it only fills the fields; Save applies it.
    fn thumb_preset(&mut self) {
        const PRESET: &[(&str, &str)] = &[("price-check", "mouse4"), ("inspect", "mouse5")];
        for (id, _, edit) in &mut self.hotkeys {
            let chord = edit.text.trim().to_lowercase();
            if let Some((_, button)) = PRESET.iter().find(|(action, _)| action == id) {
                edit.replace_text((*button).to_owned());
            } else if PRESET.iter().any(|(_, button)| *button == chord) {
                edit.replace_text(String::new());
            }
        }
        self.status = Some(("Price check is on mouse4 and inspect on mouse5. Press Save to use them.".into(), true));
    }

    fn save(&mut self) {
        let mut cfg = self.draft.clone();
        for (f, edit) in &self.fields {
            if let Err(e) = write(&mut cfg, *f, &edit.text) {
                self.status = Some((e, false));
                return;
            }
        }
        for (l, rows) in &self.lists {
            if let Err(e) = write_list(&mut cfg, *l, rows) {
                self.status = Some((e, false));
                return;
            }
        }
        // Hotkeys of chat commands added in this very save have no field yet; keep theirs.
        cfg.hotkeys.bindings.retain(|action, _| !self.hotkeys.iter().any(|(id, _, _)| id == action));
        for (id, describe, edit) in &self.hotkeys {
            if id.strip_prefix("command:").is_some_and(|c| cfg.command(c).is_none()) {
                continue;
            }
            let typed = edit.text.trim().to_lowercase();
            if typed.is_empty() {
                continue;
            }
            let chord = match sextant_platform::Chord::parse(&typed).and_then(|c| c.validate_hotkey().map(|()| c)) {
                Ok(chord) => chord,
                Err(e) => {
                    self.status = Some((format!("Hotkey “{typed}” for {describe}: {e}"), false));
                    return;
                }
            };
            // Compared as keys, not as text: `control+d`, `ctrl + d` and `ctrl+d` are one key.
            if let Some((other, _)) = cfg.hotkeys.bindings.iter().find(|(_, c)| sextant_platform::Chord::parse(c).is_ok_and(|c| c == chord)) {
                let other_label = self.hotkeys.iter().find(|(k, _, _)| k == other).map(|(_, d, _)| d.as_str()).unwrap_or(other.as_str());
                self.status = Some((format!("“{typed}” is bound to both “{other_label}” and “{describe}”"), false));
                return;
            }
            // Kept in the one spelling the rest of Sextant writes.
            cfg.hotkeys.bindings.insert(id.clone(), chord.to_string());
        }
        cfg.sanitize();
        self.draft = cfg.clone();
        // What these edits were made on: the engine keeps its own changes made since.
        let base = std::mem::replace(&mut self.cfg, cfg.clone());
        self.binds = bind_help(&cfg);
        self.recording = None;
        self.rebuild();
        self.status = Some(("Saved".into(), true));
        self.bus.send(Cmd::ConfigChanged { cfg: Box::new(cfg), base: Box::new(base) });
    }

    /// First run: open on the page that says what works here and what to set up.
    pub fn show_setup(&mut self) {
        self.section = Section::System;
        self.first_run = true;
    }

    pub fn show_account(&mut self) {
        self.section = Section::General;
    }

    /// The engine rewrote the list of hidden built-in warnings (older files named rules by
    /// label; they are ids now). Text being typed elsewhere is left alone.
    pub fn adopt_map_check(&mut self, cfg: &Config) {
        self.cfg.map_check.ignore = cfg.map_check.ignore.clone();
        self.draft.map_check.ignore = cfg.map_check.ignore.clone();
        if let Some(list) = self.lists.iter_mut().find(|(l, _)| *l == L::Ignore) {
            list.1 = read_list(&self.draft, L::Ignore);
        }
    }

    /// The engine's view of the account changed.
    pub fn set_account(&mut self, view: AccountView) {
        if !self.acct_name.focused && (self.acct_name.text.is_empty() || view.signed_in) {
            self.acct_name = TextEdit::new(view.name.clone());
        }
        self.account = view;
    }

    fn sign_in(&mut self) {
        // Empty is fine: the engine then takes the name the account page shows.
        let name = self.acct_name.text.trim().to_owned();
        let session = sextant_net::secrets::extract_poesessid(&self.acct_session.text);
        let typed = !self.acct_session.text.trim().is_empty();
        wipe(&mut self.acct_session);
        let Some(session) = session else {
            self.account.error = if typed {
                "No POESESSID found in what you entered: it is 32 characters of 0–9 and a–f.".into()
            } else {
                "Enter your POESESSID, or copy it and press Paste from clipboard.".into()
            };
            return;
        };
        self.account.error.clear();
        self.account.busy = true;
        self.bus.send(Cmd::SignIn { account: name, session: Some(session.into()) });
    }

    /// Signs in with the POESESSID found in the clipboard's text. What was copied is never
    /// shown or kept: only the extracted value goes on, through the same path as typing it.
    fn sign_in_from_clipboard(&mut self, clipboard: &str) {
        let Some(session) = sextant_net::secrets::extract_poesessid(clipboard) else {
            self.account.error = "No POESESSID on the clipboard. Copy its value from the browser's cookie list first.".into();
            return;
        };
        wipe(&mut self.acct_session);
        self.acct_session = TextEdit::new(session);
        self.sign_in();
    }

    fn needs_restart(&self) -> bool {
        self.restart_reason().is_some()
    }

    /// What saved change the running program has not picked up, in the words of the footer.
    fn restart_reason(&self) -> Option<&'static str> {
        let keys = self.cfg.hotkeys.bindings != self.started_with || (self.cfg.hotkeys.backend, self.cfg.hotkeys.stash_scroll, self.cfg.hotkeys.swallow) != self.started_input;
        let proxy = proxy_of(&self.cfg) != self.started_proxy;
        match (keys, proxy) {
            (true, true) => Some("Hotkey and proxy changes apply after a restart"),
            (true, false) => Some("Hotkey changes apply after a restart"),
            (false, true) => Some("Proxy changes apply after a restart"),
            (false, false) => None,
        }
    }

    pub fn play(&mut self, sound: Sound) {
        if self.players.is_none() && !self.audio_failed {
            let open = |samples: Vec<f32>| -> Result<AudioClipPlayer, String> {
                let clip = AudioClip::from_pcm_f32(48_000, 1, samples).map_err(|e| e.to_string())?;
                AudioClipPlayer::open(clip).map_err(|e| e.to_string())
            };
            let all = || -> Result<[AudioClipPlayer; 3], String> {
                Ok([open(tone(&[(880.0, 0.0), (1318.5, 0.11)], 0.7))?, open(tone(&[(659.3, 0.0)], 0.45))?, open(tone(&[(1046.5, 0.0), (1318.5, 0.09), (1568.0, 0.18)], 0.8))?])
            };
            match all() {
                Ok(players) => self.players = Some(players),
                Err(e) => {
                    crate::status::warn("sound", "Sounds", format!("Audio output is unavailable: {e}"), "");
                    self.audio_failed = true;
                }
            }
        }
        if let Some(players) = &self.players {
            let p = &players[sound as usize];
            p.stop();
            p.play();
        }
    }
}

/// The chord a key press stands for, in the words the config file uses: `ctrl+alt+d`, `f5`.
/// `None` for keys that cannot be a hotkey on their own (a bare modifier).
pub fn chord_text(ev: &rune::KeyEvent, base: Option<char>) -> Option<String> {
    use rune::Key;
    let key: String = match &ev.key {
        // The unshifted character of the physical key: shift+1, not "!".
        Key::Text(_) | Key::Command(_) if base.is_some_and(|b| b != ' ' && b.is_ascii_graphic()) => base?.to_ascii_lowercase().to_string(),
        Key::Text(t) if t == " " => "space".into(),
        Key::Text(t) if t.chars().count() == 1 => t.to_lowercase(),
        Key::Command(' ') => "space".into(),
        Key::Command(c) => c.to_lowercase().to_string(),
        Key::Function(n) => format!("f{n}"),
        Key::Enter => "enter".into(),
        Key::Tab => "tab".into(),
        Key::Backspace => "backspace".into(),
        Key::Delete => "delete".into(),
        Key::Insert => "insert".into(),
        Key::Home => "home".into(),
        Key::End => "end".into(),
        Key::PageUp => "pageup".into(),
        Key::PageDown => "pagedown".into(),
        Key::Left => "left".into(),
        Key::Right => "right".into(),
        Key::Up => "up".into(),
        Key::Down => "down".into(),
        Key::PrintScreen => "printscreen".into(),
        Key::Pause => "pause".into(),
        Key::ScrollLock => "scrolllock".into(),
        Key::CapsLock => "capslock".into(),
        Key::NumLock => "numlock".into(),
        Key::ContextMenu => "menu".into(),
        _ => return None,
    };
    let mut chord = String::new();
    for (held, name) in [(ev.mods.ctrl, "ctrl"), (ev.mods.alt, "alt"), (ev.mods.shift, "shift"), (ev.mods.logo, "super")] {
        if held {
            chord.push_str(name);
            chord.push('+');
        }
    }
    chord.push_str(&key);
    Some(chord)
}

/// Window-wide: while a hotkey row is recording, the next key press becomes its chord.
pub fn on_key_capture(s: &mut SettingsState, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let Some(id) = s.recording.clone() else { return false };
    // Only while its row is on screen: from another page, the keys belong to that page.
    if s.section != Section::Hotkeys {
        s.recording = None;
        return false;
    }
    if ev.key == rune::Key::Escape && !(ev.mods.ctrl || ev.mods.alt || ev.mods.shift || ev.mods.logo) {
        s.recording = None;
        return true;
    }
    let Some(chord) = chord_text(ev, tx.key_base()) else { return true };
    s.recording = None;
    match sextant_platform::Chord::parse(&chord) {
        Ok(_) => {
            if let Some((_, _, edit)) = s.hotkeys.iter_mut().find(|(k, _, _)| *k == id) {
                edit.replace_text(chord);
            }
            s.status = None;
        }
        Err(e) => s.status = Some((format!("“{chord}” cannot be used as a hotkey: {e}"), false)),
    }
    true
}

// ------------------------------------------------------------------------------------- view

fn section_title(title: &str, hint: &str) -> El {
    let p = pal();
    let mut c = col().w_full().gap(3.0).pt(6.0).child(text(title).font(theme::TITLE).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.muted).wrap());
    }
    c
}

fn label_col(label: &str, hint: &str) -> El {
    let p = pal();
    let mut c = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(text(label).font(theme::BODY).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.faint).wrap());
    }
    c
}

fn line() -> El {
    row().w_full().min_h(34.0).gap(12.0).center_y()
}

fn toggle(label: &str, hint: &str, cfg: &Config, get: fn(&mut Config) -> &mut bool) -> El {
    let p = pal();
    let mut probe = cfg.clone();
    let on = *get(&mut probe);
    let knob = el().size(14.0, 14.0).radius(7.0).fill(if on { p.on_accent } else { p.muted });
    let track = row().size(34.0, 20.0).radius(10.0).px(3.0).center_y().fill(if on { p.accent } else { p.raised }).border(1.0, if on { p.accent } else { p.border_strong });
    let track = if on { track.justify_end() } else { track };
    line()
        .key(format!("toggle-{label}"))
        .cursor(rune::Cursor::Pointer)
        .role("switch")
        .label(label)
        .checked(on)
        .focusable(true)
        .on_press(move |s: &mut SettingsState| {
            let v = get(&mut s.draft);
            *v = !*v;
            s.status = None;
        })
        .child(label_col(label, hint))
        .child(track.child(knob))
}

fn input(s: &SettingsState, f: F, width: f32, placeholder: &'static str) -> El {
    let p = pal();
    let field = text_input(s.field(f), theme::BODY)
        .key(format!("field-{f:?}"))
        .label(placeholder)
        .single_line()
        .w_full()
        .color(p.text)
        .placeholder(placeholder, p.faint)
        .on_edit(edit_access(move |s: &mut SettingsState| s.field_mut(f)))
        .on_submit(|s: &mut SettingsState, _| s.save());
    let field = if f == F::TgToken { field.secure() } else { field };
    let mut wrap = el().h(28.0).px(9.0).well().center_y().child(field);
    wrap = if width > 0.0 { wrap.w(width) } else { wrap.grow(1.0).shrink().min_w(0.0) };
    wrap
}

fn field_row(s: &SettingsState, label: &str, hint: &str, f: F, width: f32, placeholder: &'static str) -> El {
    line().child(label_col(label, hint)).child(input(s, f, width, placeholder))
}

fn wide_field(s: &SettingsState, label: &str, hint: &str, f: F, placeholder: &'static str) -> El {
    let p = pal();
    let mut c = col().w_full().gap(4.0).py(4.0).child(text(label).font(theme::BODY).color(p.text));
    if !hint.is_empty() {
        c = c.child(text(hint).font(theme::SMALL).color(p.faint).wrap());
    }
    c.child(row().w_full().child(input(s, f, 0.0, placeholder)))
}

fn list_rows(s: &SettingsState, l: L) -> &[ListRow] {
    s.lists.iter().find(|(k, _)| *k == l).map(|(_, rows)| rows.as_slice()).unwrap_or(&[])
}

fn list_rows_mut(s: &mut SettingsState, l: L) -> &mut Vec<ListRow> {
    let i = s.lists.iter().position(|(k, _)| *k == l).expect("every list is registered");
    &mut s.lists[i].1
}

/// An editable list: one row of text fields per entry, a remove button each, and an add button.
fn list_editor(s: &SettingsState, l: L) -> El {
    let p = pal();
    let spec = list_spec(l);
    let rows = list_rows(s, l);
    let mut c = col().w_full().gap(4.0);
    if rows.is_empty() {
        c = c.child(text(spec.empty).font(theme::SMALL).color(p.faint));
    }
    for (i, r) in rows.iter().enumerate() {
        let mut line = row().key(format!("list-{l:?}-{i}")).w_full().gap(6.0).center_y();
        for (n, (placeholder, width)) in spec.cols.iter().copied().enumerate() {
            let Some(edit) = r.cells.get(n) else { continue };
            let field = text_input(edit, theme::BODY)
                .key(format!("list-{l:?}-{i}-{n}"))
                .label(placeholder)
                .single_line()
                .w_full()
                .color(p.text)
                .placeholder(placeholder, p.faint)
                .on_edit(edit_access(move |s: &mut SettingsState| &mut list_rows_mut(s, l)[i].cells[n]))
                .on_submit(|s: &mut SettingsState, _| s.save());
            let wrap = el().h(28.0).px(9.0).well().center_y().child(field);
            line = line.child(if width > 0.0 { wrap.w(width) } else { wrap.grow(1.0).shrink().min_w(0.0) });
        }
        if let Some(flag) = spec.flag {
            line = line.child(
                row().key(format!("list-{l:?}-{i}-flag")).gap(5.0).center_y().cursor(rune::Cursor::Pointer).role("checkbox").label(flag).checked(r.flag).focusable(true)
                    .on_press(move |s: &mut SettingsState| {
                        let row = &mut list_rows_mut(s, l)[i];
                        row.flag = !row.flag;
                        s.status = None;
                    })
                    .child(theme::checkbox(r.flag, true))
                    .child(text(flag).font(theme::SMALL).color(p.muted).a11y_hidden()),
            );
        }
        line = line.child(theme::icon_button(&rune_kit::glyphs::CLOSE, "Remove this row").key(format!("list-{l:?}-{i}-remove")).size(22.0, 22.0).on_press(move |s: &mut SettingsState| {
            list_rows_mut(s, l).remove(i);
            s.status = None;
        }));
        c = c.child(line);
    }
    c.child(row().pt(2.0).child(theme::button(spec.add, Btn::Ghost).key(format!("list-{l:?}-add")).on_press(move |s: &mut SettingsState| {
        let cols = list_spec(l).cols.len();
        let mut row = ListRow { id: String::new(), cells: (0..cols).map(|_| TextEdit::new("")).collect(), flag: l == L::Commands };
        row.cells[0].focused = true;
        list_rows_mut(s, l).push(row);
        s.status = None;
    })))
}

fn segmented(key: &str, options: &[(&'static str, &'static str)], current: &str, set: fn(&mut Config, &'static str)) -> El {
    let mut seg = theme::segments_track();
    for (value, label) in options.iter().copied() {
        let on = value == current;
        seg = seg.child(
            el().key(format!("{key}-{value}"))
                .h(24.0)
                .px(10.0)
                .center()
                .segment(on)
                .cursor(rune::Cursor::Pointer)
                .role("radio")
                .label(label)
                .checked(on)
                .on_press(move |s: &mut SettingsState| {
                    set(&mut s.draft, value);
                    s.status = None;
                })
                .child(theme::segment_text(label, on)),
        );
    }
    seg
}

/// The starting profile of one kind of item: the default, or one of the four.
fn kind_profile(kind: sextant_core::CheckKind, current: &str) -> El {
    const OPTIONS: [(&str, &str); 5] = [("", "Default"), ("quick", "Quick"), ("exact", "Exact"), ("broad", "Broad"), ("base", "Base")];
    let id = kind.id();
    let current = match current {
        "crafting" => "base",
        c => c,
    };
    let mut seg = theme::segments_track();
    for (value, label) in OPTIONS {
        let on = value == current;
        seg = seg.child(
            el().key(format!("kind-{id}-{value}"))
                .h(24.0)
                .px(10.0)
                .center()
                .segment(on)
                .cursor(rune::Cursor::Pointer)
                .role("radio")
                .label(format!("{}: {label}", kind.label()))
                .checked(on)
                .on_press(move |s: &mut SettingsState| {
                    if value.is_empty() {
                        s.draft.price_check.kind_profiles.remove(id);
                    } else {
                        s.draft.price_check.kind_profiles.insert(id.to_owned(), value.to_owned());
                    }
                    s.status = None;
                })
                .child(theme::segment_text(label, on)),
        );
    }
    choice_row(kind.label(), "", seg)
}

fn choice_row(label: &str, hint: &str, seg: El) -> El {
    line().child(label_col(label, hint)).child(seg)
}

const CORNERS: &[(&str, &str)] = &[("top-left", "Top left"), ("top", "Top"), ("top-right", "Top right"), ("bottom-left", "Bottom left"), ("bottom", "Bottom"), ("bottom-right", "Bottom right")];

fn league_chips(s: &SettingsState, game: usize, f: F) -> Option<El> {
    let names = &s.leagues[game];
    if names.is_empty() {
        return None;
    }
    let current = s.field(f).text.trim().to_owned();
    let mut chips = row().w_full().flex_wrap().gaps(6.0, 6.0).pb(4.0);
    for (i, name) in names.iter().enumerate().take(12) {
        let value = name.clone();
        chips = chips.child(theme::chip(name, (current == *name).then_some(true)).key(format!("league-{game}-{i}")).on_press(move |s: &mut SettingsState| {
            s.field_mut(f).replace_text(value.clone());
            s.status = None;
        }));
    }
    Some(chips)
}

fn general(s: &SettingsState) -> El {
    let d = &s.draft;
    let game = match d.general.game {
        GameChoice::Auto => "auto",
        GameChoice::Both => "both",
        GameChoice::Poe1 => "poe1",
        GameChoice::Poe2 => "poe2",
    };
    let intro = if s.both_games() {
        "What both games share, including your pathofexile.com account. Each game's league and log are on its own page."
    } else {
        "Settings for every overlay, including your pathofexile.com account. The game's league and log are on its own page."
    };
    col().w_full().gap(4.0)
        .child(section_title("General", intro))
        .child(choice_row(
            "Games",
            "Auto shows only the game you are playing and switches automatically when you start the other. Both shows the two side by side, with a switch at the top of the panel. PoE 1 or PoE 2 leaves the other game unwatched.",
            segmented("game", &[("auto", "Auto"), ("both", "Both"), ("poe1", "PoE 1"), ("poe2", "PoE 2")], game, |c, v| {
                c.general.game = match v {
                    "both" => GameChoice::Both,
                    "poe1" => GameChoice::Poe1,
                    "poe2" => GameChoice::Poe2,
                    _ => GameChoice::Auto,
                }
            }),
        ))
        .child(toggle("Only react while the game is focused", "Hotkeys do nothing and overlays hide in other windows.", d, |c| &mut c.general.require_game_focus))
        .child(field_row(s, "Overlay opacity", "Percent, 30–100, for the HUD and trade cards. The panel is always opaque.", F::Opacity, 80.0, "96"))
        .child(field_row(s, "Overlay size", "Percent, 60–200, for the panel, trade cards, HUD and notices.", F::UiScale, 80.0, "100"))
        .child(toggle("Colour-blind palette", "Blue, yellow and vermilion instead of green, amber and red, in every overlay.", d, |c| &mut c.general.color_blind))
        .child(toggle("Turn off animations", "Things jump into place instead of sliding or growing. Colours still change with a very short fade.", d, |c| &mut c.general.reduce_motion))
        .child(theme::divider())
        .child(wide_field(s, "HTTP proxy", "Optional, for example http://127.0.0.1:8080.", F::Proxy, "None"))
        .child(theme::divider())
        .child(account(s))
        .child(theme::divider())
        .child(usage_counts(s))
}

/// The switch for the anonymous usage counts, with the next report as it would be sent.
fn usage_counts(s: &SettingsState) -> El {
    let p = pal();
    let small = |t: &str| text(t.to_owned()).font(theme::SMALL).color(p.muted).wrap();
    let (when, report) = match sextant_net::usage::current() {
        Some(counts) => ("The next report, with the counts so far:", counts.next(crate::engine::usage::unix_now())),
        None => ("The first report, sent soon after you save. Later ones add the number of requests per site since the one before:", sextant_net::usage::Usage::default().next(0)),
    };
    col().w_full().gap(6.0)
        .child(section_title("Anonymous usage counts", "Off unless you turn this on. The counts show how many people use Sextant and how much it asks of other sites."))
        .child(toggle(
            "Share anonymous usage counts",
            "Once a day, Sextant tells its price service that one more player was here, whether that was the first time this week or month, and how many requests it made to each site.",
            &s.draft,
            |c| &mut c.general.share_usage,
        ))
        .child(small(when))
        .child(mono_block("usage-report", &report.json()))
        .child(small("That is all of it, besides Sextant's name and version, which every request carries: no ID, account, character, league or item. The service adds it to its totals and keeps nothing else. Cloudflare, which runs the service, sees your IP address, as with every price request. Turning this off deletes the counts on this computer."))
}

/// Everything that belongs to one game and not the other.
fn game_page(s: &SettingsState, poe2: bool) -> El {
    let p = pal();
    let c = theme::game_color(poe2);
    let (name, league, log) = if poe2 { ("Path of Exile 2", F::League2, F::Log2) } else { ("Path of Exile", F::League1, F::Log1) };
    let (character, hideout) = if poe2 { (F::Char2, F::Hideout2) } else { (F::Char1, F::Hideout1) };
    let facts = &s.log_facts;
    let g = usize::from(poe2);
    let unused = matches!((s.draft.general.game, poe2), (GameChoice::Poe1, true) | (GameChoice::Poe2, false));
    let mut page = col().w_full().gap(4.0).child(
        row().w_full().gap(10.0).center_y().pb(6.0)
            .child(el().size(10.0, 10.0).radius(5.0).fill(c))
            .child(text(name).font(theme::TITLE).color(c))
            .child(spacer())
            .child(text(if unused { "Not in use" } else { "In use" }).font(theme::SMALL_STRONG).color(if unused { p.faint } else { p.good })),
    );
    if unused {
        page = page.child(text("This game is turned off under General → Games. Its settings are kept.").font(theme::SMALL).color(p.warn).wrap());
    }
    page = page.child(field_row(s, "League", "Exactly as named on the trade site. Leave empty to follow the current challenge league.", league, 220.0, "Standard"));
    if let Some(chips) = league_chips(s, usize::from(poe2), league) {
        page = page.child(chips);
    }
    page = page.child(wide_field(
        s,
        "Client.txt",
        "Found automatically in Steam, Flatpak Steam and common Wine prefixes. Set a path only if yours is elsewhere.",
        log,
        "Found automatically",
    ));
    if !facts.log[g].is_empty() {
        page = page.child(text(format!("Following {}. See Settings → System for log status.", facts.log[g])).font(theme::SMALL).color(p.faint).wrap());
    }
    page = page.child(text("The log is read in English, German, French, Portuguese, Spanish, Russian, Thai and Korean. Japanese, Chinese and Turkish clients support area changes only (shown in Settings → System).").font(theme::SMALL).color(p.faint).wrap());
    page = page.child(wide_field(
        s,
        "Path of Building folder",
        if poe2 {
            "Sextant runs your own Path of Building PoE2, without its window, to show what an item would do to your build. It looks in the usual Windows, Wine, Proton and Bottles folders and for rusty-path-of-building (also the Flathub app). Set the folder that holds manifest.xml if yours is elsewhere. Sextant never changes it."
        } else {
            "Sextant runs your own Path of Building Community, without its window, to show what an item would do to your build. It looks in the usual Windows, Wine, Proton and Bottles folders, in /opt and for rusty-path-of-building (also the Flathub app). Set the folder that holds manifest.xml if yours is elsewhere. Sextant never changes it."
        },
        if poe2 { F::Pob2 } else { F::Pob1 },
        "Found automatically",
    ));
    page = page.child(theme::divider()).child(field_row(
        s,
        "Your character",
        "Deaths, level-ups and the levelling guide follow this character, and {char} in chat commands is its name. Leave empty to follow the first character the log shows levelling up or dying after each login.",
        character,
        220.0,
        "Picked up from the log",
    ));
    if !facts.characters[g].is_empty() {
        let current = s.field(character).text.trim().to_owned();
        let mut chips = row().w_full().flex_wrap().gaps(6.0, 6.0).pb(4.0);
        for (i, (name, detail)) in facts.characters[g].iter().enumerate() {
            let value = name.clone();
            chips = chips.child(
                theme::chip(name, (current == *name).then_some(true)).key(format!("character-{g}-{i}")).help(if detail.is_empty() { "Seen in the game log".to_owned() } else { format!("{detail} · seen in the game log") }).on_press(move |s: &mut SettingsState| {
                    s.field_mut(character).replace_text(value.clone());
                    s.status = None;
                }),
            );
        }
        page = page.child(chips);
    }
    let guess = &facts.hideout_guess[g];
    page = page.child(field_row(
        s,
        "Your hideout",
        "Trade cards say “the buyer is here” when somebody joins you in this hideout, and count a visit to any other hideout after your own whisper as going to the seller. Leave empty to use the hideout you enter most.",
        hideout,
        220.0,
        if guess.is_empty() { "The one you enter most" } else { "Taken from the log" },
    ));
    if !facts.hideouts[g].is_empty() {
        let current = s.field(hideout).text.trim().to_owned();
        let mut chips = row().w_full().flex_wrap().gaps(6.0, 6.0).pb(4.0);
        for (i, (id, name)) in facts.hideouts[g].iter().enumerate() {
            let value = id.clone();
            let on = current.eq_ignore_ascii_case(id) || current.eq_ignore_ascii_case(name);
            chips = chips.child(
                theme::chip(name, on.then_some(true)).key(format!("hideout-{g}-{i}")).help(if guess.eq_ignore_ascii_case(id) { format!("{id} · the one in use now") } else { id.clone() }).on_press(move |s: &mut SettingsState| {
                    s.field_mut(hideout).replace_text(value.clone());
                    s.status = None;
                }),
            );
        }
        page = page.child(chips);
    }
    let uses = if poe2 {
        "Signing in under General lets Sextant read your merchant sales, live searches and character imports here. Path of Exile 2 has no stash API, so there is no stash tracker."
    } else {
        "Signing in under General lets Sextant read your stash, merchant sales, live searches and character imports."
    };
    page.child(theme::divider()).child(text(uses).font(theme::SMALL).color(p.muted).wrap())
}

fn hotkeys(s: &SettingsState) -> El {
    let p = pal();
    let d = &s.draft;
    let backend = match d.hotkeys.backend {
        HotkeyBackend::Auto => "auto",
        HotkeyBackend::Portal => "portal",
        HotkeyBackend::Evdev => "evdev",
        HotkeyBackend::None => "none",
    };
    let mut c = col().w_full().gap(4.0)
        .child(section_title("Hotkeys", crate::desktop::HOTKEYS_INTRO))
        .child(choice_row(
            "Backend",
            crate::desktop::BACKEND_HELP,
            segmented("backend", crate::desktop::BACKEND_CHOICES, backend, |c, v| {
                c.hotkeys.backend = match v {
                    "portal" => HotkeyBackend::Portal,
                    "evdev" => HotkeyBackend::Evdev,
                    "none" => HotkeyBackend::None,
                    _ => HotkeyBackend::Auto,
                }
            }),
        ))
        .child(toggle("Ctrl+wheel switches stash tabs", crate::desktop::STASH_SCROLL_HELP, d, |c| &mut c.hotkeys.stash_scroll))
        .children(cfg!(windows).then(|| toggle(crate::desktop::SWALLOW_LABEL, crate::desktop::SWALLOW_HELP, d, |c| &mut c.hotkeys.swallow)))
        .child(theme::divider())
        .child(section_title(
            "Chat commands",
            "Lines typed into game chat for you: /hideout, /dnd, /kick {char}, /invite {last}. {last} is whoever whispered you last, {char} your own character. Untick Send to leave the text in the chat box. The last column limits a command to poe1 or poe2. Save, then give each a hotkey below.",
        ))
        .child(list_editor(s, L::Commands))
        .child(theme::divider())
        .child(section_title("Keys", ""))
        .child(
            line()
                .child(label_col("Use the mouse's thumb buttons", crate::desktop::THUMB_PRESET_HELP))
                .child(theme::button("Apply", Btn::Ghost).key("hotkey-thumb-preset").on_press(|s: &mut SettingsState| s.thumb_preset())),
        );
    for (i, (id, describe, edit)) in s.hotkeys.iter().enumerate() {
        // Keys for what only the game not shown has: left out, unless one is bound already
        // (so it can still be cleared).
        let other_game = match id.as_str() {
            "switch-game" => !s.both_games(),
            "stash" | "stash-refresh" => !s.games[0],
            _ => false,
        };
        if other_game && edit.text.trim().is_empty() {
            continue;
        }
        let field = text_input(edit, theme::NUM)
            .key(format!("hotkey-{id}"))
            .label(describe.clone())
            .single_line()
            .w_full()
            .color(p.text)
            .placeholder("Unbound", p.faint)
            .on_edit(edit_access(move |s: &mut SettingsState| &mut s.hotkeys[i].2))
            .on_submit(|s: &mut SettingsState, _| s.save());
        let recording = s.recording.as_deref() == Some(id.as_str());
        let slot = if recording {
            el().w(150.0).h(28.0).px(9.0).radius(theme::R).fill(p.accent_dim).border(1.0, p.accent).center_y().child(text("Press keys… (Esc cancels)").font(theme::SMALL).color(p.text).truncate())
        } else {
            el().w(150.0).h(28.0).px(9.0).well().center_y().child(field)
        };
        let row_id = id.clone();
        c = c.child(
            line()
                .child(label_col(describe, id))
                .child(theme::button(if recording { "Cancel" } else { "Record" }, Btn::Ghost).key(format!("hotkey-{id}-record")).on_press_tx(move |s: &mut SettingsState, tx: &mut Tx| {
                    s.recording = if s.recording.as_deref() == Some(row_id.as_str()) { None } else { Some(row_id.clone()) };
                    // A focused field would take the keys as text.
                    tx.blur();
                }))
                .child(slot),
        );
    }
    c
}

fn price(s: &SettingsState) -> El {
    let d = &s.draft;
    let profile: &str = match d.price_check.default_profile.as_str() {
        "exact" => "exact",
        "broad" => "broad",
        "base" | "crafting" => "base",
        _ => "quick",
    };
    let side: &str = match d.price_check.panel_side.as_str() {
        "left" => "left",
        "right" => "right",
        "center" => "center",
        _ => "auto",
    };
    // The trade site's own choices; an empty value follows the two switches below.
    let sellers: &str = match d.price_check.status.trim().to_lowercase().as_str() {
        "available" => "available",
        "securable" => "securable",
        "onlineleague" => "onlineleague",
        "online" => "online",
        "any" => "any",
        _ => "",
    };
    let listed: &str = match crate::engine::translate::listed_within_from(&d.price_check.listed_within).map(|w| w.option()) {
        Some("1hour") => "1hour",
        Some("3hours") => "3hours",
        Some("12hours") => "12hours",
        Some("1day") => "1day",
        Some("3days") => "3days",
        Some("1week") => "1week",
        Some("2weeks") => "2weeks",
        Some("1month") => "1month",
        Some("2months") => "2months",
        _ => "",
    };
    col().w_full().gap(4.0)
        .child(section_title("Price check", ""))
        .child(toggle("Search as soon as the panel opens", "Off: review the filters first, then press Search. Easier on the trade site's rate limit.", d, |c| &mut c.price_check.auto_search))
        .child(choice_row(
            "Default filters",
            "Quick picks the modifiers that matter; Exact matches every roll.",
            segmented("profile", &[("quick", "Quick"), ("exact", "Exact"), ("broad", "Broad"), ("base", "Base")], profile, |c, v| c.price_check.default_profile = v.into()),
        ))
        .child(theme::caption("Filters by kind of item").pt(4.0))
        .child(text("If an item matches more than one kind (such as a corrupted unique), it uses the first option below that is not Default. Switching to Broad keeps your ticked filters and only lowers their minimums.").font(theme::SMALL).color(pal().muted).wrap())
        .children(sextant_core::CheckKind::ALL.iter().map(|k| kind_profile(*k, d.price_check.kind_profiles.get(k.id()).map(String::as_str).unwrap_or(""))))
        .child(field_row(s, "Minimum roll", "Percent of the item's own roll used as the search minimum.", F::MinRoll, 80.0, "90"))
        .child(field_row(s, "Broad minimum roll", "Percent of the item's roll used as the minimum for Broad filters.", F::BroadRoll, 80.0, "75"))
        .child(toggle("Exact filters also set a maximum", "Exact then matches the item's rolls on both sides instead of “at least”.", d, |c| &mut c.price_check.exact_sets_max))
        .child(field_row(s, "Listings to load", "10–100. Every 10 listings is one request to the trade site, so higher numbers are slower.", F::FetchCount, 80.0, "20"))
        .child(choice_row(
            "Sellers",
            "Which listings a search starts with. “From the switches” follows the two switches below.",
            segmented("sellers", &[("", "From the switches"), ("available", "Buyout + in person"), ("securable", "Instant buyout"), ("onlineleague", "Online in league"), ("online", "Online"), ("any", "Anyone")], sellers, |c, v| c.price_check.status = v.into()),
        ))
        .child(toggle("Only what can be bought now", "Instant buyout, and sellers who are online. Off adds sellers who are offline.", d, |c| &mut c.price_check.online_only))
        .child(toggle("Instant buyout only", "Listings you can buy without waiting for the seller.", d, |c| &mut c.price_check.instant_buyout_only))
        .child(choice_row(
            "Listed within",
            "Leave out listings older than this.",
            segmented("listed", &[("", "Any time"), ("1hour", "1h"), ("3hours", "3h"), ("12hours", "12h"), ("1day", "1d"), ("3days", "3d"), ("1week", "1 wk"), ("2weeks", "2 wk"), ("1month", "1 mo"), ("2months", "2 mo")], listed, |c, v| c.price_check.listed_within = v.into()),
        ))
        .child(field_row(s, "Price currency", "Only listings priced in this currency, by trade ID: chaos, divine, exalted, chaos_divine… Leave empty for any. An ID the game's trade site does not offer is ignored.", F::PriceCurrency, 140.0, "Any"))
        .child(toggle("One listing per seller", "Collapse listings by account, so one seller's many copies do not fill the list.", d, |c| &mut c.price_check.collapse_by_account))
        .child(field_row(s, "Bulk exchange: pay with", "Currencies offered when buying in bulk, by exchange ID, comma-separated. Leave empty to use the game's defaults.", F::ExchangeHave, 200.0, "chaos, divine"))
        .child(toggle("Whisper through the trade site", "When signed in, send whispers through pathofexile.com instead of pasting them into game chat. Works while the game is not focused.", d, |c| &mut c.price_check.direct_whisper))
        .child(toggle("Exclude corrupted and mirrored items", "When yours is neither. Hardly anything can be crafted on them, so most sell for less.", d, |c| &mut c.price_check.exclude_corrupted))
        .child(toggle("Filter by item level", "", d, |c| &mut c.price_check.include_item_level))
        .child(theme::divider())
        .child(section_title("Estimates", ""))
        .child(toggle("poe.ninja", "Market value for uniques, currency, gems, maps and more.", d, |c| &mut c.price_check.ninja))
        .children(s.games[0].then(|| toggle("poeprices.info", if s.both_games() { "Automated estimate for rare items (Path of Exile). Sends item text to poeprices.info, whose domain showed a parked page in December 2026." } else { "Automated estimate for rare items. Sends item text to poeprices.info, whose domain showed a parked page in December 2026." }, d, |c| &mut c.price_check.poeprices)))
        .child(theme::divider())
        .child(section_title("Copying the item", ""))
        .child(toggle("Advanced copy (Ctrl+Alt+C)", "Includes modifier tiers and roll ranges.", d, |c| &mut c.price_check.advanced_copy))
        .child(toggle("Restore the clipboard afterwards", if cfg!(windows) { "Puts back the text you had copied. Anything else (an image) is replaced by the item." } else { "Puts back what you had copied, images and copied files included." }, d, |c| &mut c.price_check.restore_clipboard))
        .child(field_row(s, "Clipboard wait", "Milliseconds to wait for the game to copy the item.", F::Timeout, 80.0, "350"))
        .child(choice_row(
            "Panel position",
            "“Beside inventory” sits to the left of your inventory.",
            segmented("side", &[("auto", "Beside inventory"), ("left", "Left"), ("center", "Centre"), ("right", "Right")], side, |c, v| c.price_check.panel_side = v.into()),
        ))
        .child(toggle("Close the panel when you click the game", "The click still reaches the game.", d, |c| &mut c.price_check.close_on_click))
}

fn trade(s: &SettingsState) -> El {
    let d = &s.draft;
    let pos = CORNERS.iter().find(|(v, _)| *v == d.trade.position).map(|(v, _)| *v).unwrap_or("top-right");
    col().w_full().gap(4.0)
        .child(section_title("Trade notifications", "Built from whispers in the game log, in every language the trade sites write them: English, German, French, Portuguese, Spanish, Russian, Thai and Korean. Japanese, Chinese and Turkish clients are not supported."))
        .child(toggle("Show notifications", "", d, |c| &mut c.trade.notifications))
        .child(toggle("Incoming (people buying from you)", "", d, |c| &mut c.trade.incoming))
        .child(toggle("Outgoing (your own whispers)", "", d, |c| &mut c.trade.outgoing))
        .child(toggle("Compact cards", "Only the selected card shows its buttons.", d, |c| &mut c.trade.compact))
        .child(choice_row("Position", "", segmented("trade-pos", CORNERS, pos, |c, v| c.trade.position = v.into())))
        .child(field_row(s, "Visible at once", "", F::MaxVisible, 80.0, "5"))
        .child(field_row(s, "Auto-dismiss", "Seconds since the last whisper; 0 keeps requests until you act. A buyer who is in your hideout is never dismissed.", F::AutoDismiss, 80.0, "0"))
        .child(toggle("Close a card when the buyer leaves", "A buyer who came to your hideout and left without trading is gone; their card goes with them.", d, |c| &mut c.trade.auto_dismiss_on_leave))
        .child(toggle("Show AFK and Do Not Disturb", "A banner where the cards are while the game is in AFK or Do Not Disturb mode. In Do Not Disturb, whispers do not reach you at all, so no card can appear.", d, |c| &mut c.trade.show_away))
        .child(toggle("Sound on a new request", "", d, |c| &mut c.trade.sound_on_request))
        .child(toggle("Sound when the buyer arrives", "", d, |c| &mut c.trade.sound_on_join))
        .child(toggle("Sound when a live search finds something", "Searches saved on the Market tab can be watched for new listings.", d, |c| &mut c.trade.sound_on_live))
        .child(toggle("Highlight the item in the stash", "Frames the stash cell named in the whisper when the buyer arrives.", d, |c| &mut c.trade.highlight_stash))
        .child(theme::divider())
        .child(section_title("Messages", "Placeholders: {item}, {price}, {player}, {league}."))
        .child(wide_field(s, "Thanks", "Pressing Thanks also records the trade. Kicking the buyer, or leaving the seller's party, is a button of its own.", F::Thanks, ""))
        .child(wide_field(s, "Still interested?", "", F::Still, ""))
        .child(wide_field(s, "Busy", "", F::Busy, ""))
        .child(wide_field(s, "Sold", "", F::Sold, ""))
        .child(theme::divider())
        .child(section_title("Quick replies", "Extra buttons on the cards of people buying from you, with the same placeholders. Tick Dismiss to close the card after sending."))
        .child(list_editor(s, L::Replies))
        .child(theme::divider())
        .child(section_title("Ignored players", "Trade whispers from these characters are dropped: no card, no sound. Each dropped whisper is noted in Tools → Session → Log, and Tools → Trades counts them."))
        .child(list_editor(s, L::TradeIgnore))
        .child(theme::divider())
        .child(section_title("History", "Completed trades are listed in Tools → Trades, where they can be copied as CSV."))
        .child(field_row(s, "Keep completed trades for", "Days.", F::HistoryDays, 80.0, "30"))
        .child(theme::divider())
        .child(section_title("External notifications", "Send new trade requests and live search results outside the game."))
        .child(toggle("Only while you are away", "Send them only in AFK mode, or while another window is in front of the game.", d, |c| &mut c.trade.forward_only_away))
        .child(section_title("Telegram", "To a Telegram chat, through your own bot. Leave empty to disable."))
        .child(wide_field(
            s,
            "Bot token",
            if s.account.telegram_stored {
                "A token is stored in the system keyring. Type a new one to replace it."
            } else if s.account.persistent {
                "Moved into the system keyring when you save."
            } else {
                "No system keyring is available, so the token is kept in the settings file (readable only by you)."
            },
            F::TgToken,
            if s.account.telegram_stored { "•••••• stored" } else { "123456:ABC…" },
        ))
        .child(wide_field(s, "Chat ID", "Numeric ID of the Telegram chat or user to notify.", F::TgChat, ""))
        .children(s.account.telegram_stored.then(|| {
            row().child(theme::button("Forget the stored token", Btn::Ghost).key("tg-forget").on_press(|s: &mut SettingsState| s.bus.send(Cmd::ForgetTelegram)))
        }))
        .child(section_title("Discord", "Send notifications to a channel on your server. Create a webhook URL in the channel's settings under Integrations → Webhooks. Leave empty to disable."))
        .child(wide_field(
            s,
            "Webhook",
            if s.account.discord_stored {
                "A webhook is stored in the system keyring. Paste a new one to replace it."
            } else if s.account.persistent {
                "Anyone with this address can post to the channel, so it is moved into the system keyring when you save."
            } else {
                "Anyone with this address can post to the channel. No system keyring is available, so it is kept in the settings file (readable only by you)."
            },
            F::Discord,
            if s.account.discord_stored { "•••••• stored" } else { "https://discord.com/api/webhooks/…" },
        ))
        .children(s.account.discord_stored.then(|| {
            row().child(theme::button("Forget the stored webhook", Btn::Ghost).key("discord-forget").on_press(|s: &mut SettingsState| s.bus.send(Cmd::ForgetDiscord)))
        }))
}

fn widgets(s: &SettingsState) -> El {
    let d = &s.draft;
    let pos = CORNERS.iter().find(|(v, _)| *v == d.hud.position).map(|(v, _)| *v).unwrap_or("top-left");
    col().w_full().gap(4.0)
        .child(section_title("Guide and session", ""))
        .child(toggle("Campaign guide", "The next steps of the campaign route, advanced as you enter zones. Shown only in the campaign's zones and towns, and hidden once the route is finished.", d, |c| &mut c.hud.guide))
        .child(toggle("Show optional steps", "", d, |c| &mut c.hud.optional_steps))
        .child(toggle("Session statistics", "Time in the current area, maps per hour, deaths.", d, |c| &mut c.hud.session))
        .child(choice_row("Position", "", segmented("hud-pos", CORNERS, pos, |c, v| c.hud.position = v.into())))
        .child(text("Lines of the session widget").font(theme::BODY_STRONG).color(pal().text).pt(6.0))
        .child(text("Whatever is switched off here is still in Tools → Session, with the map history, level history and the session log.").font(theme::SMALL).color(pal().faint).wrap())
        .child(toggle("Area", "The area's name, level and kind (map, town, hideout…), and the time in it.", d, |c| &mut c.hud.area))
        .child(toggle("Level", "The character's level, class and league, and the time at this level.", d, |c| &mut c.hud.level))
        .child(toggle("Experience penalty", "A warning when the area's level costs this character experience.", d, |c| &mut c.hud.xp))
        .child(toggle("AFK and Do Not Disturb", "", d, |c| &mut c.hud.away))
        .child(toggle("Map timer", "The running map with its tier and the time spent in it, side areas included.", d, |c| &mut c.hud.map_timer))
        .child(toggle("Monsters remaining", "The answer to /remaining, until you leave the area.", d, |c| &mut c.hud.monsters))
        .child(toggle("Campaign splits", "Time in the current act and since the first area, while in the campaign.", d, |c| &mut c.hud.splits))
        .child(toggle("Session totals", "Session time, maps, maps per hour, average map time, deaths, levels gained.", d, |c| &mut c.hud.stats))
        .child(text("Levelling route").font(theme::BODY_STRONG).color(pal().text).pt(6.0))
        .child(choice_row(
            "Bandits",
            "Path of Exile: whom the route helps in Deal with the Bandits. The same choice is in Tools → Guide.",
            segmented("hud-bandit", &[("kill-all", "Kill all"), ("alira", "Alira"), ("kraityn", "Kraityn"), ("oak", "Oak")], crate::engine::BANDIT_IDS[crate::engine::bandit_index(&d.hud.bandit)], |c, v| c.hud.bandit = v.into()),
        ))
        .child(toggle("League start", "On: every waypoint, trial and quest reward. Off: a rerun with twink gear that skips what it does not need.", d, |c| &mut c.hud.league_start))
        .child(wide_field(
            s,
            "Zone layout pictures",
            "Sextant does not come with zone layout pictures: the ones the route names belong to another project and may not be redistributed. If you have them, name the folder here (the pictures themselves, or a folder with them in “zones” for Path of Exile and “zones 2” for Path of Exile 2); Tools → Guide then shows the ones for the current zone. Nothing is downloaded.",
            F::LayoutDir,
            "No pictures",
        ))
        .child(theme::divider())
        .child(section_title("Stash", ""))
        .child(wide_field(s, "Quad tabs", "Names of your quad stash tabs, separated by commas, so highlights land on the right cell.", F::Quad, "Dump, Maps"))
        .child(field_row(s, "Highlight colour", "", F::Color, 110.0, "#ffb347"))
        .child(toggle("Draw the whole grid", "Useful to check that the highlight lines up with your stash.", d, |c| &mut c.stash.show_grid))
        .children(s.games[0].then(|| text("Once the stash tracker has read your stash, tab types, item sizes and the slots of currency-style tabs come from the game's own data and the list of quad tabs above is only a fallback.").font(theme::SMALL).color(pal().faint).wrap()))
        .child(field_row(s, "Shift the highlight right", "Pixels at a window height of 1080; negative moves it left. For when the frame sits beside the cell.", F::GridX, 80.0, "0"))
        .child(field_row(s, "Shift the highlight down", "Pixels at a window height of 1080; negative moves it up.", F::GridY, 80.0, "0"))
        .child(field_row(s, "Highlight grid size", "Percent of the measured stash grid, 50–200. Draw the whole grid to see the effect.", F::GridScale, 80.0, "100"))
        // Path of Exile 2 has no stash API: the tracker is Path of Exile's alone.
        .children(s.games[0].then(|| {
            col().w_full().gap(4.0)
                .child(text(if s.both_games() { "Stash tracker (Path of Exile)" } else { "Stash tracker" }).font(theme::BODY_STRONG).color(pal().text).pt(6.0))
                .child(field_row(s, "Read the stash every", "Minutes, while the game runs; 0 reads only when you press Refresh. At least 10.", F::StashAuto, 80.0, "0"))
                .child(wide_field(s, "Only these tabs", "Names of the tabs to read and value, separated by commas. Empty reads every tab. A reading of some tabs is never compared with a reading of others.", F::StashOnly, "Every tab"))
                .child(toggle("Include characters", "Also values what the league's characters wear and carry.", d, |c| &mut c.stash.characters))
        }))
        .child(theme::divider())
        .child(section_title("Merchant sales", if s.both_games() { "What sold through your merchant tabs, in both games. Needs a signed-in account (under General)." } else { "What sold through your merchant tabs. Needs a signed-in account (under General)." }))
        .child(field_row(s, "Check for sales every", "Minutes, while the game runs; 0 checks only when the Sales tab is opened. At least 15: the trade site allows few readings.", F::SalesPoll, 80.0, "15"))
        .child(toggle("Tell me when something sold", "Show a notice naming the item and the price.", d, |c| &mut c.sales.notify))
        .child(toggle("Play a sound when something sold", "", d, |c| &mut c.sales.sound))
        .child(field_row(s, "Add income up in", "Trade ID of a currency: divine, chaos, exalted. Leave empty for divine.", F::SalesCurrency, 110.0, "divine"))
        .child(field_row(s, "Day starts at UTC", "Hours east of UTC for the income-per-day chart, such as 2 or −5.5. Leave empty to use this computer's time zone.", F::SalesOffset, 80.0, "Local"))
        .child(theme::divider())
        .child(section_title("Builds", "The Build tab and the passive tree viewer."))
        .child(toggle("Passive icons on the tree", "Downloads the game's passive icons once (a few megabytes per tree version) into Sextant's cache and draws them on the tree. Without them, or while they load, passives are drawn as plain shapes.", d, |c| &mut c.builds.tree_art))
        .child(toggle("Path of Building in Inspect", "Runs your own Path of Building, without its window, to show what the inspected item would do to the active build's damage, life and defences. It takes a few seconds and about 400 MB the first time, and stops after 10 minutes unused. The folder is set on each game's page.", d, |c| &mut c.builds.pob_compare))
        .children(s.games[1].then(|| wide_field(s, "In-game build planner folder", if cfg!(windows) { "Path of Exile 2 reads .build files from Documents\\My Games\\Path of Exile 2\\BuildPlanner. Set it here if yours is elsewhere." } else { "Path of Exile 2 reads .build files from Documents/My Games/Path of Exile 2/BuildPlanner. Sextant looks for it in the usual Steam, Wine and Proton places; set it here if yours is elsewhere." }, F::PlannerDir, "Found automatically")))
        .child(theme::divider())
        .child(section_title("Map check", "Dangerous map and waystone modifiers are flagged on the Inspect tab and marked in the map search builder."))
        .child(toggle("Warn about dangerous map modifiers", "", d, |c| &mut c.map_check.enabled))
        .child(text("Your rules").font(theme::BODY_STRONG).color(pal().text).pt(6.0))
        .child(text("Text matches any modifier line that contains it, ignoring case and numbers; write /…/ for a regular expression. Severity is deadly, warning, good (a modifier you want) or info.").font(theme::SMALL).color(pal().faint).wrap())
        .child(list_editor(s, L::Rules))
        .child(text("Built-in warnings to hide").font(theme::BODY_STRONG).color(pal().text).pt(6.0))
        .child(text("By rule ID, as listed under Tools → Map check; a modifier line or a rule's label is turned into its ID. A build's map profile (Tools → Map check) can rate each rule for that build alone.").font(theme::SMALL).color(pal().faint).wrap())
        .child(list_editor(s, L::Ignore))
        .child(rule_errors(s))
        .child(theme::divider())
        .child(section_title("Search strings", "Stash and vendor search strings kept on the Tools tab, to copy or type into the game's search box."))
        .child(list_editor(s, L::Notes))
}

/// What is wrong with the map check rules in effect, one line each.
fn rule_errors(s: &SettingsState) -> El {
    let p = pal();
    let mut c = col().key("map-rule-errors").w_full().gap(3.0);
    if !s.map_rule_errors.is_empty() {
        c = c.child(text("These are left out of the map check until corrected:").font(theme::SMALL_STRONG).color(p.warn).wrap());
    }
    for (i, e) in s.map_rule_errors.iter().enumerate() {
        c = c.child(text(e.clone()).key(format!("map-rule-error-{i}")).font(theme::SMALL).color(p.warn).wrap().selectable(true));
    }
    c
}

fn mono_block(key: &str, content: &str) -> El {
    let p = pal();
    el().key(key.to_owned()).w_full().padding(10.0).well().child(
        text(content.to_owned()).font(theme::SMALL.mono()).color(p.muted).wrap().selectable(true),
    )
}

/// Overwrites a text field's contents before dropping them.
fn wipe(edit: &mut TextEdit) {
    let mut old = std::mem::replace(edit, TextEdit::new(""));
    let len = old.text.len();
    old.text.clear();
    old.text.extend(std::iter::repeat_n('\0', len));
}

/// Where "Open pathofexile.com" goes: the login page, which shows the account once logged in.
const LOGIN_URL: &str = "https://www.pathofexile.com/login";

fn plain_input(key: &'static str, edit: &TextEdit, placeholder: &'static str, secure: bool, access: fn(&mut SettingsState) -> &mut TextEdit) -> El {
    let p = pal();
    let field = text_input(edit, theme::BODY)
        .key(key)
        .label(placeholder)
        .single_line()
        .w_full()
        .color(p.text)
        .placeholder(placeholder, p.faint)
        .on_edit(edit_access(access))
        .on_submit(|s: &mut SettingsState, _| s.sign_in());
    let field = if secure { field.secure() } else { field };
    el().h(28.0).px(9.0).well().center_y().grow(1.0).shrink().min_w(0.0).child(field)
}

fn account(s: &SettingsState) -> El {
    let p = pal();
    let a = &s.account;
    let why = match s.games {
        [true, true] => "One pathofexile.com account covers both games. Needed for live searches, private leagues, merchant sales, the Path of Exile stash tracker, character imports and trade-site actions (travel and direct whispers); price checks and trade cards work signed out.",
        [true, false] => "Your pathofexile.com account. Needed for live searches, private leagues, the stash tracker, merchant sales, character imports and trade-site actions; price checks and trade cards work signed out.",
        _ => "Your pathofexile.com account. Needed for live searches, private leagues, merchant sales, character imports and trade-site actions; price checks and trade cards work signed out.",
    };
    let mut c = col().w_full().gap(8.0).child(section_title("Account", why));
    let (status, color) = if !a.ready {
        ("Opening the system keyring…".to_owned(), p.muted)
    } else if a.busy {
        ("Checking with pathofexile.com…".to_owned(), p.muted)
    } else if a.signed_in && a.expired {
        (format!("Session expired for {}", a.name), p.bad)
    } else if a.signed_in {
        (format!("Signed in as {}", a.name), p.good)
    } else {
        ("Signed out".to_owned(), p.muted)
    };
    let mut head = row().w_full().gap(10.0).center_y().child(text(status).font(theme::BODY_STRONG).color(color)).child(spacer());
    if a.signed_in {
        head = head.child(theme::button("Sign out", Btn::Normal).key("sign-out").on_press(|s: &mut SettingsState| {
            s.account.busy = true;
            s.bus.send(Cmd::SignOut);
        }));
    }
    c = c.child(head);
    let storage = if !a.ready {
        String::new()
    } else if a.persistent {
        format!("Your session is kept in the {}, encrypted with your login. It is never written to Sextant's files or logs.", crate::desktop::KEYRING_NAME)
    } else {
        format!("No system keyring is available ({}), so your session is held in memory only and you will be asked again after a restart. It is never written to disk.", a.reason)
    };
    if !storage.is_empty() {
        c = c.child(text(storage).font(theme::SMALL).color(if a.persistent { p.muted } else { p.warn }).wrap());
    }
    if a.expired {
        c = c.child(text("pathofexile.com no longer accepts your stored session, so signed-in features are paused. Log in on the website again, paste your new POESESSID below and press Replace.").font(theme::SMALL_STRONG).color(p.bad).wrap());
    }
    if !a.error.is_empty() {
        c = c.child(text(a.error.clone()).font(theme::SMALL_STRONG).color(p.bad).wrap());
    }
    c = c
        .child(theme::divider())
        .child(
            col().w_full().gap(4.0)
                .child(text("Account name").font(theme::BODY).color(p.text))
                .child(row().w_full().child(plain_input("acct-name", &s.acct_name, "Name#1234 (optional)", false, |s| &mut s.acct_name)))
                .child(text("Leave it empty and Sextant reads it from pathofexile.com.").font(theme::SMALL).color(p.faint).wrap()),
        )
        .child(
            col().w_full().gap(4.0)
                .child(text("POESESSID").font(theme::BODY).color(p.text))
                .child(row().w_full().gap(8.0).child(plain_input("acct-session", &s.acct_session, "32 characters", true, |s| &mut s.acct_session)).child(
                    theme::button(if a.signed_in { "Replace" } else { "Sign in" }, Btn::Primary).key("sign-in").on_press(|s: &mut SettingsState| s.sign_in()),
                ))
                .child(
                    row().w_full().gap(8.0)
                        .child(theme::button("Paste from clipboard", Btn::Normal).key("sign-in-paste").help("Finds the POESESSID in what you copied and signs in").on_press_tx(|_: &mut SettingsState, tx: &mut Tx| {
                            tx.read_clipboard(|s: &mut SettingsState, content: &rune::ClipboardContent, _: &mut Tx| s.sign_in_from_clipboard(content.text()));
                        }))
                        .child(theme::button("Open pathofexile.com", Btn::Normal).key("sign-in-site").help("Log in there first, then copy the cookie").on_press(|s: &mut SettingsState| s.bus.send(Cmd::OpenUrl(LOGIN_URL.into())))),
                ),
        )
        .child(section_title("Getting your POESESSID", "Log in at pathofexile.com in a private browser window, then:"));
    for (n, line) in [
        "Press F12 to open the developer tools.",
        "Chrome, Edge, Brave or Opera: open the Application tab, then Storage → Cookies → https://www.pathofexile.com. Firefox: open the Storage tab, then Cookies → https://www.pathofexile.com.",
        "Find the POESESSID row, double-click its Value and copy it (Ctrl+C).",
        "Come back here and press Paste from clipboard. Copying the whole row or a Cookie header works too: Sextant picks the value out.",
        "Close the private window without logging out: logging out on the website ends Sextant's session too.",
    ]
    .into_iter()
    .enumerate()
    {
        c = c.child(row().w_full().gap(8.0).child(text(format!("{}.", n + 1)).font(theme::SMALL).color(p.faint)).child(text(line).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink()));
    }
    c = c.child(theme::divider()).child(section_title("What this is, plainly", ""));
    for line in [
        "Grinding Gear Games offers proper sign-in (OAuth) only to registered applications, and it is not taking new ones. Like other community tools it therefore uses your website session cookie.",
        "Treat it like a password: anyone holding it can act as you on the website until it expires. Never paste it into chat or a screenshot.",
        "Sextant sends it only to https://www.pathofexile.com for the signed-in features you use, and never follows a redirect elsewhere with it.",
        "Sign out removes it from this computer. To invalidate it everywhere, log out on the website.",
    ] {
        c = c.child(row().w_full().gap(8.0).child(text("•").font(theme::SMALL).color(p.faint)).child(text(line).font(theme::SMALL).color(p.muted).wrap().grow(1.0).shrink()));
    }
    c
}

/// One row per subsystem: what works, what does not, and what to do about it.
fn health(s: &SettingsState) -> El {
    use crate::status::Level;
    let p = pal();
    let mut c = col().w_full().gap(6.0);
    if s.health.is_empty() {
        return c.child(text("Nothing reported yet.").font(theme::SMALL).color(p.faint));
    }
    for e in &s.health {
        let (color, word) = match e.level {
            Level::Ok => (p.good, "Working"),
            Level::Warn => (p.warn, "Limited"),
            Level::Error => (p.bad, "Not working"),
        };
        let mut body = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
            row().w_full().gap(8.0).center_y()
                .child(text(e.label.clone()).font(theme::BODY_STRONG).color(p.text))
                .child(text(word).font(theme::SMALL_STRONG).color(color)),
        );
        body = body.child(text(e.text.clone()).font(theme::SMALL).color(p.muted).wrap().selectable(true));
        if !e.remedy.is_empty() {
            body = body.child(text(e.remedy.clone()).font(theme::SMALL).color(if e.level == Level::Ok { p.faint } else { p.text }).wrap().selectable(true));
        }
        c = c.child(
            row().key(format!("health-{}", e.key)).w_full().gap(10.0).padding(8.0).well()
                .child(el().size(8.0, 8.0).radius(4.0).mt(5.0).fill(color))
                .child(body),
        );
    }
    c
}

/// Keybind lines to paste into the compositor's own configuration, for compositors where that is
/// the dependable way (or the only way) to get a global hotkey, plus what is missing right now.
fn bind_help(cfg: &Config) -> String {
    use sextant_platform::env::Compositor;
    use sextant_platform::keybinds::{self, BindRequest};
    let shortcuts: Vec<(String, sextant_platform::Chord)> = cfg.bound_actions().into_iter().filter_map(|(a, c)| Some((a.id(), sextant_platform::Chord::parse(&c).ok()?))).collect();
    if shortcuts.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = shortcuts.iter().map(|(id, _)| id.clone()).collect();
    let request = BindRequest { app_id: crate::config::APP_ID.to_owned(), shortcuts, cli: "sextant".to_owned() };
    match sextant_platform::env::detect_compositor() {
        Compositor::Hyprland => {
            let registered = keybinds::hyprland_global_shortcuts().ok();
            let mut out = String::new();
            match keybinds::hyprland_missing_binds(crate::config::APP_ID, &ids) {
                Ok(missing) if missing.is_empty() => out.push_str("# Every hotkey has its `global` bind in Hyprland.\n"),
                Ok(missing) => out.push_str(&format!("# Hyprland has no bind yet for: {}\n# Add these lines to hyprland.conf (the portal only registers the names):\n", missing.join(", "))),
                Err(e) => out.push_str(&format!("# Could not ask Hyprland which binds exist ({e}).\n# These lines belong in hyprland.conf:\n")),
            }
            out.push_str(&keybinds::hyprland_snippet(&request, registered.as_deref()));
            out
        }
        Compositor::Sway => format!("# sway has no GlobalShortcuts portal. Without access to the input devices, add to its config:\n{}", keybinds::sway_snippet(&request)),
        Compositor::Niri => format!("# niri: add to the binds block of config.kdl if the portal does not deliver hotkeys:\n{}", keybinds::niri_snippet(&request)),
        _ => String::new(),
    }
}

/// Whether the keyboard and mouse devices can be read, as one sentence.
fn input_access_line() -> String {
    use sextant_platform::hotkeys::InputAccess;
    match sextant_platform::hotkeys::input_access() {
        InputAccess::Granted { readable, denied: 0 } => format!("Input devices: {readable} readable. Ctrl+wheel stash scrolling and device hotkeys work."),
        InputAccess::Granted { readable, denied } => format!("Input devices: {readable} readable, {denied} refused. Some hotkeys or Ctrl+wheel scrolling may not work."),
        InputAccess::Denied { remedy } => format!("Input devices cannot be read, so Ctrl+wheel stash scrolling and device hotkeys are off. {remedy}"),
        InputAccess::NoDevices => crate::desktop::NO_DEVICES.to_owned(),
    }
}

/// Menu entry and autostart, as two switches that act at once (they are files, not settings).
fn desktop_integration(s: &SettingsState) -> El {
    let p = pal();
    let switch = |label: &'static str, hint: &'static str, on: bool, key: &'static str, act: fn(&mut SettingsState)| {
        let knob = el().size(14.0, 14.0).radius(7.0).fill(if on { p.on_accent } else { p.muted });
        let track = row().size(34.0, 20.0).radius(10.0).px(3.0).center_y().fill(if on { p.accent } else { p.raised }).border(1.0, if on { p.accent } else { p.border_strong });
        let track = if on { track.justify_end() } else { track };
        line().key(key).cursor(rune::Cursor::Pointer).role("switch").label(label).checked(on).focusable(true).on_press(act).child(label_col(label, hint)).child(track.child(knob))
    };
    col().w_full().gap(4.0)
        .child(switch(crate::desktop::MENU_SWITCH.0, crate::desktop::MENU_SWITCH.1, s.installed.0, "install-menu", |s| {
            let result = if s.installed.0 { crate::install::remove_menu_entry().map(|()| crate::desktop::MENU_REMOVED.to_owned()) } else { crate::install::install_menu_entry().map(|p| format!("Added {}", p.display())) };
            s.installed.0 = crate::install::menu_entry_installed();
            s.status = Some(match result {
                Ok(text) => (text, true),
                Err(e) => (e, false),
            });
        }))
        .child(switch(crate::desktop::AUTOSTART_SWITCH.0, crate::desktop::AUTOSTART_SWITCH.1, s.installed.1, "install-autostart", |s| {
            let result = crate::install::set_autostart(!s.installed.1);
            s.installed.1 = crate::install::autostart_enabled();
            s.status = Some(match result {
                Ok(p) if s.installed.1 => (format!("Added {}", p.display()), true),
                Ok(_) => (crate::desktop::AUTOSTART_REMOVED.to_owned(), true),
                Err(e) => (e, false),
            });
        }))
}

fn system(s: &SettingsState) -> El {
    let mut c = col().w_full().gap(8.0);
    if s.first_run {
        c = c.child(
            col().w_full().gap(4.0).padding(12.0).radius(theme::R).fill(pal().accent_dim).border(1.0, pal().accent)
                .child(text("Sextant is running").font(theme::TITLE).color(pal().text))
                .child(text("Sextant runs in the tray and draws overlays over the game. Below is what works on this desktop and what needs setting up. Pick your league on the game's page, then hover over an item in game and press the price check hotkey (under Hotkeys).").font(theme::SMALL).color(pal().muted).wrap()),
        );
    }
    c = c
        .child(section_title("Desktop", ""))
        .child(desktop_integration(s));
    let mut c = c
        .child(section_title("Status", "Each part of Sextant and whether it is working right now. Problems are listed first."))
        .child(health(s))
        .child(section_title("This system", crate::desktop::THIS_SYSTEM_HELP))
        .child(mono_block("doctor", if s.doctor.is_empty() { "Collecting…" } else { &s.doctor }))
        .child(text(input_access_line()).font(theme::SMALL).color(pal().muted).wrap())
        .child(section_title("Game window", "Sextant recognises the game by its window class and title. Add a rule only if it does not notice your game (a renamed launcher, a streaming client)."))
        .child(list_editor(s, L::Windows));
    if !s.binds.is_empty() {
        c = c.child(section_title("Compositor keybinds", "Lines for your compositor's own configuration. Select and copy.")).child(mono_block("binds", &s.binds));
    }
    if !s.umbriel.is_empty() {
        c = c
            .child(section_title("Umbriel", "Optional additions to your Umbriel configuration: shortcut overrides, layer rules and fallback keybinds."))
            .child(row().child(theme::button("Copy to clipboard", Btn::Normal).key("copy-umbriel").on_press_tx(|s: &mut SettingsState, tx: &mut Tx| {
                tx.copy(s.umbriel.clone());
                s.status = Some(("Copied".into(), true));
            })))
            .child(mono_block("umbriel", &s.umbriel));
    }
    c.child(section_title("Files", ""))
        .child(mono_block("paths", &format!("config   {}\ncache    {}\nstate    {}
log      {}", Config::path().display(), Config::cache_dir().display(), Config::state_dir().display(), crate::status::log_path().display())))
}

pub fn view(s: &SettingsState, cx: &mut Cx<SettingsState>) -> El {
    theme::apply_motion(cx);
    theme::with_skin(theme::Skin::Neutral, || view_in(s, cx))
}

fn view_in(s: &SettingsState, _: &mut Cx<SettingsState>) -> El {
    let p = pal();
    let mut nav = col().w(150.0).h_full().padding(10.0).gap(2.0).fill(p.surface).border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .child(text("Sextant").font(theme::TITLE).color(p.accent).px(8.0).pb(10.0).pt(4.0));
    // Only the games shown have a page; the rest is shared.
    let games: Vec<(Section, &str)> = GAMES.iter().enumerate().filter(|(i, _)| s.games[*i]).map(|(_, e)| *e).collect();
    let shown_games = games.len();
    let entries = games.into_iter().map(|e| (e, true)).chain(SECTIONS.iter().map(|e| (*e, false)));
    for (n, ((section, label), is_game)) in entries.enumerate() {
        let on = s.section == section;
        if n == 0 && shown_games > 0 {
            nav = nav.child(theme::caption(if shown_games > 1 { "Games" } else { "Game" }).px(8.0).pb(2.0));
        } else if n == shown_games {
            nav = nav.child(theme::caption(if shown_games > 1 { "Both games" } else { "Settings" }).px(8.0).pt(12.0).pb(2.0));
        }
        let dot = is_game.then(|| el().size(7.0, 7.0).radius(3.5).fill(theme::game_color(section == Section::Game2)));
        nav = nav.child(
            row().key(format!("nav-{label}"))
                .w_full()
                .h(28.0)
                .px(8.0)
                .gap(7.0)
                .center_y()
                .segment(on)
                .cursor(rune::Cursor::Pointer)
                .role("tab")
                .label(label)
                .checked(on)
                .on_press(move |s: &mut SettingsState| s.section = section)
                .children(dot)
                .child(theme::segment_text(label, on))
                .children((section == Section::System).then(|| s.health.iter().map(|e| e.level).max()).flatten().filter(|l| *l != crate::status::Level::Ok).map(|l| {
                    el().size(7.0, 7.0).radius(3.5).fill(if l == crate::status::Level::Error { p.bad } else { p.warn })
                })),
        );
    }
    let body = match s.section {
        Section::Game1 => game_page(s, false),
        Section::Game2 => game_page(s, true),
        Section::General => general(s),
        Section::Hotkeys => hotkeys(s),
        Section::Price => price(s),
        Section::Trade => trade(s),
        Section::Widgets => widgets(s),
        Section::System => system(s),
    };
    let mut footer = row().w_full().h(48.0).px(16.0).gap(10.0).center_y().border_sides([1.0, 0.0, 0.0, 0.0], p.border);
    if let Some((msg, ok)) = &s.status {
        footer = footer.child(text(msg.clone()).font(theme::SMALL_STRONG).color(if *ok { p.good } else { p.bad }).shrink().truncate().key("settings-status"));
    } else if let Some(why) = s.restart_reason() {
        footer = footer.child(text(why).key("settings-restart-hint").font(theme::SMALL).color(p.warn));
    }
    footer = footer.child(spacer().key("settings-footer-gap"));
    if s.needs_restart() {
        footer = footer.child(theme::button("Restart Sextant", Btn::Normal).key("restart").on_press(|s: &mut SettingsState| {
            if let Some(app) = &s.app {
                app.relaunch();
            }
        }));
    }
    footer = footer
        .child(theme::button("Revert", Btn::Ghost).key("revert").on_press(|s: &mut SettingsState| {
            s.draft = s.cfg.clone();
            s.recording = None;
            s.rebuild();
            s.status = None;
        }))
        .child(theme::button("Save", Btn::Primary).key("save").on_press(|s: &mut SettingsState| s.save()));
    row().w_full().h_full().fill(p.bg).child(nav).child(
        col().grow(1.0).shrink().min_w(0.0).h_full()
            .child(col().key("settings-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(col().key(format!("settings-page-{:?}", s.section)).w_full().padding(18.0).gap(4.0).child(body)))
            .child(footer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_roundtrips_through_text() {
        let cfg = Config::default();
        let mut out = cfg.clone();
        for f in FIELDS {
            write(&mut out, *f, &read(&cfg, *f)).unwrap();
        }
        out.sanitize();
        assert_eq!(out, cfg);
    }

    #[test]
    fn recorded_keys_become_chords_the_parser_accepts() {
        use rune::{Key, KeyEvent};
        let ev = |key: Key, ctrl: bool, alt: bool, shift: bool| {
            let mut e = KeyEvent::from(key);
            e.mods.ctrl = ctrl;
            e.mods.cmd = ctrl;
            e.mods.alt = alt;
            e.mods.shift = shift;
            e
        };
        let cases = [
            (ev(Key::Text("d".into()), false, true, false), None, "alt+d"),
            (ev(Key::Command('f'), true, false, true), None, "ctrl+shift+f"),
            (ev(Key::Function(5), false, false, false), None, "f5"),
            (ev(Key::Text("!".into()), false, false, true), Some('1'), "shift+1"),
            (ev(Key::Text(" ".into()), true, false, false), Some(' '), "ctrl+space"),
            (ev(Key::PageUp, false, true, false), None, "alt+pageup"),
        ];
        for (event, base, want) in cases {
            let got = chord_text(&event, base).unwrap();
            assert_eq!(got, want);
            assert!(sextant_platform::Chord::parse(&got).is_ok(), "{got}");
        }
        assert_eq!(chord_text(&KeyEvent::from(Key::Modifier { modifier: rune::Modifier::ShiftLeft, pressed: true }), None), None);
    }

    #[test]
    fn lists_round_trip_and_validate() {
        let mut cfg = Config { commands: vec![crate::config::ChatCommand { id: "hideout".into(), label: "Hideout".into(), text: "/hideout".into(), send: true, game: None }], ..Config::default() };
        cfg.hotkeys.bindings.insert("command:hideout".into(), "f5".into());
        cfg.hotkeys.bindings.insert("command:gone".into(), "f6".into());
        cfg.map_check.rules = vec![crate::config::MapRule { pattern: "reflect".into(), severity: "deadly".into(), note: "rip".into() }];
        let mut out = cfg.clone();
        for l in LISTS {
            write_list(&mut out, *l, &read_list(&cfg, *l)).unwrap();
        }
        assert_eq!(out.commands, cfg.commands);
        assert_eq!(out.map_check.rules, cfg.map_check.rules);
        assert_eq!(out.trade.quick_replies, cfg.trade.quick_replies);
        assert_eq!(out.notes, cfg.notes);
        assert!(out.hotkeys.bindings.contains_key("command:hideout"));
        assert!(!out.hotkeys.bindings.contains_key("command:gone"), "a hotkey for a command that no longer exists is dropped");

        // A new command gets an id from its label; a second with the same label a distinct one.
        let rows = vec![list_row("", &["Leave Party!", "/leave", "2"], true), list_row("", &["Leave party", "/kick {char}", ""], false), list_row("", &["", "", ""], true)];
        write_list(&mut out, L::Commands, &rows).unwrap();
        assert_eq!(out.commands.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["leave-party", "leave-party-2"]);
        assert_eq!(out.commands[0].game.as_deref(), Some("poe2"));
        assert!(!out.commands[1].send);

        assert!(write_list(&mut out, L::Commands, &[list_row("", &["x", "/x", "poe3"], true)]).is_err());
        assert!(write_list(&mut out, L::Rules, &[list_row("", &["reflect", "scary", ""], false)]).is_err());
        write_list(&mut out, L::Rules, &[list_row("", &["/no .*regen/", "", ""], false)]).unwrap();
        assert_eq!(out.map_check.rules[0].severity, "warning");
        // A broken regular expression is refused with the reason; the same text without the
        // slashes is plain text and fine. `good` is a severity of its own.
        let e = write_list(&mut out, L::Rules, &[list_row("", &["/(unclosed/", "deadly", ""], false)]).unwrap_err();
        assert!(e.contains("/(unclosed/"), "{e}");
        write_list(&mut out, L::Rules, &[list_row("", &["(unclosed", "good", "want"], false)]).unwrap();
        assert_eq!(out.map_check.rules[0].severity, "good");
    }

    #[test]
    fn stash_and_sales_timers_respect_the_sites_limits() {
        let mut cfg = Config::default();
        assert!(write(&mut cfg, F::StashAuto, "5").is_err());
        write(&mut cfg, F::StashAuto, "30").unwrap();
        assert_eq!(cfg.stash.auto_refresh_minutes, 30);
        write(&mut cfg, F::StashAuto, "").unwrap();
        assert_eq!(cfg.stash.auto_refresh_minutes, 0);
        assert!(write(&mut cfg, F::SalesPoll, "1").is_err());
        write(&mut cfg, F::SalesPoll, "0").unwrap();
        assert_eq!(cfg.sales.poll_minutes, 0);
        write(&mut cfg, F::StashOnly, " Dump , Sell,, ").unwrap();
        assert_eq!(cfg.stash.only_tabs, ["Dump", "Sell"]);
        write(&mut cfg, F::SalesOffset, "-5.5").unwrap();
        assert_eq!(cfg.sales.utc_offset_minutes, Some(-330));
        assert_eq!(read(&cfg, F::SalesOffset), "-5.5");
        write(&mut cfg, F::SalesOffset, "").unwrap();
        assert_eq!(cfg.sales.utc_offset_minutes, None);
        assert!(write(&mut cfg, F::SalesOffset, "30").is_err());
        assert!(write(&mut cfg, F::GridScale, "10").is_err());
        write(&mut cfg, F::GridScale, "104%").unwrap();
        // Percent fields take the sign; a finer opacity set by hand survives an unrelated Save.
        write(&mut cfg, F::MinRoll, "85%").unwrap();
        assert_eq!(cfg.price_check.min_roll_percent, 85);
        cfg.general.opacity = 0.955;
        let shown = read(&cfg, F::Opacity);
        write(&mut cfg, F::Opacity, &shown).unwrap();
        assert!((cfg.general.opacity - 0.955).abs() < 1e-6);
        write(&mut cfg, F::Opacity, "80 %").unwrap();
        assert!((cfg.general.opacity - 0.8).abs() < 1e-6);
        // A path typed the way a shell takes it.
        if let Some(home) = crate::os::home_dir() {
            write(&mut cfg, F::Log1, "~/Games/poe/logs/Client.txt").unwrap();
            assert_eq!(cfg.general.poe1_log, Some(home.join("Games/poe/logs/Client.txt")));
        }
        write(&mut cfg, F::GridX, "-3.5").unwrap();
        assert_eq!((cfg.stash.grid_scale_percent, cfg.stash.grid_offset_x), (104.0, -3.5));
        // Everything written reads back as typed and survives the file.
        let back: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.stash, cfg.stash);
        assert_eq!(back.sales, cfg.sales);
    }

    #[test]
    fn bad_numbers_are_reported() {
        let mut cfg = Config::default();
        assert!(write(&mut cfg, F::MinRoll, "ninety").is_err());
        assert!(write(&mut cfg, F::Color, "orange").is_err());
        // An empty league is allowed: the engine then looks up the current challenge league.
        assert!(write(&mut cfg, F::League1, "  ").is_ok() && cfg.leagues.poe1.is_empty());
        assert!(write(&mut cfg, F::BroadRoll, "lots").is_err());
    }

    #[test]
    fn saving_other_settings_keeps_the_league_following_the_current_one() {
        let mut cfg = Config::default();
        cfg.leagues.set(0, "Covens".into(), true);
        assert!(write(&mut cfg, F::League1, "Covens").is_ok() && cfg.leagues.is_auto(0));
        assert!(write(&mut cfg, F::League1, " Covens ").is_ok() && cfg.leagues.is_auto(0));
        // A league typed by hand is the user's choice.
        assert!(write(&mut cfg, F::League1, "Standard").is_ok() && !cfg.leagues.is_auto(0) && cfg.leagues.poe1 == "Standard");
        let mut s = SettingsState::new(Bus::dead(), Config { leagues: crate::config::Leagues { poe2: "Runes of Aldur".into(), auto_poe2: true, ..Config::default().leagues }, ..Config::default() });
        s.save();
        assert!(!matches!(&s.status, Some((_, false))), "{:?}", s.status);
        assert!(s.cfg.leagues.is_auto(1) && s.cfg.leagues.poe2 == "Runes of Aldur");
    }

    #[test]
    fn the_engine_changing_the_config_keeps_what_is_being_edited() {
        let mut s = SettingsState::new(Bus::dead(), Config::default());
        // Not saved yet: a typed number, a toggle and a hotkey.
        s.field_mut(F::Opacity).replace_text("50".to_string());
        s.draft.price_check.restore_clipboard = !s.cfg.price_check.restore_clipboard;
        let chord = "ctrl+shift+f9".to_string();
        s.hotkeys[0].2.replace_text(chord.clone());
        // Meanwhile the engine ignores a player and signs in under a new name.
        let mut engine = s.cfg.clone();
        engine.trade.ignored.push("Spammer".into());
        engine.general.proxy = Some("http://proxy:8080".into());
        let toggled = s.draft.price_check.restore_clipboard;
        s.set_config(engine);
        assert_eq!(s.field(F::Opacity).text, "50");
        assert_eq!(s.draft.price_check.restore_clipboard, toggled);
        assert_eq!(s.hotkeys[0].2.text, chord);
        // What the engine changed shows, in the draft and in the fields that were not touched.
        assert_eq!(s.draft.trade.ignored, ["Spammer"]);
        assert_eq!(s.field(F::Proxy).text, "http://proxy:8080");
        // A Save after it keeps both.
        s.save();
        assert!(!matches!(&s.status, Some((_, false))), "{:?}", s.status);
        assert_eq!((s.cfg.trade.ignored.len(), s.cfg.general.proxy.as_deref(), s.cfg.price_check.restore_clipboard), (1, Some("http://proxy:8080"), toggled));
        assert!((s.cfg.general.opacity - 0.5).abs() < 1e-6);
    }

    #[test]
    fn save_rejects_duplicate_chords() {
        let mut s = SettingsState::new(Bus::dead(), Config::default());
        let chord = s.hotkeys[0].2.text.clone();
        s.hotkeys[1].2.replace_text(chord);
        s.save();
        assert!(matches!(&s.status, Some((_, false))));

        // Spelled another way, it is still the same key.
        let mut s = SettingsState::new(Bus::dead(), Config::default());
        s.hotkeys[0].2.replace_text("ctrl+alt+x".to_owned());
        s.hotkeys[1].2.replace_text("Alt + Control + X".to_owned());
        s.save();
        assert!(matches!(&s.status, Some((t, false)) if t.contains("bound to both")), "{:?}", s.status);
        // One spelling alone saves, written the way the rest of Sextant writes it.
        s.hotkeys[1].2.replace_text(String::new());
        s.save();
        assert!(!matches!(&s.status, Some((_, false))), "{:?}", s.status);
        assert_eq!(s.cfg.hotkeys.bindings.get(&s.hotkeys[0].0).map(String::as_str), Some("ctrl+alt+x"));
    }

    /// Settings whose bus can be read back, and the receiving end.
    fn listening() -> (SettingsState, std::sync::mpsc::Receiver<crate::bus::Msg>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (SettingsState::new(Bus(tx), Config::default()), rx)
    }

    fn sign_ins(rx: &std::sync::mpsc::Receiver<crate::bus::Msg>) -> Vec<(String, String)> {
        rx.try_iter()
            .filter_map(|m| match m {
                crate::bus::Msg::Cmd(Cmd::SignIn { account, session }) => Some((account, session.map(|s| s.expose().to_owned()).unwrap_or_default())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn signing_in_picks_the_session_out_of_what_was_pasted_and_needs_no_name() {
        let v = "00112233445566778899aabbccddeeff";
        let (mut s, rx) = listening();
        s.acct_session = TextEdit::new(format!("Cookie: a=b; POESESSID={v}; c=d"));
        s.sign_in();
        assert_eq!(sign_ins(&rx), vec![(String::new(), v.to_owned())]);
        assert!(s.acct_session.text.is_empty() && s.account.error.is_empty());

        s.acct_session = TextEdit::new("not a session");
        s.sign_in();
        assert!(sign_ins(&rx).is_empty());
        assert!(s.account.error.contains("No POESESSID") && !s.account.error.contains("not a session"), "{}", s.account.error);
        assert!(s.acct_session.text.is_empty(), "a rejected entry is wiped too");
    }

    #[test]
    fn signing_in_from_the_clipboard_sends_only_the_value() {
        let v = "00112233445566778899aabbccddeeff";
        let (mut s, rx) = listening();
        s.acct_name = TextEdit::new(" Exile#1234 ");
        s.sign_in_from_clipboard(&format!("POESESSID\t{v}\t.pathofexile.com\t/"));
        assert_eq!(sign_ins(&rx), vec![("Exile#1234".to_owned(), v.to_owned())]);
        assert!(s.acct_session.text.is_empty());

        s.sign_in_from_clipboard("my grocery list");
        assert!(sign_ins(&rx).is_empty());
        assert!(s.account.error.contains("clipboard") && !s.account.error.contains("grocery"), "{}", s.account.error);
    }

    #[test]
    fn a_changed_proxy_asks_for_a_restart() {
        let mut s = SettingsState::new(Bus::dead(), Config::default());
        assert_eq!(s.restart_reason(), None);
        // Blank is the same as no proxy: nothing to restart for.
        s.cfg.general.proxy = Some("  ".into());
        assert_eq!(s.restart_reason(), None);
        s.cfg.general.proxy = Some("socks5://127.0.0.1:9050".into());
        assert_eq!(s.restart_reason(), Some("Proxy changes apply after a restart"));
        s.cfg.hotkeys.stash_scroll = !s.cfg.hotkeys.stash_scroll;
        assert_eq!(s.restart_reason(), Some("Hotkey and proxy changes apply after a restart"));
    }
}
