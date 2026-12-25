//! The engine: one thread that owns every piece of logic. Hotkeys, the UI, log tailers, the focus
//! watcher and background jobs all post [`Msg`]s; the engine answers by updating overlay state.

mod build;
mod compare;
pub mod craft;
pub mod craft_poe1;
mod reference;
mod sales;
mod tree;
pub use build::build_view;
pub use guide::{BANDIT_IDS, BANDIT_LABELS, bandit_index};
pub use tree::tree_view;
mod extra;
#[cfg(test)]
mod scaling_bench;
mod stash;
mod tools;
pub mod listing;
mod guide;
pub mod guide_edit;
mod forward;
mod keep;
pub mod mcp_review;
pub mod mcp_tools;
mod live;
mod locale;
pub mod logwatch;
mod price;
mod session;
pub mod share;
mod trade;
pub mod translate;
pub mod usage;
mod value;

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

use rune::{Align, OverlayPlacement, ScreenEdge};
use sextant_core::{Game, GameData, ParsedItem, parse_item};
use sextant_log::{CampaignProgress, LogTime, SessionTracker, TradeTracker};
use sextant_net::{ClientConfig, DataCache, LoadedData, NinjaClient, PoePricesClient, PriceIndex, TradeClient};
use sextant_platform::clicks::ClickWatcher;
use sextant_platform::{BackendState, Binding, Chord, Clipboard, FocusStatus, FocusTracker, GameMatcher, HotkeyEvent, HotkeyListener, KeySender, Modifiers, ResilientSender, ShortcutWatchdog, TrackerEvent, WheelDirection, WindowInfo};

use crate::action::Action;
use crate::bus::{Bus, Cmd, Msg};
use crate::config::{Config, GameChoice, HotkeyBackend};
use crate::ui::model::Tone;
use crate::ui::panel::PANEL_WIDTH;
use crate::ui::shell::Ui;

pub use forward::valid_webhook;
pub use price::{Done, spawn};
pub use trade::history_path;

/// Price indexes are refreshed this often while the app runs.
const PRICE_REFRESH: Duration = sextant_net::DEFAULT_PRICE_MAX_AGE;
/// How often a league found automatically is looked up again while running: leagues start and
/// end while Sextant is open.
const LEAGUE_RECHECK: Duration = Duration::from_secs(20 * 60);
/// The trade site's stat and item tables are downloaded again once they are this old…
const DATA_REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
/// …or this old, when an item has a modifier they do not list or the league changed: a new
/// league's modifiers are added to the site over its first hours.
const DATA_REFRESH_WANTED: Duration = Duration::from_secs(30 * 60);
/// Time the computer slept that is worth making up for, see [`slept`].
const SLEPT: Duration = Duration::from_secs(30);
/// The inventory panel's width as a fraction of the game window's height (both games).
const INVENTORY_ASPECT: f32 = 0.6155;

fn core_game(g: sextant_platform::Game) -> Game {
    match g {
        sextant_platform::Game::Poe1 => Game::Poe1,
        sextant_platform::Game::Poe2 => Game::Poe2,
    }
}

/// What to tell someone looking at `item` when the trade site's lists are replaced: that they
/// name more modifiers than before, or that the item reads differently now, as one does that was
/// checked with the lists of an earlier league.
fn lists_changed(before: &GameData, after: &GameData, item: &ParsedItem) -> Option<String> {
    let grown = after.stats.len().saturating_sub(before.stats.len());
    if grown > 0 && item.modifiers.iter().any(|m| m.stat.is_none()) {
        return Some(if grown == 1 {
            "The trade site lists 1 new modifier; check the item again to search it.".to_owned()
        } else {
            format!("The trade site lists {grown} new modifiers; check the item again to search them.")
        });
    }
    let read = |data| parse_item(&item.raw, item.game, data).ok();
    (read(before) != read(after)).then(|| "The trade site's lists have changed; check the item again to search it with the new ones.".to_owned())
}

/// Whether the trade site's lists are worth fetching again for something they do not name.
/// While they are being loaded they are not: what is on its way may name it, and the asking
/// must not count as done.
fn data_wanted(loading: bool, unrefreshed: bool, age: Option<Duration>) -> bool {
    !loading && (unrefreshed || age.is_none_or(|t| t > DATA_REFRESH_WANTED))
}

/// How long the computer slept between two moments, each read from the wall clock and from the
/// clock the timers run on: on Linux that one stands still meanwhile.
fn slept(before: (SystemTime, Instant), after: (SystemTime, Instant)) -> Duration {
    after.0.duration_since(before.0).unwrap_or_default().saturating_sub(after.1.saturating_duration_since(before.1))
}

/// Everything kept per game.
pub struct GameCtx {
    pub game: Game,
    pub client: Arc<TradeClient>,
    pub data: Option<Arc<GameData>>,
    data_loading: bool,
    /// When `data` was last loaded or tried to be.
    data_at: Option<Instant>,
    /// What is loaded may be a day-old copy from disk: nothing asked for a newer one yet.
    data_unrefreshed: bool,
    pub prices: Option<Arc<PriceIndex>>,
    prices_loading: bool,
    prices_at: Option<Instant>,
    /// Until when a failed load is not repeated.
    prices_hold: price::PriceHold,
    pub tracker: TradeTracker,
    /// The trade finished last, while its card stays for the goodbye.
    parting: Option<trade::Parting>,
    pub session: SessionTracker,
    pub campaign: CampaignProgress,
    pub level: sextant_log::progress::LevelTracker,
    /// Timestamp of the newest log line, the "now" of log time.
    pub last_log: Option<LogTime>,
    /// Wall-clock moment that line arrived.
    pub last_log_at: Option<Instant>,
    /// Campaign act splits.
    pub splits: sextant_log::Splits,
    /// The game's Client.txt: its tailer, and what Sextant itself notes from it.
    pub log: logwatch::LogState,
}

/// One game's searches while the other game is active.
#[derive(Default)]
struct Parked {
    check: Option<price::Check>,
    market: Option<price::Results>,
    market_last: Option<(String, price::Body)>,
    trends_query: crate::ui::model::TrendsQuery,
    retry: [Option<Instant>; 2],
    pending: [Option<price::Pending>; 2],
}

/// How soon the same line typed again counts as a duplicate delivery (see [`Engine::paste`]).
const REPEAT_TYPING_WINDOW: Duration = Duration::from_millis(1500);

/// How much longer than usual a paste waits for the game to read it (see [`PasteReads`]).
const LATE_PASTE_READ: Duration = Duration::from_millis(600);

/// Whether the game's reads of a paste are seen, learnt from the pastes so far.
///
/// The game reads the clipboard when it handles Ctrl+V. If it hitches and reads after Sextant
/// has put the player's own clipboard back, it pastes that instead, and with Enter sends it to
/// chat. Where the clipboard tells of reads (Linux), a paste is not undone until the read has
/// been seen, up to [`LATE_PASTE_READ`] past the usual wait. If several pastes in a row see no
/// read at all, this game or desktop reads some other way (ahead of time, say), and waiting
/// would only slow every paste down.
#[derive(Debug, Default)]
struct PasteReads {
    seen: bool,
    missed: u8,
}

impl PasteReads {
    /// Pastes in a row without a read, before reads are taken as not reported.
    const GIVE_UP: u8 = 3;

    /// Whether to wait for the game to read the next paste.
    fn wait(&self) -> bool {
        self.seen || self.missed < Self::GIVE_UP
    }

    fn record(&mut self, read: bool) {
        if read {
            self.seen = true;
        } else {
            self.missed = self.missed.saturating_add(1);
        }
    }
}

/// The player's clipboard, while an item copied from the game is in its place.
struct CopiedOver {
    was: sextant_platform::clipboard::Remembered,
    /// A copy may still be on its way.
    late: bool,
}

/// Prefix of the ids of bindings that only shadow a portal shortcut.
const SHADOW: &str = "shadow:";

const ASSUMED_REMEDY: &str = "Sextant cannot see which window has focus here, so it will not type into anything while “Only react while the game is focused” is on. Turn that setting off to use hotkeys anyway (they then act in whatever window is focused).";

/// How soon after the panel shows a click in the game still belongs to what opened it: the
/// press of a mouse-button hotkey can be reported a moment after the hotkey itself.
const CLICK_GRACE: Duration = Duration::from_millis(100);

/// Whether a click at `at` was made away from the panel shown at `shown`, rather than before
/// it showed (a click queued while a price check ran, or the press of the hotkey that opened it).
fn clicked_away(at: Instant, shown: Option<Instant>) -> bool {
    shown.is_some_and(|shown| at > shown + CLICK_GRACE)
}

/// Whether a focus change took the game's focus away: what was opened over the game closes
/// then. A change between two other windows closes nothing.
fn lost_game_focus(before: bool, after: bool) -> bool {
    before && !after
}

/// One line of the status list from a platform backend's own account of itself.
fn report_state(key: &str, label: &str, backend: &str, state: &BackendState) {
    let text = |reason: &str| if backend.is_empty() { reason.to_owned() } else { format!("{backend}: {reason}") };
    match state {
        BackendState::Working => crate::status::ok(key, label, if backend.is_empty() { "Working.".to_owned() } else { format!("Working ({backend}).") }),
        BackendState::Degraded { reason, remedy } => crate::status::warn(key, label, text(reason), remedy.clone().unwrap_or_default()),
        BackendState::Unavailable { reason, remedy } => crate::status::error(key, label, text(reason), remedy.clone()),
    }
}

/// The status entry for clicks closing the panel.
const CLICKS_KEY: &str = "clicks";
const CLICKS_LABEL: &str = "Click to close the panel";

fn report_focus(status: &FocusStatus) {
    if status.assumed {
        crate::status::warn("focus", "Game window tracking", format!("{}: {}", status.backend.name(), status.detail), ASSUMED_REMEDY);
    } else {
        report_state("focus", "Game window tracking", status.backend.name(), &status.state);
    }
}

pub struct Engine {
    rx: Receiver<Msg>,
    pub bus: Bus,
    pub ui: Ui,
    pub cfg: Config,
    keys: ResilientSender,
    /// The user's own rules for recognising the game window, ahead of the built-in ones.
    matcher: GameMatcher,
    /// Present while portal hotkeys are shadowed by the input devices: it tells a portal that
    /// registers hotkeys and never delivers them from one that works.
    watchdog: Option<ShortcutWatchdog>,
    clipboard: Option<Clipboard>,
    /// Presses in the game, which close the panel (see [`Engine::on_game_click`]), and whether
    /// it reports them now.
    clicks: Option<ClickWatcher>,
    clicks_armed: bool,
    /// False when no compositor backend can report focus; the game is then assumed focused.
    focus_tracked: bool,
    /// One of Sextant's own windows (settings) has the keyboard: overlays stay, nothing is typed.
    own_focused: bool,
    /// The last game window seen focused (geometry, output).
    window: Option<WindowInfo>,
    /// Whether the active game is known to be the one played: from its window, from last time,
    /// or from settings. Until it is, the most recently written log decides.
    game_settled: bool,
    in_game: bool,
    /// Master switch (toggle-overlay).
    enabled: bool,
    pub active: Game,
    ctx: [GameCtx; 2],
    cache: Arc<DataCache>,
    /// When the current league was last looked up while running.
    league_checked: Instant,
    /// When the last tick was, on both clocks.
    ticked: (SystemTime, Instant),
    ninja: Option<Arc<NinjaClient>>,
    poeprices: Option<Arc<PoePricesClient>>,
    pub generation: u64,
    check: Option<price::Check>,
    market: Option<price::Results>,
    market_generation: u64,
    /// Price data cache, the trade site's filter list, the session the trade clients carry.
    px: price::PriceState,
    /// When the trade site lets us search again: price tab, market tab.
    retry: [Option<Instant>; 2],
    /// The latest search of each, kept until its answer is in: one the trade site's limits
    /// refused is sent again when the wait is over.
    pending: [Option<price::Pending>; 2],
    /// The last line typed into the game and when, so a hotkey delivered twice does not send
    /// it twice (see [`Engine::paste`]).
    last_typed: Option<(String, Instant)>,
    paste_reads: PasteReads,
    /// The last portal shortcut and when it arrived, to log one delivered twice.
    last_portal: Option<(String, Instant)>,
    /// Who whispered last, per game: `{last}` in a chat command.
    last_whisper: [Option<String>; 2],
    toast_until: Option<Instant>,
    highlight: Option<(Game, u64)>,
    expanded: Option<(Game, u64)>,
    logs: logwatch::Logs,
    next_locate: Instant,
    /// The Market tab's last search, for "Save".
    market_last: Option<(String, price::Body)>,
    saved: Vec<extra::Saved>,
    /// The saved search deleted last and where it was, for undo.
    saved_deleted: Option<(usize, extra::Saved)>,
    /// Saved searches the trade site is watching for us.
    live: live::LiveWatches,
    icon_loader: Option<extra::IconLoader>,
    icon_pending: std::collections::HashSet<String>,
    /// Market history: what the tab shows, and the starred entries of each game.
    trends_query: crate::ui::model::TrendsQuery,
    stars: [Vec<String>; 2],
    secrets: Option<Arc<sextant_net::secrets::SecretStore>>,
    /// The pathofexile.com session, while signed in.
    session: Option<sextant_net::secrets::Secret>,
    telegram_token: Option<sextant_net::secrets::Secret>,
    discord_webhook: Option<sextant_net::secrets::Secret>,
    account_error: String,
    stash_history: stash::History,
    /// Non-empty while the stash is being read.
    stash_progress: String,
    stash_error: String,
    /// Where the last stash export went, or why it did not.
    stash_export_note: String,
    icon_wanted: Vec<(String, String)>,
    /// The other game's searches, kept while it is not the active one.
    parked: Parked,
    stopwatch: tools::Stopwatch,
    /// Map profiles and what the Tools tab is showing.
    tools: tools::ToolsState,
    /// The stash tracker's timer, filter and tab layouts, and whether the session was refused.
    stash: stash::StashState,
    builds: build::BuildState,
    sales: sales::SalesState,
    tree: tree::TreeState,
    reference: reference::ReferenceState,
    /// Tables for reading items copied in other languages.
    locale: locale::LocaleState,
    /// The crafting currency picked on the Inspect tab; it stays for the next item.
    craft_choice: Option<sextant_core::craft::Choice>,
    craft_poe1: craft_poe1::Picked,
    /// The reference sheet shown, per game.
    sheet_index: [usize; 2],
    _hotkeys: Option<std::thread::JoinHandle<()>>,
    /// The [`crate::status`] revision last shown in settings.
    status_shown: u64,
    /// The toggle-hud hotkey hid the widgets; which ones are on stays a setting.
    hud_hidden: bool,
    /// What the overlay-state file holds.
    kept_saved: keep::Kept,
    usage: usage::UsageState,
    /// Whether the start-up summary of problems was shown.
    status_announced: bool,
    /// The thread that asks Path of Building about inspected items, once one was needed.
    pob: Option<std::sync::mpsc::Sender<compare::PobJob>>,
    /// Whether the open check is shown on the Inspect tab; Path of Building is only asked then.
    inspecting: bool,
    /// The question for Path of Building about the open check, kept until Inspect is opened.
    pob_wanted: Option<compare::PobJob>,
}

impl Engine {
    /// Connects to the compositor and starts the helper threads. `portal_hotkeys` says whether
    /// the UI registered the hotkeys with the GlobalShortcuts portal.
    pub fn new(cfg: Config, ui: Ui, bus: Bus, rx: Receiver<Msg>, portal_hotkeys: bool) -> Engine {
        let net = ClientConfig { proxy: cfg.general.proxy.clone().filter(|p| !p.trim().is_empty()), ..ClientConfig::default() };
        let client = |game: Game| {
            let c = TradeClient::new(game, net.clone()).or_else(|e| {
                crate::status::warn("network", "Network", format!("The proxy setting was rejected ({e}); connecting directly."), "Correct the proxy address in Settings → General.");
                TradeClient::new(game, ClientConfig::default())
            });
            Arc::new(c.expect("HTTP client"))
        };
        let icon_loader: Option<extra::IconLoader> = match sextant_net::icons::IconCache::new(Config::cache_dir().join("icons"), &net) {
            Ok(cache) => Some(Arc::new(move |url: &str| cache.get(url).ok())),
            Err(e) => {
                crate::status::warn("icons", "Item icons", format!("Icons cannot be cached: {e}"), "");
                None
            }
        };
        let history = |game: Game| -> Vec<sextant_log::CompletedTrade> {
            crate::store::load(&trade::history_path(game), "Trade history")
        };
        let ctx = Game::ALL.map(|game| GameCtx {
            game,
            client: client(game),
            data: None,
            data_loading: false,
            data_at: None,
            data_unrefreshed: true,
            prices: None,
            prices_loading: false,
            prices_at: None,
            prices_hold: price::PriceHold::default(),
            tracker: TradeTracker::with_history(history(game)),
            parting: None,
            session: SessionTracker::new(game),
            campaign: CampaignProgress::new(game),
            level: sextant_log::progress::LevelTracker::new(game),
            last_log: None,
            last_log_at: None,
            splits: sextant_log::Splits::new(game),
            log: logwatch::LogState::default(),
        });

        // Each of the three handles reconnects by itself; what they report goes to the status
        // list, so a compositor restart or a late XWayland shows up (and clears) in settings.
        let libei = sextant_platform::LibeiOptions { token_file: Some(Config::state_dir().join("remote-desktop.token")), ..Default::default() };
        let mut keys = if sextant_platform::input::connect().is_err() && sextant_platform::env::remote_desktop_portal().is_ok() {
            // No virtual keyboard and no uinput (GNOME, KDE): ask the desktop's RemoteDesktop
            // portal. It shows a permission dialog once; the token file makes it once only.
            ResilientSender::with_connector(move || sextant_platform::input::connect_with_libei(&libei))
        } else {
            ResilientSender::new()
        };
        let _ = keys.connect_now();
        let clipboard = match Clipboard::resilient() {
            Ok(c) => Some(c),
            Err(e) => {
                crate::status::error("clipboard", "Clipboard", format!("{e}"), "Every item feature reads the game's Ctrl+C through the clipboard. Run “sextant doctor” for details.");
                None
            }
        };

        let matcher = GameMatcher::new(cfg.general.window_rules.clone());
        let mut focus_tracked = false;
        let mut window = None;
        match FocusTracker::spawn() {
            Ok(tracker) => {
                let status = tracker.status();
                focus_tracked = !status.assumed;
                report_focus(&status);
                window = tracker.current().filter(|w| w.game_with(&matcher).is_some());
                let bus = bus.clone();
                std::thread::Builder::new()
                    .name("sextant-focus".into())
                    .spawn(move || {
                        while let Ok(ev) = tracker.recv() {
                            bus.post(Msg::Focus(ev));
                        }
                        crate::status::error("focus", "Game window tracking", "The tracker stopped.", "Restart Sextant.");
                    })
                    .ok();
            }
            Err(e) => crate::status::warn("focus", "Game window tracking", format!("Unavailable: {e}"), ASSUMED_REMEDY),
        }
        let clicks = {
            let bus = bus.clone();
            // The input devices also report presses on Sextant's own overlays: those are not
            // clicks away from the panel.
            ClickWatcher::spawn(move |_| {
                if !crate::ui::pointer::over_any() {
                    bus.post(Msg::Click(Instant::now()));
                }
            })
            .map_err(|e| {
                if cfg.price_check.close_on_click {
                    crate::status::warn(CLICKS_KEY, CLICKS_LABEL, format!("Clicks in the game cannot be seen, so they do not close the panel: {e}"), "");
                }
            })
            .ok()
        };

        let (active, game_settled) = match cfg.general.game {
            GameChoice::Poe1 => (Game::Poe1, true),
            GameChoice::Poe2 => (Game::Poe2, true),
            // The game in front, else the one played last time; failing both, the logs decide
            // once they are found (see `pick_game_from_logs`).
            GameChoice::Auto | GameChoice::Both => match window.as_ref().and_then(|w| w.game_with(&matcher)).map(core_game).or_else(keep::kept_game) {
                Some(game) => (game, true),
                None => (Game::Poe1, false),
            },
        };
        let cache = Arc::new(DataCache::new(Config::cache_dir()));
        let in_game = !focus_tracked || window.is_some();
        let mut engine = Engine {
            rx,
            bus,
            ui,
            keys,
            matcher,
            watchdog: None,
            clipboard,
            clicks,
            clicks_armed: false,
            focus_tracked,
            own_focused: false,
            window,
            game_settled,
            in_game,
            enabled: true,
            active,
            ctx,
            cache,
            league_checked: Instant::now(),
            ticked: (SystemTime::now(), Instant::now()),
            ninja: NinjaClient::new(&net).ok().map(Arc::new),
            poeprices: PoePricesClient::new(&net).ok().map(Arc::new),
            generation: 0,
            check: None,
            market: None,
            market_generation: 0,
            px: price::PriceState::new(Config::cache_dir()),
            retry: [None, None],
            pending: [None, None],
            last_typed: None,
            paste_reads: PasteReads::default(),
            last_portal: None,
            last_whisper: [None, None],
            toast_until: None,
            highlight: None,
            expanded: None,
            logs: logwatch::Logs::default(),
            next_locate: Instant::now(),
            market_last: None,
            saved: extra::load_saved(),
            saved_deleted: None,
            live: live::LiveWatches::default(),
            icon_loader,
            icon_pending: Default::default(),
            trends_query: Default::default(),
            stars: Default::default(),
            secrets: None,
            session: None,
            telegram_token: None,
            discord_webhook: None,
            account_error: String::new(),
            stash_history: stash::History::load(Config::state_dir()),
            stash_progress: String::new(),
            stash_error: String::new(),
            stash_export_note: String::new(),
            icon_wanted: Vec::new(),
            parked: Parked::default(),
            stopwatch: tools::Stopwatch::default(),
            tools: tools::ToolsState::load(),
            stash: stash::StashState::default(),
            sales: sales::SalesState::default(),
            tree: tree::TreeState::default(),
            reference: reference::ReferenceState::default(),
            locale: locale::LocaleState::default(),
            craft_choice: None,
            craft_poe1: Default::default(),
            sheet_index: [0; 2],
            builds: build::BuildState { library: build::Library::load(), ..Default::default() },
            _hotkeys: None,
            status_shown: u64::MAX,
            hud_hidden: false,
            kept_saved: keep::Kept::default(),
            usage: usage::UsageState::default(),
            status_announced: false,
            pob: None,
            inspecting: false,
            pob_wanted: None,
            cfg,
        };
        engine._hotkeys = engine.spawn_evdev(portal_hotkeys);
        engine
    }

    pub fn g(&self, game: Game) -> &GameCtx {
        &self.ctx[game as usize]
    }

    pub fn g_mut(&mut self, game: Game) -> &mut GameCtx {
        &mut self.ctx[game as usize]
    }

    pub fn league(&self, game: Game) -> String {
        match game {
            Game::Poe1 => self.cfg.leagues.poe1.clone(),
            Game::Poe2 => self.cfg.leagues.poe2.clone(),
        }
    }

    /// The evdev listener covers hotkeys when the portal does not, and always the Ctrl+wheel
    /// stash scrolling, which no portal can express.
    fn spawn_evdev(&mut self, portal_hotkeys: bool) -> Option<std::thread::JoinHandle<()>> {
        let mut bindings: Vec<(String, Binding)> = Vec::new();
        let want_keys = match self.cfg.hotkeys.backend {
            HotkeyBackend::Evdev => true,
            HotkeyBackend::Auto => !portal_hotkeys,
            HotkeyBackend::Portal | HotkeyBackend::None => false,
        };
        if want_keys {
            for (action, chord) in self.cfg.bound_actions() {
                match Chord::parse(&chord) {
                    Ok(c) => bindings.push((action.id(), Binding::Key(c))),
                    Err(e) => crate::status::error(&format!("hotkey.{}", action.id()), "Hotkeys", format!("“{chord}” for “{}” is not a usable key combination: {e}", action.describe()), "Change it in Settings → Hotkeys."),
                }
            }
        }
        // With the portal in charge the devices are still watched when they can be read: a
        // portal can accept a registration and never deliver it (Hyprland without `global`
        // binds, a chord the desktop already uses). The shadow bindings only act once the
        // watchdog has seen the keys pressed and the portal stay silent.
        if portal_hotkeys && !want_keys && self.cfg.hotkeys.backend != HotkeyBackend::None {
            // Chords no portal can express (mouse buttons) go to the devices directly.
            for (action, chord) in self.cfg.bound_actions() {
                let Ok(c) = Chord::parse(&chord) else {
                    crate::status::error(&format!("hotkey.{}", action.id()), "Hotkeys", format!("“{chord}” for “{}” is not a usable key combination.", action.describe()), "Change it in Settings → Hotkeys.");
                    continue;
                };
                if c.to_portal_accelerator().is_err() {
                    if sextant_platform::hotkeys::can_read_input_devices() {
                        bindings.push((action.id(), Binding::Key(c)));
                    } else {
                        crate::status::error(&format!("hotkey.{}", action.id()), "Hotkeys", format!("“{chord}” for “{}” cannot be a portal shortcut, and the input devices cannot be read.", action.describe()), sextant_platform::hotkeys::INPUT_GROUP_HINT);
                    }
                }
            }
        }
        // Windows' RegisterHotKey reports a refused chord at once, so nothing needs shadowing.
        let shadow = portal_hotkeys && !cfg!(windows) && !want_keys && self.cfg.hotkeys.backend != HotkeyBackend::None && sextant_platform::hotkeys::can_read_input_devices();
        if shadow {
            for (action, chord) in self.cfg.bound_actions() {
                if let Ok(c) = Chord::parse(&chord)
                    && c.to_portal_accelerator().is_ok()
                {
                    bindings.push((format!("{SHADOW}{}", action.id()), Binding::Key(c)));
                }
            }
            self.watchdog = Some(ShortcutWatchdog::new(Duration::from_millis(400)));
        }
        if self.cfg.hotkeys.stash_scroll && self.cfg.hotkeys.backend != HotkeyBackend::None {
            bindings.push((Action::StashTabPrev.id(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Up }));
            bindings.push((Action::StashTabNext.id(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Down }));
        }
        if bindings.is_empty() || !sextant_platform::hotkeys::can_read_input_devices() {
            if want_keys && !bindings.is_empty() {
                crate::status::error("hotkeys", "Hotkeys", "No way to receive hotkeys: the GlobalShortcuts portal is missing and the input devices cannot be read.", sextant_platform::hotkeys::INPUT_GROUP_HINT);
            }
            return None;
        }
        // Windows: the hooks may keep hotkeys from the game (only while it has focus); Linux
        // observes, exactly as `HotkeyListener::spawn`.
        let listener = HotkeyListener::spawn_with_options(bindings, crate::desktop::hotkey_options(self.cfg.hotkeys.swallow))
            .map_err(|e| crate::status::error("hotkeys", "Hotkeys", format!("{}: {e}", crate::desktop::LISTENER_FAILED), sextant_platform::hotkeys::INPUT_GROUP_HINT))
            .ok()?;
        crate::desktop::follow_focus(&listener);
        crate::status::ok("hotkeys.evdev", crate::desktop::LISTENER_LABEL, crate::desktop::listening_line(listener.device_count(), if want_keys { " for hotkeys and Ctrl+wheel" } else if shadow { " for Ctrl+wheel stash scrolling, and to notice hotkeys the portal does not deliver" } else { " for Ctrl+wheel stash scrolling" }));
        let bus = self.bus.clone();
        std::thread::Builder::new()
            .name("sextant-hotkeys".into())
            .spawn(move || {
                while let Ok(ev) = listener.recv() {
                    bus.post(Msg::Hotkey(ev));
                }
            })
            .ok()
    }

    /// Runs until `Cmd::Shutdown` or every sender is gone.
    pub fn run(mut self) {
        self.apply_config();
        self.load_leagues();
        for game in Game::ALL {
            // The game not played needs no league until it is.
            if self.game_settled && self.shows(game) {
                self.recheck_league(game);
            }
        }
        // Until the logs say which game was played last, the other's data would be fetched
        // for nothing (see `pick_game_from_logs`).
        if self.game_settled {
            self.ensure_data(self.active);
            self.refresh_prices(self.active);
        }
        self.restore_logs();
        self.restore_kept();
        self.apply_guide_config();
        self.locate_logs();
        self.push_log_facts();
        self.refresh_trades();
        self.refresh_hud();
        // Market history and the rest load for the game synced: wait for the right one.
        if self.game_settled {
            self.sync_game();
        }
        self.save_older_history();
        self.open_secrets();
        self.report_clicks();
        // The map check's rules are compiled once and kept; doing it now, away from this
        // thread, spares the first map checked a pause of some tens of milliseconds.
        let games: Vec<Game> = Game::ALL.into_iter().filter(|g| self.shows(*g)).collect();
        price::spawn("map-rules", move || {
            for game in games {
                let _ = sextant_core::map_danger::RuleSet::defaults(game);
            }
        });
        self.league_checked = Instant::now();
        let mut next_tick = Instant::now() + Duration::from_secs(1);
        loop {
            let wait = next_tick.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(wait) {
                Ok(Msg::Cmd(Cmd::Shutdown)) => break,
                Ok(msg) => self.on_msg(msg),
                Err(RecvTimeoutError::Timeout) => {
                    next_tick = Instant::now() + Duration::from_secs(1);
                    self.tick();
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.arm_clicks();
        }
        self.save_history(Game::Poe1);
        self.save_history(Game::Poe2);
        self.save_logs();
        self.save_kept(true);
        self.save_usage();
        self.finish_stash();
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(cmd) => self.on_cmd(cmd),
            Msg::Logs(msg) => self.on_log_msg(msg),
            Msg::Focus(ev) => self.on_focus(ev),
            Msg::Hotkey(HotkeyEvent::Pressed { id }) => {
                if let Some(real) = id.strip_prefix(SHADOW) {
                    self.on_shadow_press(real);
                } else if let Some(action) = Action::parse(&id) {
                    self.on_action(action);
                }
            }
            Msg::Hotkey(HotkeyEvent::Wheel { id, steps, .. }) => {
                if let Some(action) = Action::parse(&id) {
                    for _ in 0..steps.clamp(1, 4) {
                        self.on_action(action.clone());
                    }
                }
            }
            Msg::Hotkey(HotkeyEvent::Released { .. }) => {}
            Msg::Click(at) => self.on_game_click(at),
            Msg::Done(done) => self.on_done(done),
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Action(action) => self.on_action(action),
            Cmd::Portal(action) => {
                let (id, now) = (action.id(), Instant::now());
                if let Some((last, at)) = &self.last_portal
                    && *last == id
                    && now.saturating_duration_since(*at) < REPEAT_TYPING_WINDOW
                {
                    crate::status::log(&format!("the GlobalShortcuts portal delivered “{id}” again {} ms after the last time", now.saturating_duration_since(*at).as_millis()));
                }
                self.last_portal = Some((id.clone(), now));
                if self.watchdog.as_mut().is_none_or(|w| w.fired(&id, now)) {
                    self.on_action(action);
                } else {
                    crate::status::log(&format!("the GlobalShortcuts portal delivered “{id}” after Sextant had acted on the key press itself"));
                }
            }
            Cmd::Search { generation, edits } => self.search(generation, edits),
            Cmd::Profile { generation, profile, edits } => self.set_profile(generation, profile, edits),
            Cmd::LoadMore { generation } => self.load_more(generation),
            Cmd::OpenTradeSite { generation } => self.open_trade_site(generation),
            Cmd::OpenUrl(url) => self.ui.open_url(url),
            Cmd::MarketSearch { text } => self.market_search(text),
            Cmd::ExchangeWith { want, options } => self.market_exchange(want, options),
            Cmd::TestValue { generation, edits } => self.test_value(generation, edits),
            Cmd::QueryOp { generation, edits, op } => self.query_op(generation, edits, op),
            Cmd::StatSearch { generation, text } => self.stat_search(generation, text),
            Cmd::Listing { generation, row, offer, act } => self.listing_act(generation, row, offer, act),
            Cmd::CheckText(text) => self.check_text(text),
            Cmd::Recheck(id) => self.recheck(id),
            Cmd::PanelKeys(on) => self.ui.set_panel_keys(on),
            Cmd::PanelClosed => self.close_panel(),
            Cmd::Trade { id, op } => self.trade_op(self.active, id, op),
            Cmd::ConfigChanged { cfg, base } => {
                if *base == self.cfg {
                    self.set_config(*cfg);
                } else {
                    // Changed here while the settings were edited: both kept, and the settings
                    // window shown the result.
                    self.set_config(crate::config::merge_changes(&base, &cfg, &self.cfg));
                    let cfg = self.cfg.clone();
                    self.ui.update_settings(move |s| s.set_config(cfg));
                }
            }
            Cmd::Guide(step) => self.guide_step(step),
            Cmd::GuideAct(act) => self.guide_act(act),
            Cmd::GuideReset => self.guide_reset(),
            Cmd::GuideOptions { bandit, league_start } => self.guide_options(bandit, league_start),
            Cmd::GuideHere => self.guide_here(),
            Cmd::GuideAutoResync(on) => self.guide_auto_resync(on),
            Cmd::GuideJump(pos) => self.guide_jump(pos),
            Cmd::GuideForget(name) => self.guide_forget(name),
            Cmd::GuideSelect(id) => self.guide_select(id),
            Cmd::GuideNew => self.guide_new(),
            Cmd::GuideRename(name) => self.guide_rename(name),
            Cmd::GuideDelete => self.guide_delete(),
            Cmd::GuideExport => self.guide_export(),
            Cmd::GuideImport => self.guide_import(),
            Cmd::GuideBrowse(pos) => self.guide_browse(pos),
            Cmd::GuidePin(key) => self.guide_pin(key),
            Cmd::GuideNote { key, text } => self.guide_note(key, text),
            Cmd::GuideRow { key, op } => self.guide_edit_rows(key, op),
            Cmd::GuideRestoreArea(key) => self.guide_restore_area(key),
            Cmd::GuideRewards { kind, shown } => self.guide_rewards(kind, shown),
            Cmd::SessionPause(pause) => self.session_pause(pause),
            Cmd::SessionReset => self.session_reset(),
            Cmd::SplitsReset => self.splits_reset(),
            Cmd::EarlierSessionsClear => self.earlier_sessions_clear(),
            Cmd::SetCharacter(name) => self.set_character(name),
            Cmd::Unignore(player) => self.unignore(player),
            Cmd::LogPanel(open) => self.log_panel(open),
            Cmd::SetGame(poe2) => self.set_game(poe2),
            Cmd::Trends(query) => self.trends(query),
            Cmd::TrendStar(key) => self.trend_star(key),
            Cmd::SaveSearch { market, edits } => self.save_search(market, edits),
            Cmd::RunSaved(id) => self.run_saved(id),
            Cmd::DeleteSaved(id) => self.delete_saved(id),
            Cmd::RenameSaved { id, name } => self.rename_saved(id, name),
            Cmd::MoveSaved { id, by } => self.move_saved(id, by),
            Cmd::RestoreSaved => self.restore_saved(),
            Cmd::OpenSaved(id) => self.open_saved(id),
            Cmd::LiveStart(id) => self.live_start(id),
            Cmd::LiveStop(id) => self.live_stop(id),
            Cmd::LiveShow(id) => self.live_show(Some(id)),
            Cmd::ShareSaved(id) => self.share_saved(id),
            Cmd::PasteSaved => self.paste_saved(),
            Cmd::OpenMarketSite => self.open_market_site(),
            Cmd::StashOpen => self.stash_open(),
            Cmd::StashRefresh => self.stash_refresh(),
            Cmd::SignIn { account, session } => self.sign_in(account, session),
            Cmd::SignOut => self.sign_out(),
            Cmd::ForgetTelegram => self.forget_telegram(),
            Cmd::ForgetDiscord => self.forget_discord(),
            Cmd::ShowTab(tab) => match tab.as_str() {
                "guide" => self.show_log_section(session::SECTION_GUIDE),
                "session" => self.show_log_section(session::SECTION_SESSION),
                "trades" => self.show_log_section(session::SECTION_TRADES),
                _ => self.show_tab(&tab),
            },
            Cmd::InspectOpen { generation } => self.inspect_open(generation),
            Cmd::BuildOpen => self.build_open(),
            Cmd::BuildImport(input) => self.build_import(input),
            Cmd::BuildSelect(id) => self.build_select(id),
            Cmd::BuildDelete(id) => self.build_delete(id),
            Cmd::BuildSet(set) => self.build_set(set),
            Cmd::BuildExport => self.build_export(),
            Cmd::Build(cmd) => self.build_cmd(cmd),
            Cmd::ToolsOpen => self.tools_open(),
            Cmd::RegexToggle(id) => self.regex_toggle(id),
            Cmd::RegexReset(dangerous) => self.regex_reset(dangerous),
            Cmd::RegexMinimum { id, min } => self.regex_minimum(&id, min),
            Cmd::RegexSave => self.regex_save(),
            Cmd::Craft(op) => self.craft(op),
            Cmd::Sheet(index) => self.sheet(index),
            Cmd::Copied => self.toast("Copied", Tone::Good, 2),
            Cmd::PasteSearch(text) => self.paste_search(text),
            Cmd::Sales { window, filter } => self.sales(window, filter),
            Cmd::SalesRefresh => self.sales_refresh(),
            Cmd::SalesExport(name) => self.sales_export(name),
            Cmd::StashFilter(filter) => self.stash_filter(filter),
            Cmd::StashShow(tab) => self.stash_show(tab),
            Cmd::StashCompare(at) => self.stash_compare(at),
            Cmd::StashExport => self.stash_export(),
            Cmd::SheetSearch(query) => self.sheet_search(query),
            Cmd::SheetJump { poe2, sheet, row } => self.sheet_jump(poe2, sheet, row),
            Cmd::ProfileRule { id, state } => self.profile_rule(id, state),
            Cmd::ProfileAddRule { pattern, severity, label } => self.profile_add_rule(pattern, severity, label),
            Cmd::ProfileRemoveRule(index) => self.profile_remove_rule(index),
            Cmd::ProfileApplySuggestion => self.profile_apply_suggestion(),
            Cmd::ProfileReset => self.profile_reset(),
            Cmd::TreeOpen => self.tree_open(),
            Cmd::TreeClose => self.tree_close(),
            Cmd::TreeSpec(i) => self.tree_spec(i),
            Cmd::Shutdown => {}
        }
    }

    /// Whether hotkeys that act on the game should run right now.
    fn game_focused(&self) -> bool {
        !self.cfg.general.require_game_focus || !self.focus_tracked || self.in_game
    }

    /// Whether it is safe to type: with focus unknown and the user asking for "only in the
    /// game", typing could land in a browser or a chat window, so it is refused.
    fn may_send_keys(&mut self) -> bool {
        if self.focus_tracked || !self.cfg.general.require_game_focus {
            return true;
        }
        self.toast("Sextant cannot tell whether the game is focused on this desktop, so it did not type anything. See Settings → System.", Tone::Warn, 6);
        false
    }

    fn on_action(&mut self, action: Action) {
        if matches!(action, Action::ToggleOverlay) {
            self.enabled = !self.enabled;
            self.toast(if self.enabled { "Overlays on" } else { "Overlays off" }, Tone::Neutral, 2);
            if !self.enabled {
                self.close_panel();
                self.tree_close();
            }
            self.refresh_visibility();
            return;
        }
        // With the overlays switched off, only the actions that have nothing to do with them run.
        if !self.enabled && !matches!(action, Action::Settings | Action::Quit | Action::SwitchGame | Action::Command(_) | Action::StashTabPrev | Action::StashTabNext | Action::TimerToggle | Action::TimerReset) {
            return;
        }
        if action.needs_game_focus() && !self.game_focused() {
            return;
        }
        if action.sends_keys() && self.own_focused {
            self.toast("Sextant's Settings window has focus: click the game first.", Tone::Warn, 3);
            return;
        }
        if action.sends_keys() && !self.may_send_keys() {
            return;
        }
        // The hotkey's own modifiers are still physically held while we send keys.
        let held = self.cfg.chord_for(&action).and_then(|c| Chord::parse(c).ok()).map(|c| c.mods).unwrap_or(Modifiers::NONE);
        match action {
            Action::PriceCheck | Action::Inspect | Action::Wiki | Action::PoeDb | Action::StashSearch => self.item_action(action, held),
            Action::Market => self.open_market(),
            Action::Dismiss => {
                if self.ui.tree_shown() {
                    self.tree_close();
                } else if self.ui.panel_shown() {
                    self.close_panel();
                } else if self.highlight.take().is_some() || self.stash.shown.take().is_some() {
                    self.refresh_grid();
                    self.refresh_stash_view();
                }
            }
            Action::Settings => self.ui.open_settings(),
            Action::SwitchGame => self.set_game(self.active == Game::Poe1),
            Action::Build => self.show_tab("build"),
            Action::History => self.show_tab("history"),
            Action::Tools => self.show_tab("tools"),
            Action::Stash => self.show_tab("stash"),
            Action::Sales => self.show_tab("sales"),
            Action::Tree => {
                if self.ui.tree_shown() {
                    self.tree_close();
                } else {
                    self.tree_open();
                }
            }
            Action::StashRefresh => {
                self.show_tab("stash");
                self.stash_refresh();
            }
            Action::RepeatCheck => {
                if self.check.is_some() {
                    // Back to the check itself, whichever tab the panel was left on.
                    self.ui.update_panel(|s| {
                        use crate::ui::panel::Tab;
                        if !matches!(s.tab, Tab::Price | Tab::Inspect) {
                            s.tab = Tab::Price;
                        }
                    });
                    self.show_panel(false);
                } else {
                    self.toast("Nothing has been price checked yet", Tone::Neutral, 3);
                }
            }
            Action::LiveShow => self.live_show(None),
            Action::TimerToggle => self.timer_toggle(),
            Action::TimerReset => self.timer_reset(),
            Action::ToggleHud => {
                if !(self.cfg.hud.guide || self.cfg.hud.session) {
                    // Neither widget is turned on in settings: the hotkey has nothing to show.
                    self.cfg.hud.guide = true;
                    self.cfg.hud.session = true;
                    self.hud_hidden = false;
                    self.save_config();
                } else {
                    // Which widgets are on is a setting; the hotkey only hides and shows them.
                    self.hud_hidden = !self.hud_hidden;
                }
                self.refresh_hud();
                self.refresh_visibility();
            }
            Action::GuideNext => self.on_cmd(Cmd::Guide(1)),
            Action::GuidePrev => self.on_cmd(Cmd::Guide(-1)),
            Action::Guide => self.show_log_section(session::SECTION_GUIDE),
            Action::Session => self.show_log_section(session::SECTION_SESSION),
            Action::SessionPause => {
                let paused = self.g(self.active).log.book.paused;
                self.session_pause(!paused);
            }
            Action::SessionReset => self.session_reset(),
            Action::StashTabPrev => self.tap("left", Modifiers::NONE),
            Action::StashTabNext => self.tap("right", Modifiers::NONE),
            Action::TradeInvite
            | Action::TradeStart
            | Action::TradeThanks
            | Action::TradeStillInterested
            | Action::TradeDismiss
            | Action::TradeBusy
            | Action::TradeSold
            | Action::TradeKick
            | Action::TradeHideout => self.trade_action(&action),
            Action::TradeNext => self.trade_select(1),
            Action::TradePrev => self.trade_select(-1),
            Action::Command(id) => {
                if let Some(cmd) = self.cfg.command(&id).cloned() {
                    let other = match cmd.game.as_deref().map(str::trim) {
                        Some("poe1") => self.active != Game::Poe1,
                        Some("poe2") => self.active != Game::Poe2,
                        _ => false,
                    };
                    if other {
                        self.toast(format!("“{}” is not a {} command", cmd.label, self.active.label()), Tone::Warn, 3);
                    } else {
                        self.chat_command(&cmd.text, cmd.send, held);
                    }
                }
            }
            Action::Quit => {
                self.bus.send(Cmd::Shutdown);
                self.ui.quit();
            }
            Action::ToggleOverlay => {}
        }
    }

    fn on_focus(&mut self, ev: TrackerEvent) {
        // Our own window taking the keyboard is not "the game lost focus" (see the function).
        if let TrackerEvent::Changed(w) = &ev {
            self.own_focused = w.is_some();
        }
        let ev = crate::desktop::ignore_own_windows(ev);
        if let TrackerEvent::Changed(Some(_)) = &ev {
            self.own_focused = false;
        }
        let was_focused = self.game_focused();
        match ev {
            TrackerEvent::Changed(Some(w)) => match w.game_with(&self.matcher).map(core_game).filter(|g| self.plays(*g)) {
                Some(game) => {
                    self.game_settled = true;
                    let moved = self.window.as_ref().map(|old| (old.geometry, &old.output)) != Some((w.geometry, &w.output));
                    self.ui.target_output(w.output.as_deref());
                    self.window = Some(w);
                    self.in_game = true;
                    self.report_clicks();
                    if self.cfg.general.game.follows_focus() && game != self.active {
                        self.set_active(game);
                    }
                    if moved {
                        self.refresh_grid();
                        if self.ui.panel_shown() {
                            let placement = self.panel_placement();
                            self.ui.show_panel(placement, false);
                        }
                    }
                }
                // Another window: only leaving the game closes what was opened over it (below).
                // A panel opened from the tray, a terminal or settings stays, whatever that
                // window does (a terminal retitles itself the moment the command returns).
                None => self.in_game = false,
            },
            // No focused toplevel: a layer surface (ours, after a click) or an empty workspace.
            TrackerEvent::Changed(None) => {}
            // Connected, lost or reconnected: the tracker restarts itself, we only follow.
            TrackerEvent::Status(status) => {
                report_focus(&status);
                self.focus_tracked = !status.assumed;
                if status.assumed {
                    self.in_game = false;
                }
            }
        }
        if lost_game_focus(was_focused, self.game_focused()) {
            self.close_panel();
            self.tree_close();
        }
        self.refresh_visibility();
    }

    fn set_active(&mut self, game: Game) {
        let switched = game != self.active;
        if switched {
            // The tree on screen is a build of the game that was left.
            self.tree_close();
            self.swap_workspace();
            // Not looked up at start while the other game was played.
            self.recheck_league(game);
        }
        self.active = game;
        self.push_recent();
        self.ensure_data(game);
        self.refresh_prices(game);
        self.refresh_trades();
        self.refresh_hud();
        self.logs.panel = None;
        self.refresh_log_panel();
        self.sync_game();
        // After the panel shows the game's own lists.
        if switched {
            self.redraw_dropped_loads();
        }
    }

    /// The game window on its output, in points: x, y, width, height.
    pub fn game_rect(&self) -> Option<[f32; 4]> {
        let w = self.window.as_ref()?;
        let r = w.geometry_on_output().or(w.output_geometry.map(|o| sextant_platform::Rect { x: 0, y: 0, ..o }))?;
        // Windows reports physical pixels and the monitor's DPI; overlays are placed in points.
        (r.width > 0 && r.height > 0).then_some(crate::desktop::to_points([r.x as f32, r.y as f32, r.width as f32, r.height as f32], w.dpi))
    }

    /// Where the price panel goes: beside the inventory, where it hides nothing the player needs.
    fn panel_placement(&self) -> OverlayPlacement {
        match self.game_rect() {
            Some([x, y, w, h]) => {
                let margin = (h * 0.03).max(12.0);
                let width = (PANEL_WIDTH * crate::ui::theme::scale()).min(w);
                let height = (h - 2.0 * margin).clamp(320.0, 980.0 * crate::ui::theme::scale().max(1.0));
                let px = match self.cfg.price_check.panel_side.as_str() {
                    "left" => x + margin,
                    "right" => x + w - width - margin,
                    "center" => x + (w - width) / 2.0,
                    _ => (x + w - INVENTORY_ASPECT * h - width - 12.0).max(x + margin),
                };
                OverlayPlacement::Rect { x: px, y: y + margin, width, height }
            }
            None => OverlayPlacement::Edge { edge: ScreenEdge::Right, margin: 24.0, align: Align::Center, inset: 0.0 },
        }
    }

    fn show_panel(&mut self, keys: bool) {
        let placement = self.panel_placement();
        self.ui.show_panel(placement, keys);
    }

    fn close_panel(&mut self) {
        self.ui.hide_panel();
    }

    /// Clicks in the game are reported while the panel is open and they close it.
    fn arm_clicks(&mut self) {
        let wanted = self.cfg.price_check.close_on_click && self.ui.panel_shown();
        if wanted != self.clicks_armed {
            if let Some(clicks) = &self.clicks {
                clicks.set_armed(wanted);
            }
            self.clicks_armed = wanted;
        }
    }

    /// Says in Settings → System where clicks in the game are heard from, and warns when a native
    /// Wayland game's clicks cannot be: only the input devices see those.
    fn report_clicks(&self) {
        if !self.cfg.price_check.close_on_click {
            crate::status::clear(CLICKS_KEY);
            return;
        }
        let Some(clicks) = &self.clicks else { return };
        #[cfg(target_os = "linux")]
        {
            use sextant_platform::clicks::ClickSource;
            let sources = clicks.sources();
            let native_wayland = self.window.as_ref().is_some_and(|w| w.xwayland == Some(false));
            if sources.contains(&ClickSource::InputDevices) {
                crate::status::ok(CLICKS_KEY, CLICKS_LABEL, "Clicks in the game are seen through the input devices.");
            } else if native_wayland {
                let remedy = sextant_platform::hotkeys::input_access().remedy().map(str::to_owned).unwrap_or_else(|| sextant_platform::hotkeys::INPUT_GROUP_HINT.to_owned());
                crate::status::warn(
                    CLICKS_KEY,
                    CLICKS_LABEL,
                    "The game is a native Wayland window, whose clicks only the input devices report, and they cannot be read: clicking the game does not close the panel.",
                    remedy,
                );
            } else {
                crate::status::ok(CLICKS_KEY, CLICKS_LABEL, "Clicks in the game are seen through XWayland (a native Wayland game would need the input devices).");
            }
        }
        #[cfg(windows)]
        {
            let _ = clicks;
            crate::status::ok(CLICKS_KEY, CLICKS_LABEL, "Clicks in the game are seen through a mouse hook.");
        }
    }

    /// The player clicked in the game: the panel goes, as a menu does when clicked away from.
    fn on_game_click(&mut self, at: Instant) {
        if self.cfg.price_check.close_on_click && self.ui.panel_shown() && clicked_away(at, self.ui.panel_shown_at) {
            self.close_panel();
        }
    }

    /// Applies the focus and master-switch state to the always-on overlays.
    fn refresh_visibility(&mut self) {
        let visible = self.enabled && self.game_focused();
        let active = self.active;
        let cards = self.trades_visible(active);
        self.ui.set_trades_visible(visible && cards);
        let grid = visible && (self.highlight.is_some_and(|(g, _)| g == active) || (active == Game::Poe1 && self.stash.shown.is_some()));
        let hud_yields = crate::ui::shell::hud_yields_to_grid(&self.cfg.hud.position, grid);
        self.ui.set_hud_visible(visible && !self.hud_hidden && !hud_yields && (self.cfg.hud.guide && self.guide_in_area(active) || self.cfg.hud.session));
        crate::ipc::set_game_focused(self.game_focused());
        self.ui.set_grid_visible(grid);
        // The panel and the tree are opened on purpose and close on Escape, on the master
        // switch, or when the game loses focus (`on_focus`); not because some other window
        // is focused right now, which is where a command from a terminal or the tray comes from.
    }

    pub fn toast(&mut self, text: impl Into<String>, tone: Tone, secs: u64) {
        self.ui.show_toast(text.into(), tone, false);
        self.toast_until = Some(Instant::now() + Duration::from_secs(secs));
    }

    /// Counts the time the computer slept: what was loaded before is that much older, and so is
    /// the newest log line. Without it a quarter of an hour of prices could last from one day to the next.
    fn count_sleep(&mut self, now: Instant) {
        let clocks = (SystemTime::now(), now);
        let slept = slept(std::mem::replace(&mut self.ticked, clocks), clocks);
        if slept < SLEPT {
            return;
        }
        crate::status::log(&format!("the computer slept for {} min", slept.as_secs() / 60));
        let earlier = |at: &mut Instant| *at = at.checked_sub(slept).unwrap_or(*at);
        earlier(&mut self.league_checked);
        for game in Game::ALL {
            let ctx = self.g_mut(game);
            [&mut ctx.prices_at, &mut ctx.data_at, &mut ctx.last_log_at].into_iter().flatten().for_each(earlier);
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        self.count_sleep(now);
        if self.toast_until.is_some_and(|t| now >= t) {
            self.toast_until = None;
            self.ui.hide_toast();
        }
        self.save_kept(false);
        self.refresh_backends();
        self.tick_watchdog(now);
        self.refresh_status();
        self.tick_retry(now);
        self.tick_trades(now);
        if self.cfg.hud.guide || self.cfg.hud.session {
            self.refresh_hud();
        }
        self.tick_logs(now);
        self.tick_accounts();
        self.tick_live();
        self.tick_usage(now);
        let active = self.active;
        if self.g_mut(active).prices_hold.take_due(now) || self.g(active).prices_at.is_some_and(|t| now.duration_since(t) > PRICE_REFRESH) {
            self.refresh_prices(active);
        }
        if self.game_settled && now.duration_since(self.league_checked) > LEAGUE_RECHECK {
            self.league_checked = now;
            self.recheck_league(active);
        }
        if self.g(active).data_at.is_some_and(|t| now.duration_since(t) > DATA_REFRESH) {
            self.reload_data(active, DATA_REFRESH);
        }
    }

    /// Pushes the status list to the settings window when it changed, and once after start-up
    /// tells the player when something is not working: an autostarted Sextant has no terminal.
    fn refresh_status(&mut self) {
        let revision = crate::status::revision();
        if revision != self.status_shown {
            self.status_shown = revision;
            let list: Vec<_> = crate::status::all().into_iter().filter(|e| self.status_shown_for(&e.key)).collect();
            self.ui.update_settings(move |s| s.health = list);
        }
        if !self.status_announced {
            self.status_announced = true;
            let broken: Vec<String> = crate::status::all().into_iter().filter(|e| e.level == crate::status::Level::Error && self.status_shown_for(&e.key)).map(|e| e.label).collect();
            if !broken.is_empty() {
                self.toast(format!("Not working: {}. See Settings → System.", broken.join(", ")), Tone::Bad, 10);
            }
        }
    }

    // ---- configuration ----------------------------------------------------------------------

    fn save_config(&mut self) {
        if let Err(e) = self.cfg.save() {
            crate::status::error("config.save", "Settings", format!("Cannot save settings: {e}"), "");
        }
        let cfg = self.cfg.clone();
        self.ui.update_settings(move |s| s.set_config(cfg));
    }

    fn set_config(&mut self, mut cfg: Config) {
        cfg.sanitize();
        let leagues_changed = cfg.leagues != self.cfg.leagues;
        let leagues_before = Game::ALL.map(|game| self.league(game));
        let logs_changed = cfg.general.poe1_log != self.cfg.general.poe1_log || cfg.general.poe2_log != self.cfg.general.poe2_log;
        let game_changed = cfg.general.game != self.cfg.general.game;
        self.cfg = cfg;
        if let Err(e) = self.cfg.save() {
            self.toast(format!("Cannot save settings: {e}"), Tone::Bad, 5);
        }
        if game_changed {
            crate::follow_games_in_tray(self.cfg.general.game);
            match self.cfg.general.game {
                GameChoice::Poe1 => self.set_active(Game::Poe1),
                GameChoice::Poe2 => self.set_active(Game::Poe2),
                GameChoice::Auto | GameChoice::Both => {}
            }
            self.sync_game();
            // A game that was turned off stops being watched; one turned on starts.
            self.restart_logs();
        }
        if leagues_changed {
            for game in Game::ALL {
                self.g_mut(game).prices = None;
                self.g_mut(game).prices_at = None;
            }
            self.refresh_prices(self.active);
        }
        if logs_changed {
            self.restart_logs();
        }
        self.apply_log_config();
        self.apply_config();
        for (game, before) in Game::ALL.into_iter().zip(leagues_before) {
            self.league_changed(game, &before);
        }
        self.refresh_trades();
        self.refresh_hud();
        self.adopt_telegram_token();
        self.adopt_discord_webhook();
        self.push_account();
        self.sync_game();
    }

    /// Pushes the look-and-feel settings into every view.
    fn apply_config(&mut self) {
        crate::ui::theme::set_color_blind(self.cfg.general.color_blind);
        crate::ui::theme::set_reduce_motion(self.cfg.general.reduce_motion);
        self.matcher = GameMatcher::new(self.cfg.general.window_rules.clone());
        self.follow_usage_switch();
        self.follow_pob_switch();
        // The views read the size as they run, which the updates below make them do.
        crate::ui::theme::set_scale(self.cfg.general.ui_scale);
        if self.ui.panel_shown() {
            let placement = self.panel_placement();
            self.ui.show_panel(placement, false);
        }
        let opacity = self.cfg.general.opacity;
        let (game, league) = (self.active, self.league(self.active));
        self.ui.update_panel(move |s| {
            s.game = if game == Game::Poe1 { "PoE 1".into() } else { "PoE 2".into() };
            s.league = league;
        });
        let t = &self.cfg.trade;
        let (compact, quick, bottom) = (t.compact, t.quick_replies.iter().map(|q| q.label.clone()).collect::<Vec<_>>(), t.position.starts_with("bottom"));
        self.ui.update_trades(move |s| {
            s.opacity = opacity;
            s.compact = compact;
            s.quick = quick;
            s.from_bottom = bottom;
        });
        self.ui.place_trades(&self.cfg.trade.position);
        let bottom = self.cfg.hud.position.starts_with("bottom");
        self.ui.update_hud(move |s| {
            s.opacity = opacity;
            s.from_bottom = bottom;
        });
        self.ui.place_hud(&self.cfg.hud.position);
        self.apply_map_settings();
        let color = rune::color::hex(&self.cfg.stash.highlight_color);
        let calibration = [self.cfg.stash.grid_offset_x, self.cfg.stash.grid_offset_y, self.cfg.stash.grid_scale_percent];
        self.ui.update_grid(move |s| {
            if let Some(c) = color {
                s.color = c;
            }
            s.calibration = calibration;
        });
        self.refresh_visibility();
    }

    // ---- game data and prices ---------------------------------------------------------------

    /// Loads the trade site's stat, item and currency tables for `game` (cached on disk for a day).
    fn ensure_data(&mut self, game: Game) {
        let ctx = self.g_mut(game);
        if ctx.data.is_some() || ctx.data_loading {
            return;
        }
        let max_age = self.cache.max_age();
        self.load_data(game, max_age);
    }

    /// Something suggests the trade site's tables have changed since they were loaded: fetches
    /// them again unless that was done a moment ago.
    fn data_outdated(&mut self, game: Game) {
        let ctx = self.g(game);
        if ctx.data.is_some() && data_wanted(ctx.data_loading, ctx.data_unrefreshed, ctx.data_at.map(|t| t.elapsed())) {
            self.g_mut(game).data_unrefreshed = false;
            self.reload_data(game, DATA_REFRESH_WANTED);
        }
    }

    /// Loads the trade data again, along with the filter list; copies on disk older than
    /// `max_age` are downloaded anew. What is loaded stays in use meanwhile.
    fn reload_data(&mut self, game: Game, max_age: Duration) {
        if !self.g(game).data_loading {
            self.load_data(game, max_age);
            self.reload_filters(game, max_age);
        }
    }

    /// With nothing loaded yet, a copy on disk serves whatever its age until the refresh is
    /// done: price checks need not wait for the trade site after a day away. `data_loading`
    /// stays set until then, so nothing is downloaded twice.
    fn load_data(&mut self, game: Game, max_age: Duration) {
        let ctx = self.g_mut(game);
        ctx.data_loading = true;
        ctx.data_at = Some(Instant::now());
        let saved_first = ctx.data.is_none();
        let (client, cache, bus) = (ctx.client.clone(), (*self.cache).clone().with_max_age(max_age), self.bus.clone());
        price::spawn("data", move || {
            let result = cache.game_data(&client, saved_first, |data| bus.post(Msg::Done(Done::SavedData { game, data })));
            bus.post(Msg::Done(Done::Data { game, result: result.map_err(|e| e.to_string()) }));
        });
    }

    /// League names for the settings window.
    fn load_leagues(&self) {
        for game in Game::ALL {
            let (client, bus) = (self.g(game).client.clone(), self.bus.clone());
            price::spawn("leagues", move || {
                if let Ok(leagues) = client.leagues() {
                    let mut names: Vec<String> = Vec::new();
                    for l in leagues {
                        if !names.contains(&l.id) {
                            names.push(l.id);
                        }
                    }
                    bus.post(Msg::Done(Done::Leagues { game, names }));
                }
            });
        }
    }

    fn refresh_prices(&mut self, game: Game) {
        if !self.cfg.price_check.ninja {
            return;
        }
        let league = self.league(game);
        if !self.prices_wanted(game, &league) {
            return;
        }
        let Some(ninja) = self.ninja.clone() else { return };
        let ctx = self.g_mut(game);
        price::drop_other_league(&mut ctx.prices, &league);
        // Every view that finds no prices asks for them, also the one that shows a failed load.
        if ctx.prices_loading || !ctx.prices_hold.allows(&league, Instant::now()) {
            return;
        }
        ctx.prices_loading = true;
        let none_yet = price::none_loaded(ctx.prices.as_deref(), &league);
        let (cache, bus) = (self.px.price_cache.clone(), self.bus.clone());
        price::spawn("prices", move || price::load_prices(&ninja, &cache, game, league, none_yet, |done| bus.post(Msg::Done(done))));
    }

    /// Puts newly loaded trade data to use.
    fn take_data(&mut self, game: Game, data: Box<GameData>) {
        crate::status::clear(&format!("data.{}", game.label()));
        let after: Arc<GameData> = Arc::from(data);
        let before = self.g_mut(game).data.replace(after.clone());
        if let Some(before) = before {
            // The open check's choices are places in lists made from this data.
            self.rebuild_check_view(game, true);
            // Said only to someone looking at an item this may matter to.
            if let Some(msg) = self.check.as_ref().filter(|c| c.game == game).and_then(|c| lists_changed(&before, &after, &c.item)) {
                self.toast(msg, Tone::Info, 5);
            }
        }
        if game == self.active {
            self.preload_icons();
        }
    }

    fn on_data(&mut self, game: Game, result: Result<LoadedData, String>) {
        self.g_mut(game).data_loading = false;
        match result {
            Ok(loaded) => {
                if let Some(data) = loaded.data {
                    self.take_data(game, data);
                }
                if loaded.stale {
                    self.toast("The trade site's lists could not be refreshed: using the last copy", Tone::Warn, 4);
                }
            }
            Err(e) => {
                crate::status::error(&format!("data.{}", game.label()), "Trade data", format!("{}: {e}", game.label()), "Price checks need this data; Sextant will retry on the next price check.");
                self.toast(format!("Could not load {} trade data: {e}", game.label()), Tone::Bad, 6);
            }
        }
    }

    fn on_prices(&mut self, game: Game, league: String, result: Result<Box<PriceIndex>, String>, wait: Option<Duration>) {
        let current = self.league(game) == league;
        let ctx = self.g_mut(game);
        ctx.prices_loading = false;
        // Prices kept from an earlier run are due again when they are old, not a whole turn later.
        let now = Instant::now();
        let age = result.as_ref().map_or(Duration::ZERO, |index| if index.stale { Duration::ZERO } else { index.age() });
        ctx.prices_at = Some(now.checked_sub(age).unwrap_or(now));
        ctx.prices_hold.note(&league, wait, Instant::now());
        match result {
            // The league was changed meanwhile: neither its prices nor its failure matter now.
            _ if !current => self.refresh_prices(game),
            Ok(index) => {
                ctx.prices = Some(Arc::new(*index));
                self.prices_changed(game, None);
            }
            Err(e) => self.prices_changed(game, Some(e)),
        }
    }

    // ---- Client.txt -------------------------------------------------------------------------

    // Finding, tailing and applying the logs: see `logwatch.rs`.

    // ---- chat and keys ----------------------------------------------------------------------

    fn tap(&mut self, chord: &str, held: Modifiers) {
        let Ok(chord) = Chord::parse(chord) else { return };
        if let Err(e) = self.keys.tap_clean(&chord, held) {
            self.key_error(&e);
        }
    }

    /// Types a line into game chat by pasting it: Enter opens chat, Ctrl+A replaces whatever
    /// channel prefix is there, Ctrl+V pastes, and Enter sends. The line is typed as it is: a
    /// whisper holds the names of other players' items and stash tabs, braces and all.
    pub fn chat(&mut self, text: &str, send: bool) -> bool {
        self.paste("enter", text, send, Modifiers::NONE)
    }

    /// Types one of the player's own chat commands, with `{last}` as the last whisperer and
    /// `{char}` as the character being played.
    fn chat_command(&mut self, text: &str, send: bool, held: Modifiers) -> bool {
        let mut text = text.to_owned();
        if text.contains("{last}") {
            match &self.last_whisper[self.active as usize] {
                Some(name) => text = text.replace("{last}", name),
                None => {
                    self.toast("Nobody has whispered you yet", Tone::Warn, 3);
                    return false;
                }
            }
        }
        if text.contains("{char}") {
            match self.character_name(self.active) {
                Some(name) => text = text.replace("{char}", &name),
                None => {
                    self.toast(format!("Your character is not known yet. Set it under Settings → {}, or level up once.", self.active.label()), Tone::Warn, 5);
                    return false;
                }
            }
        }
        self.paste("enter", &text, send, held)
    }

    /// Opens a text field in the game with `open`, replaces its content with `text` through the
    /// clipboard, and optionally confirms with Enter.
    pub fn paste(&mut self, open: &str, text: &str, confirm: bool, held: Modifiers) -> bool {
        if !self.keys.state().is_usable() || self.clipboard.is_none() {
            self.toast("Cannot type into the game here. Settings → System says what is missing.", Tone::Bad, 5);
            return false;
        }
        // The same line again within moments is one press delivered twice, not a second request
        // (a 0.1.1 test saw /hideout typed twice for one F5): typing it again would reopen chat.
        let line = format!("{open}\u{1f}{text}\u{1f}{confirm}");
        let now = Instant::now();
        if let Some((last, at)) = &self.last_typed
            && *last == line
            && now.saturating_duration_since(*at) < REPEAT_TYPING_WINDOW
        {
            crate::status::log(&format!("ignored a second request to type the same line {} ms after the first", now.saturating_duration_since(*at).as_millis()));
            return false;
        }
        if self.ui.panel_shown() {
            // A click on the panel moved the keyboard to it; give it back before typing.
            self.ui.set_panel_keys(false);
            std::thread::sleep(Duration::from_millis(90));
        }
        let (keys, Some(cb)) = (&mut self.keys, self.clipboard.as_ref()) else { return false };
        let reported = cb.reports_reads();
        let late = if reported && self.paste_reads.wait() { LATE_PASTE_READ } else { Duration::ZERO };
        let chords = [open, "ctrl+a", "ctrl+v", "enter"].map(|c| Chord::parse(c).expect("chord"));
        // How long after Ctrl+V the game read the paste, if that was seen.
        let result = cb.with_restored(|cb| -> sextant_platform::Result<Option<Duration>> {
            cb.set_text(text)?;
            keys.tap_clean(&chords[0], held)?;
            std::thread::sleep(Duration::from_millis(35));
            keys.tap_clean(&chords[1], held)?;
            // Reads from here on are the game's: a clipboard manager reads a new selection at once.
            let reads = cb.reads();
            keys.tap_clean(&chords[2], held)?;
            let pasted = Instant::now();
            std::thread::sleep(Duration::from_millis(35));
            if confirm {
                keys.tap_clean(&chords[3], held)?;
            }
            // The game reads the clipboard when it handles the paste, a frame or two later; one
            // that hitched reads it later still (see `PasteReads`).
            std::thread::sleep(Duration::from_millis(120));
            Ok(cb.wait_for_read_since(reads, late).map(|at| at.saturating_duration_since(pasted)))
        });
        match result {
            Ok(read) => {
                if reported {
                    let first = !self.paste_reads.seen;
                    self.paste_reads.record(read.is_some());
                    match read {
                        // The first, as a measure of this game and desktop, and any that the
                        // usual wait alone would have missed.
                        Some(after) if first || after > Duration::from_millis(150) => {
                            crate::status::log(&format!("the game read a paste {} ms after Ctrl+V", after.as_millis()));
                        }
                        None if !late.is_zero() => crate::status::log(&format!(
                            "the game did not read a paste within {} ms of Ctrl+V{}",
                            (Duration::from_millis(155) + late).as_millis(),
                            if self.paste_reads.wait() { "" } else { "; later pastes will not wait for it" }
                        )),
                        _ => {}
                    }
                }
                // Timed from the end: the typing itself blocks the engine, and a duplicate queued
                // meanwhile is handled right after.
                self.last_typed = Some((line, Instant::now()));
                true
            }
            Err(e) => {
                self.key_error(&e);
                false
            }
        }
    }

    /// Copies the item under the cursor: Ctrl+Alt+C (with mod tiers) first, plain Ctrl+C second.
    /// The player's clipboard is still to be put back: [`Engine::finish_copy`], once the answer
    /// is on screen.
    fn copy_item(&mut self, held: Modifiers) -> (Result<String, String>, Option<CopiedOver>) {
        let timeout = Duration::from_millis(self.cfg.price_check.clipboard_timeout_ms.clamp(100, 3000));
        let advanced = self.cfg.price_check.advanced_copy;
        let restore = self.cfg.price_check.restore_clipboard;
        let (keys, Some(cb)) = (&mut self.keys, self.clipboard.as_ref()) else {
            return (Err("Sextant cannot read the clipboard on this desktop. Settings → System says what is missing.".into()), None);
        };
        // The text, and whether a copy may still be on its way.
        let mut copy = |cb: &Clipboard| -> (Result<String, String>, bool) {
            let attempts: &[&str] = if advanced { &["ctrl+alt+c", "ctrl+c"] } else { &["ctrl+c"] };
            for (i, chord) in attempts.iter().enumerate() {
                let chord = Chord::parse(chord).expect("chord");
                let mark = cb.mark();
                if let Err(e) = keys.tap_clean(&chord, held) {
                    let message = match e {
                        sextant_platform::Error::Timeout(_) => "Release Ctrl/Alt/Shift a little sooner: Sextant waits for modifier keys to be released before pressing Ctrl+C, and timed out.".to_owned(),
                        e => format!("Could not send Ctrl+C: {e}"),
                    };
                    return (Err(message), i > 0);
                }
                if let Some(text) = cb.wait_for_change_since(mark, timeout, |t| !t.trim().is_empty()) {
                    // The game handles the keys in order: an advanced copy answering the plain
                    // key is the first key's late answer, and the plain key's copy follows. A
                    // plain answer means the first key never reached the game (a desktop
                    // shortcut took it), and nothing else is coming.
                    let late = i > 0 && text.lines().any(|l| l.starts_with("{ "));
                    return (Ok(text), late);
                }
            }
            (Err("Nothing was copied. Hover over an item in game and press the hotkey again.".into()), true)
        };
        let was = restore.then(|| cb.remember());
        let (text, late) = copy(cb);
        (text, was.map(|was| CopiedOver { was, late }))
    }

    /// Puts back what the player had on the clipboard before [`Engine::copy_item`].
    fn finish_copy(&self, over: Option<CopiedOver>) {
        let (Some(CopiedOver { was, late }), Some(cb)) = (over, self.clipboard.as_ref()) else { return };
        if late {
            // A game that hitched answers late: restoring before that copy lands would
            // leave the item's text in the player's clipboard.
            let timeout = Duration::from_millis(self.cfg.price_check.clipboard_timeout_ms.clamp(100, 3000));
            cb.wait_until_quiet(timeout, Duration::from_millis(150));
        }
        cb.put_back(was);
    }

    /// The keys of a portal shortcut were physically pressed.
    fn on_shadow_press(&mut self, id: &str) {
        let now = Instant::now();
        let Some(w) = self.watchdog.as_mut() else { return };
        w.poll(now);
        let fall_back = w.should_fall_back(id);
        w.physical(id, now);
        if fall_back && let Some(action) = Action::parse(id) {
            self.on_action(action);
            // Timed from the end: the action blocks the engine, and the portal's activation of
            // the same press waits behind it.
            if let Some(w) = self.watchdog.as_mut() {
                w.fell_back(id, Instant::now());
            }
        }
    }

    fn tick_watchdog(&mut self, now: Instant) {
        let Some(w) = self.watchdog.as_mut() else { return };
        match w.poll(now) {
            sextant_platform::keybinds::PortalHealth::Unconfirmed => {}
            sextant_platform::keybinds::PortalHealth::Healthy => crate::status::ok("hotkeys", "Hotkeys", "Delivered by the GlobalShortcuts portal."),
            sextant_platform::keybinds::PortalHealth::NotDelivering { id, misses } => {
                let name = Action::parse(&id).map(|a| a.describe()).unwrap_or(id);
                crate::status::warn(
                    "hotkeys",
                    "Hotkeys",
                    format!("The keys for “{name}” were pressed {misses} {} and the GlobalShortcuts portal did not deliver them. Sextant is reading them from the input devices instead.", if misses == 1 { "time" } else { "times" }),
                    "On Hyprland the portal needs a “bind = …, global, …” line per hotkey: Settings → System has the lines to paste. Elsewhere check the shortcut in your desktop's keyboard settings, or set Settings → Hotkeys → Backend to Devices.",
                );
            }
        }
    }

    /// A key that could not be sent: said on screen, since the hotkey otherwise just "did nothing".
    fn key_error(&mut self, e: &sextant_platform::Error) {
        match e {
            sextant_platform::Error::Timeout(_) => self.toast("Release Ctrl/Alt/Shift a little sooner: Sextant waits for modifier keys to be released before typing, and timed out.", Tone::Warn, 5),
            e => {
                self.toast(format!("Could not type into the game: {e}"), Tone::Bad, 5);
                self.refresh_backends();
            }
        }
    }

    /// Copies what the key sender and the clipboard say about themselves into the status list.
    fn refresh_backends(&mut self) {
        let keys = self.keys.status();
        report_state("keys", "Sending keys to the game", &keys.backend, &keys.state);
        if let Some(cb) = &self.clipboard {
            let status = cb.status();
            report_state("clipboard", "Clipboard", &status.backend, &status.state);
        }
    }

    fn save_history(&self, game: Game) {
        trade::save_history(game, self.g(game).tracker.history(), self.cfg.trade.history_days);
    }
}

#[cfg(test)]
mod sleep_tests {
    use std::time::{Duration, Instant, SystemTime};

    use super::slept;

    #[test]
    fn time_asleep_is_what_the_timers_clock_missed() {
        let (wall, timer) = (SystemTime::now(), Instant::now());
        let after = |wall_secs: u64, timer_secs: u64| slept((wall, timer), (wall + Duration::from_secs(wall_secs), timer + Duration::from_secs(timer_secs)));
        assert_eq!(after(28_801, 1), Duration::from_secs(28_800), "a night");
        assert_eq!(after(1, 1), Duration::ZERO);
        assert_eq!(after(1, 90), Duration::ZERO, "the clock was put back");
    }
}

#[cfg(test)]
mod click_tests {
    use std::time::{Duration, Instant};

    use super::clicked_away;

    #[test]
    fn only_a_click_made_after_the_panel_showed_closes_it() {
        let shown = Instant::now();
        assert!(clicked_away(shown + Duration::from_millis(400), Some(shown)), "a click in the game later on");
        assert!(!clicked_away(shown - Duration::from_millis(50), Some(shown)), "made while the price check ran");
        assert!(!clicked_away(shown + Duration::from_millis(30), Some(shown)), "the press of a mouse-button hotkey, reported late");
        assert!(!clicked_away(shown + Duration::from_secs(5), None), "no panel was shown");
    }
}

#[cfg(test)]
mod paste_read_tests {
    use super::PasteReads;

    #[test]
    fn a_paste_waits_for_its_read_until_reads_prove_not_to_be_reported() {
        let mut reads = PasteReads::default();
        for _ in 0..PasteReads::GIVE_UP {
            assert!(reads.wait());
            reads.record(false);
        }
        assert!(!reads.wait(), "no read in three pastes: this desktop does not report them");

        let mut reads = PasteReads::default();
        reads.record(false);
        reads.record(true);
        for _ in 0..10 {
            reads.record(false);
        }
        assert!(reads.wait(), "once a read was seen, a missing one is a hitch worth waiting out");
    }
}

#[cfg(test)]
mod focus_tests {
    use super::lost_game_focus;

    #[test]
    fn only_leaving_the_game_closes_panels() {
        assert!(lost_game_focus(true, false), "game → browser");
        assert!(!lost_game_focus(false, false), "terminal retitled, or terminal → browser: a panel opened from there stays");
        assert!(!lost_game_focus(false, true), "back into the game");
        assert!(!lost_game_focus(true, true), "the game window moved");
    }
}

#[cfg(test)]
mod data_tests {
    use std::time::Duration;

    use sextant_core::{Game, GameData, parse_item};

    use super::{data_wanted, lists_changed};

    #[test]
    fn asking_for_newer_lists_waits_for_the_refresh_under_way() {
        let (now, hour) = (Some(Duration::ZERO), Some(Duration::from_secs(3600)));
        assert!(!data_wanted(true, true, now) && !data_wanted(true, false, hour), "they would be downloaded twice");
        assert!(data_wanted(false, true, now), "a copy from disk nobody asked to renew");
        assert!(!data_wanted(false, false, now) && data_wanted(false, false, hour));
    }

    #[test]
    fn someone_with_an_item_open_hears_when_the_lists_change_for_it() {
        let lists = |stats: &[(&str, &str)]| {
            let entries: Vec<String> = stats.iter().map(|(id, text)| format!(r#"{{"id":"explicit.{id}","text":"{text}","type":"explicit"}}"#)).collect();
            let stats = format!(r#"{{"result":[{{"id":"explicit","label":"Explicit","entries":[{}]}}]}}"#, entries.join(","));
            GameData::from_json(Game::Poe1, &stats, r#"{"result":[{"id":"armour","label":"Armour","entries":[{"type":"Astral Plate"}]}]}"#, r#"{"result":[]}"#).unwrap()
        };
        let text = "Item Class: Body Armours\nRarity: Rare\nDoom Shell\nAstral Plate\n--------\nItem Level: 80\n--------\n+50 to maximum Life\nCannot be Frozen";
        let (life, frozen, other) = (("stat_1", "+# to maximum Life"), ("stat_2", "Cannot be Frozen"), ("stat_3", "Something else"));
        let said = |before: &[(&str, &str)], after: &[(&str, &str)]| {
            let (before, after) = (lists(before), lists(after));
            lists_changed(&before, &after, &parse_item(text, Game::Poe1, &before).unwrap())
        };
        assert_eq!(said(&[life], &[life, frozen]).unwrap(), "The trade site lists 1 new modifier; check the item again to search it.");
        assert_eq!(said(&[life], &[life, frozen, other]).unwrap(), "The trade site lists 2 new modifiers; check the item again to search them.");
        // An earlier league's lists: as many as before, but the item's modifier has another id.
        let renamed = said(&[life, frozen], &[("stat_9", life.1), frozen]).unwrap();
        assert!(renamed.contains("have changed"), "{renamed}");
        assert_eq!(said(&[life, frozen], &[life, frozen, other]), None, "nothing about this item");
        assert_eq!(said(&[life], &[life]), None);
    }
}
