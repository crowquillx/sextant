//! The engine: one thread that owns every piece of logic. Hotkeys, the UI, log tailers, the focus
//! watcher and background jobs all post [`Msg`]s; the engine answers by updating overlay state.

mod extra;
mod stash;
pub mod listing;
mod price;
mod trade;
pub mod translate;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use rune::{Align, OverlayPlacement, ScreenEdge};
use sextant_core::{Game, GameData};
use sextant_log::{CampaignProgress, EventKind, LogEvent, LogTailer, LogTime, SessionTracker, TailerOptions, TradeTracker};
use sextant_net::{ClientConfig, DataCache, DataKind, NinjaClient, NinjaTypes, PoePricesClient, PriceIndex, TradeClient};
use sextant_platform::{Binding, Chord, Clipboard, FocusEvent, FocusWatcher, HotkeyEvent, HotkeyListener, KeySender, Modifiers, WheelDirection, WindowInfo};

use crate::action::Action;
use crate::bus::{Bus, Cmd, Msg};
use crate::config::{Config, GameChoice, HotkeyBackend};
use crate::ui::model::Tone;
use crate::ui::panel::PANEL_WIDTH;
use crate::ui::shell::Ui;

pub use price::{Done, spawn};
pub use trade::history_path;

/// Price indexes are refreshed this often while the app runs.
const PRICE_REFRESH: Duration = Duration::from_secs(30 * 60);
/// The inventory panel's width as a fraction of the game window's height (both games).
const INVENTORY_ASPECT: f32 = 0.6155;

fn core_game(g: sextant_platform::Game) -> Game {
    match g {
        sextant_platform::Game::Poe1 => Game::Poe1,
        sextant_platform::Game::Poe2 => Game::Poe2,
    }
}

/// Everything kept per game.
pub struct GameCtx {
    pub game: Game,
    pub client: Arc<TradeClient>,
    pub data: Option<Arc<GameData>>,
    data_loading: bool,
    pub prices: Option<Arc<PriceIndex>>,
    prices_loading: bool,
    prices_at: Option<Instant>,
    pub tracker: TradeTracker,
    pub session: SessionTracker,
    pub campaign: CampaignProgress,
    /// Timestamp of the newest log line, the "now" of log time.
    pub last_log: Option<LogTime>,
    /// Wall-clock moment that line arrived.
    pub last_log_at: Option<Instant>,
    /// When each trade request was first seen (wall clock), by request id.
    pub seen: HashMap<u64, Instant>,
    tailing: bool,
}

impl GameCtx {
    /// How old the price index is.
    pub fn prices_age(&self) -> Option<Duration> {
        self.prices_at.map(|t| t.elapsed())
    }
}

/// One game's searches while the other game is active.
#[derive(Default)]
struct Parked {
    check: Option<price::Check>,
    market: Option<price::Results>,
    market_last: Option<(String, price::Body)>,
    trends_query: (usize, String),
    retry: [Option<Instant>; 2],
}

pub struct Engine {
    rx: Receiver<Msg>,
    pub bus: Bus,
    pub ui: Ui,
    pub cfg: Config,
    keys: Option<Box<dyn KeySender>>,
    clipboard: Option<Clipboard>,
    /// False when no compositor backend can report focus; the game is then assumed focused.
    focus_tracked: bool,
    /// The last game window seen focused (geometry, output).
    window: Option<WindowInfo>,
    in_game: bool,
    /// Master switch (toggle-overlay).
    enabled: bool,
    pub active: Game,
    ctx: [GameCtx; 2],
    cache: Arc<DataCache>,
    ninja: Option<Arc<NinjaClient>>,
    poeprices: Option<Arc<PoePricesClient>>,
    pub generation: u64,
    check: Option<price::Check>,
    market: Option<price::Results>,
    market_generation: u64,
    /// When the trade site lets us search again: price tab, market tab.
    retry: [Option<Instant>; 2],
    last_whisper: Option<String>,
    toast_until: Option<Instant>,
    highlight: Option<(Game, u64)>,
    expanded: Option<(Game, u64)>,
    tailers: Vec<LogTailer>,
    next_locate: Instant,
    /// The Market tab's last search, for "Save".
    market_last: Option<(String, price::Body)>,
    saved: Vec<extra::Saved>,
    icon_loader: Option<extra::IconLoader>,
    icon_pending: std::collections::HashSet<String>,
    /// Market history: category and name filter.
    trends_query: (usize, String),
    secrets: Option<Arc<sextant_net::secrets::SecretStore>>,
    /// The pathofexile.com session, while signed in.
    session: Option<sextant_net::secrets::Secret>,
    telegram_token: Option<sextant_net::secrets::Secret>,
    account_error: String,
    stash_history: Vec<stash::Snapshot>,
    /// Non-empty while the stash is being read.
    stash_progress: String,
    stash_error: String,
    icon_wanted: Vec<(String, String)>,
    /// The other game's searches, kept while it is not the active one.
    parked: Parked,
    _hotkeys: Option<std::thread::JoinHandle<()>>,
}

impl Engine {
    /// Connects to the compositor and starts the helper threads. `portal_hotkeys` says whether
    /// the UI registered the hotkeys with the GlobalShortcuts portal.
    pub fn new(cfg: Config, ui: Ui, bus: Bus, rx: Receiver<Msg>, portal_hotkeys: bool) -> Engine {
        let net = ClientConfig { proxy: cfg.general.proxy.clone().filter(|p| !p.trim().is_empty()), ..ClientConfig::default() };
        let client = |game: Game| {
            let c = TradeClient::new(game, net.clone()).or_else(|e| {
                eprintln!("sextant: network settings rejected ({e}); using defaults");
                TradeClient::new(game, ClientConfig::default())
            });
            Arc::new(c.expect("HTTP client"))
        };
        let icon_loader: Option<extra::IconLoader> = match sextant_net::icons::IconCache::new(Config::cache_dir().join("icons"), &net) {
            Ok(cache) => Some(Arc::new(move |url: &str| cache.get(url).ok())),
            Err(e) => {
                eprintln!("sextant: icons unavailable: {e}");
                None
            }
        };
        let history = |game: Game| -> Vec<sextant_log::CompletedTrade> {
            std::fs::read_to_string(trade::history_path(game)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
        };
        let ctx = Game::ALL.map(|game| GameCtx {
            game,
            client: client(game),
            data: None,
            data_loading: false,
            prices: None,
            prices_loading: false,
            prices_at: None,
            tracker: TradeTracker::with_history(history(game)),
            session: SessionTracker::new(game),
            campaign: CampaignProgress::new(game),
            last_log: None,
            last_log_at: None,
            seen: HashMap::new(),
            tailing: false,
        });

        let keys = match sextant_platform::input::connect() {
            Ok(sel) => {
                eprintln!("sextant: key input via {:?} ({})", sel.backend, sel.reason);
                Some(sel.sender)
            }
            Err(e) => {
                eprintln!("sextant: cannot send keys to the game: {e}");
                None
            }
        };
        let clipboard = Clipboard::connect().map_err(|e| eprintln!("sextant: clipboard unavailable: {e}")).ok();

        let mut focus_tracked = false;
        let mut window = None;
        match FocusWatcher::spawn() {
            Ok(watcher) => {
                focus_tracked = !watcher.is_assumed();
                eprintln!("sextant: focus tracking via {:?} ({})", watcher.backend(), watcher.reason());
                window = watcher.current().filter(|w| w.game().is_some());
                let bus = bus.clone();
                std::thread::Builder::new()
                    .name("sextant-focus".into())
                    .spawn(move || {
                        while let Ok(ev) = watcher.recv() {
                            let lost = matches!(ev, FocusEvent::Lost(_));
                            bus.post(Msg::Focus(ev));
                            if lost {
                                break;
                            }
                        }
                    })
                    .ok();
            }
            Err(e) => eprintln!("sextant: focus tracking unavailable: {e}"),
        }

        let active = match cfg.general.game {
            GameChoice::Poe1 => Game::Poe1,
            GameChoice::Poe2 => Game::Poe2,
            GameChoice::Auto => window.as_ref().and_then(|w| w.game()).map(core_game).unwrap_or(Game::Poe1),
        };
        let cache = Arc::new(DataCache::new(Config::cache_dir()));
        let in_game = !focus_tracked || window.is_some();
        let mut engine = Engine {
            rx,
            bus,
            ui,
            keys,
            clipboard,
            focus_tracked,
            window,
            in_game,
            enabled: true,
            active,
            ctx,
            cache,
            ninja: NinjaClient::new(&net).ok().map(Arc::new),
            poeprices: PoePricesClient::new(&net).ok().map(Arc::new),
            generation: 0,
            check: None,
            market: None,
            market_generation: 0,
            retry: [None, None],
            last_whisper: None,
            toast_until: None,
            highlight: None,
            expanded: None,
            tailers: Vec::new(),
            next_locate: Instant::now(),
            market_last: None,
            saved: extra::load_saved(),
            icon_loader,
            icon_pending: Default::default(),
            trends_query: (0, String::new()),
            secrets: None,
            session: None,
            telegram_token: None,
            account_error: String::new(),
            stash_history: stash::load_history(),
            stash_progress: String::new(),
            stash_error: String::new(),
            icon_wanted: Vec::new(),
            parked: Parked::default(),
            _hotkeys: None,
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
    fn spawn_evdev(&self, portal_hotkeys: bool) -> Option<std::thread::JoinHandle<()>> {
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
                    Err(e) => eprintln!("sextant: hotkey “{chord}” for {}: {e}", action.id()),
                }
            }
        }
        if self.cfg.hotkeys.stash_scroll && self.cfg.hotkeys.backend != HotkeyBackend::None {
            bindings.push((Action::StashTabPrev.id(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Up }));
            bindings.push((Action::StashTabNext.id(), Binding::Wheel { mods: Modifiers::CTRL, direction: WheelDirection::Down }));
        }
        if bindings.is_empty() || !sextant_platform::hotkeys::can_read_input_devices() {
            if want_keys && !bindings.is_empty() {
                eprintln!("sextant: no hotkey backend: the GlobalShortcuts portal is missing and {}", sextant_platform::hotkeys::INPUT_GROUP_HINT);
            }
            return None;
        }
        let listener = HotkeyListener::spawn(bindings).map_err(|e| eprintln!("sextant: evdev hotkeys unavailable: {e}")).ok()?;
        eprintln!("sextant: evdev hotkeys on {} device(s){}", listener.device_count(), if want_keys { "" } else { " (stash scrolling only)" });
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
        self.ensure_data(self.active);
        self.refresh_prices(self.active);
        self.locate_logs();
        self.refresh_trades();
        self.refresh_hud();
        self.sync_game();
        self.open_secrets();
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
        }
        self.save_history(Game::Poe1);
        self.save_history(Game::Poe2);
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(cmd) => self.on_cmd(cmd),
            Msg::Log(ev) => self.on_log(ev),
            Msg::Focus(ev) => self.on_focus(ev),
            Msg::Hotkey(HotkeyEvent::Pressed { id }) => {
                if let Some(action) = Action::parse(&id) {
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
            Msg::Done(done) => self.on_done(done),
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Action(action) => self.on_action(action),
            Cmd::Search { generation, edits } => self.search(generation, edits),
            Cmd::Profile { generation, profile } => self.set_profile(generation, profile),
            Cmd::LoadMore { generation } => self.load_more(generation),
            Cmd::Whisper { generation, listing } => self.whisper(generation, listing),
            Cmd::OpenTradeSite { generation } => self.open_trade_site(generation),
            Cmd::OpenUrl(url) => self.ui.open_url(url),
            Cmd::MarketSearch { text } => self.market_search(text),
            Cmd::Exchange { have, want } => self.market_exchange(have, want),
            Cmd::CheckText(text) => self.check_text(text),
            Cmd::PanelKeys(on) => self.ui.set_panel_keys(on),
            Cmd::PanelClosed => self.close_panel(),
            Cmd::Trade { id, op } => self.trade_op(self.active, id, op),
            Cmd::ConfigChanged(cfg) => self.set_config(*cfg),
            Cmd::Guide(step) => {
                let c = &mut self.g_mut(self.active).campaign;
                if step < 0 { c.back() } else { c.advance() }
                self.refresh_hud();
            }
            Cmd::SetGame(poe2) => self.set_game(poe2),
            Cmd::Trends { category, filter } => self.trends(category, filter),
            Cmd::SaveSearch { market } => self.save_search(market),
            Cmd::RunSaved(id) => self.run_saved(id),
            Cmd::DeleteSaved(id) => self.delete_saved(id),
            Cmd::StashOpen => self.stash_open(),
            Cmd::StashRefresh => self.stash_refresh(),
            Cmd::SignIn { account, session } => self.sign_in(account, session),
            Cmd::SignOut => self.sign_out(),
            Cmd::ForgetTelegram => self.forget_telegram(),
            Cmd::ShowTab(tab) => self.show_tab(&tab),
            Cmd::Shutdown => {}
        }
    }

    /// Whether hotkeys that act on the game should run right now.
    fn game_focused(&self) -> bool {
        !self.cfg.general.require_game_focus || !self.focus_tracked || self.in_game
    }

    fn on_action(&mut self, action: Action) {
        if matches!(action, Action::ToggleOverlay) {
            self.enabled = !self.enabled;
            self.toast(if self.enabled { "Overlays on" } else { "Overlays off" }, Tone::Neutral, 2);
            if !self.enabled {
                self.close_panel();
            }
            self.refresh_visibility();
            return;
        }
        if action.needs_game_focus() && !self.game_focused() {
            return;
        }
        // The hotkey's own modifiers are still physically held while we send keys.
        let held = self.cfg.chord_for(&action).and_then(|c| Chord::parse(c).ok()).map(|c| c.mods).unwrap_or(Modifiers::NONE);
        match action {
            Action::PriceCheck | Action::Inspect | Action::Wiki | Action::PoeDb | Action::StashSearch => self.item_action(action, held),
            Action::Market => self.open_market(),
            Action::Dismiss => {
                if self.ui.panel_shown() {
                    self.close_panel();
                } else if self.highlight.take().is_some() {
                    self.refresh_grid();
                }
            }
            Action::Settings => self.ui.open_settings(),
            Action::SwitchGame => self.set_game(self.active == Game::Poe1),
            Action::ToggleHud => {
                let on = !(self.cfg.hud.guide || self.cfg.hud.session);
                self.cfg.hud.guide = on;
                self.cfg.hud.session = on;
                self.save_config();
                self.refresh_hud();
            }
            Action::GuideNext => self.on_cmd(Cmd::Guide(1)),
            Action::GuidePrev => self.on_cmd(Cmd::Guide(-1)),
            Action::StashTabPrev => self.tap("left", Modifiers::NONE),
            Action::StashTabNext => self.tap("right", Modifiers::NONE),
            Action::TradeInvite | Action::TradeStart | Action::TradeThanks | Action::TradeStillInterested | Action::TradeDismiss => self.trade_action(&action),
            Action::Command(id) => {
                if let Some(cmd) = self.cfg.command(&id).cloned() {
                    self.chat_held(&cmd.text, cmd.send, held);
                }
            }
            Action::Quit => {
                self.bus.send(Cmd::Shutdown);
                self.ui.quit();
            }
            Action::ToggleOverlay => {}
        }
    }

    fn on_focus(&mut self, ev: FocusEvent) {
        match ev {
            FocusEvent::Changed(Some(w)) => match w.game().map(core_game).filter(|g| self.plays(*g)) {
                Some(game) => {
                    let moved = self.window.as_ref().map(|old| (old.geometry, &old.output)) != Some((w.geometry, &w.output));
                    self.ui.target_output(w.output.as_deref());
                    self.window = Some(w);
                    self.in_game = true;
                    if self.cfg.general.game == GameChoice::Auto && game != self.active {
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
                None => {
                    self.in_game = false;
                    if self.cfg.general.require_game_focus {
                        self.close_panel();
                    }
                }
            },
            // No focused toplevel: a layer surface (ours, after a click) or an empty workspace.
            FocusEvent::Changed(None) => {}
            FocusEvent::Lost(reason) => {
                eprintln!("sextant: focus tracking stopped ({reason}); assuming the game is focused");
                self.focus_tracked = false;
            }
        }
        self.refresh_visibility();
    }

    fn set_active(&mut self, game: Game) {
        if game != self.active {
            self.swap_workspace();
        }
        self.active = game;
        self.ensure_data(game);
        self.refresh_prices(game);
        self.refresh_trades();
        self.refresh_hud();
        self.sync_game();
    }

    /// The game window on its output, in points: x, y, width, height.
    pub fn game_rect(&self) -> Option<[f32; 4]> {
        let w = self.window.as_ref()?;
        let r = w.geometry_on_output().or(w.output_geometry.map(|o| sextant_platform::Rect { x: 0, y: 0, ..o }))?;
        (r.width > 0 && r.height > 0).then_some([r.x as f32, r.y as f32, r.width as f32, r.height as f32])
    }

    /// Where the price panel goes: beside the inventory, where it hides nothing the player needs.
    fn panel_placement(&self) -> OverlayPlacement {
        match self.game_rect() {
            Some([x, y, w, h]) => {
                let margin = (h * 0.03).max(12.0);
                let height = (h - 2.0 * margin).clamp(320.0, 980.0);
                let px = match self.cfg.price_check.panel_side.as_str() {
                    "left" => x + margin,
                    "right" => x + w - PANEL_WIDTH - margin,
                    _ => (x + w - INVENTORY_ASPECT * h - PANEL_WIDTH - 12.0).max(x + margin),
                };
                OverlayPlacement::Rect { x: px, y: y + margin, width: PANEL_WIDTH, height }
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

    /// Applies the focus and master-switch state to the always-on overlays.
    fn refresh_visibility(&mut self) {
        let visible = self.enabled && self.game_focused();
        let active = self.active;
        let cards = self.cfg.trade.notifications && self.g(active).tracker.requests().iter().any(|r| self.trade_wanted(r));
        self.ui.set_trades_visible(visible && cards);
        self.ui.set_hud_visible(visible && (self.cfg.hud.guide || self.cfg.hud.session));
        self.ui.set_grid_visible(visible && self.highlight.is_some_and(|(g, _)| g == active));
        if !visible {
            self.ui.hide_panel();
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, tone: Tone, secs: u64) {
        self.ui.show_toast(text.into(), tone, false);
        self.toast_until = Some(Instant::now() + Duration::from_secs(secs));
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.toast_until.is_some_and(|t| now >= t) {
            self.toast_until = None;
            self.ui.hide_toast();
        }
        self.tick_retry(now);
        self.tick_trades(now);
        if self.cfg.hud.guide || self.cfg.hud.session {
            self.refresh_hud();
        }
        if now >= self.next_locate {
            self.locate_logs();
        }
        let active = self.active;
        if self.g(active).prices_at.is_some_and(|t| now.duration_since(t) > PRICE_REFRESH) {
            self.refresh_prices(active);
        }
    }

    // ---- configuration ----------------------------------------------------------------------

    fn save_config(&mut self) {
        if let Err(e) = self.cfg.save() {
            eprintln!("sextant: cannot save the configuration: {e}");
        }
        let cfg = self.cfg.clone();
        self.ui.update_settings(move |s| s.set_config(cfg));
    }

    fn set_config(&mut self, mut cfg: Config) {
        cfg.sanitize();
        let leagues_changed = cfg.leagues != self.cfg.leagues;
        let logs_changed = cfg.general.poe1_log != self.cfg.general.poe1_log || cfg.general.poe2_log != self.cfg.general.poe2_log;
        let game_changed = cfg.general.game != self.cfg.general.game;
        self.cfg = cfg;
        if let Err(e) = self.cfg.save() {
            self.toast(format!("Cannot save settings: {e}"), Tone::Bad, 5);
        }
        if game_changed {
            match self.cfg.general.game {
                GameChoice::Poe1 => self.set_active(Game::Poe1),
                GameChoice::Poe2 => self.set_active(Game::Poe2),
                GameChoice::Auto => {}
            }
            // A game that was turned off stops being watched; one turned on starts.
            self.tailers.clear();
            for game in Game::ALL {
                self.g_mut(game).tailing = false;
            }
            self.locate_logs();
        }
        if leagues_changed {
            for game in Game::ALL {
                self.g_mut(game).prices = None;
                self.g_mut(game).prices_at = None;
            }
            self.refresh_prices(self.active);
        }
        if logs_changed {
            self.tailers.clear();
            for game in Game::ALL {
                self.g_mut(game).tailing = false;
            }
            self.locate_logs();
        }
        self.apply_config();
        self.refresh_trades();
        self.refresh_hud();
        self.adopt_telegram_token();
        self.push_account();
        self.sync_game();
    }

    /// Pushes the look-and-feel settings into every view.
    fn apply_config(&mut self) {
        let opacity = self.cfg.general.opacity;
        let (game, league) = (self.active, self.league(self.active));
        self.ui.update_panel(move |s| {
            s.opacity = opacity;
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
        let color = rune::color::hex(&self.cfg.stash.highlight_color);
        self.ui.update_grid(move |s| {
            if let Some(c) = color {
                s.color = c;
            }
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
        ctx.data_loading = true;
        let (client, cache, bus) = (ctx.client.clone(), self.cache.clone(), self.bus.clone());
        price::spawn("data", move || {
            let load = || -> Result<(GameData, bool), String> {
                let stats = cache.trade_data(&client, DataKind::Stats).map_err(|e| e.to_string())?;
                let items = cache.trade_data(&client, DataKind::Items).map_err(|e| e.to_string())?;
                let statics = cache.trade_data(&client, DataKind::Static).map_err(|e| e.to_string())?;
                let stale = stats.stale || items.stale || statics.stale;
                let data = GameData::from_json(game, &stats.body, &items.body, &statics.body).map_err(|e| e.to_string())?;
                Ok((data, stale))
            };
            bus.post(Msg::Done(Done::Data { game, result: load().map(|(d, stale)| (Box::new(d), stale)) }));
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
        let Some(ninja) = self.ninja.clone() else { return };
        let ctx = self.g_mut(game);
        if ctx.prices_loading {
            return;
        }
        ctx.prices_loading = true;
        let (cache, bus) = (self.cache.clone(), self.bus.clone());
        price::spawn("prices", move || {
            let result = ninja.price_index_cached(&cache, game, &league, &NinjaTypes::defaults(game)).map(|(index, _)| Box::new(index)).map_err(|e| e.to_string());
            bus.post(Msg::Done(Done::Prices { game, league, result }));
        });
    }

    fn on_data(&mut self, game: Game, result: Result<(Box<GameData>, bool), String>) {
        self.g_mut(game).data_loading = false;
        match result {
            Ok((data, stale)) => {
                self.g_mut(game).data = Some(Arc::new(*data));
                if game == self.active {
                    self.preload_icons();
                }
                if stale {
                    self.toast("Offline: using cached game data", Tone::Warn, 4);
                }
            }
            Err(e) => {
                eprintln!("sextant: loading {} trade data failed: {e}", game.label());
                self.toast(format!("Could not load {} trade data: {e}", game.label()), Tone::Bad, 6);
            }
        }
    }

    fn on_prices(&mut self, game: Game, league: String, result: Result<Box<PriceIndex>, String>) {
        let current = self.league(game) == league;
        let ctx = self.g_mut(game);
        ctx.prices_loading = false;
        ctx.prices_at = Some(Instant::now());
        match result {
            Ok(index) if current => {
                ctx.prices = Some(Arc::new(*index));
                if game == self.active {
                    self.refresh_trends();
                }
            }
            Ok(_) => self.refresh_prices(game),
            Err(e) => eprintln!("sextant: poe.ninja prices for {} ({league}) unavailable: {e}", game.label()),
        }
    }

    // ---- Client.txt -------------------------------------------------------------------------

    /// Finds each game's Client.txt and starts tailing it. Retried while a game has none (the
    /// game may be installed or first launched later).
    fn locate_logs(&mut self) {
        self.next_locate = Instant::now() + Duration::from_secs(30);
        let mut overrides = Vec::new();
        if let Some(p) = &self.cfg.general.poe1_log {
            overrides.push((Game::Poe1, p.clone()));
        }
        if let Some(p) = &self.cfg.general.poe2_log {
            overrides.push((Game::Poe2, p.clone()));
        }
        if Game::ALL.iter().all(|g| self.g(*g).tailing || !self.plays(*g)) {
            return;
        }
        for loc in sextant_log::locate_logs_with(&overrides) {
            if !loc.exists || self.g(loc.game).tailing || !self.plays(loc.game) {
                continue;
            }
            match LogTailer::spawn(&loc.path, loc.game, TailerOptions::default()) {
                Ok((tailer, events)) => {
                    eprintln!("sextant: watching {} ({})", loc.path.display(), loc.game.label());
                    self.g_mut(loc.game).tailing = true;
                    self.tailers.push(tailer);
                    let bus = self.bus.clone();
                    std::thread::Builder::new()
                        .name("sextant-log".into())
                        .spawn(move || {
                            while let Ok(ev) = events.recv() {
                                bus.post(Msg::Log(ev));
                            }
                        })
                        .ok();
                }
                Err(e) => eprintln!("sextant: cannot watch {}: {e}", loc.path.display()),
            }
        }
    }

    fn on_log(&mut self, ev: LogEvent) {
        let game = ev.game;
        if !self.plays(game) {
            return;
        }
        if !self.focus_tracked && self.cfg.general.game == GameChoice::Auto && game != self.active {
            // Without focus tracking, the game that is writing its log is the one being played.
            self.set_active(game);
        }
        if let EventKind::WhisperFrom { player, .. } = &ev.kind {
            self.last_whisper = Some(player.clone());
        }
        let ctx = self.g_mut(game);
        ctx.last_log = Some(ev.time);
        ctx.last_log_at = Some(Instant::now());
        ctx.session.feed(&ev);
        let stepped = ctx.campaign.feed(&ev);
        let change = ctx.tracker.feed(&ev);
        if let Some(change) = change {
            self.on_trade_change(game, change);
        }
        if stepped || matches!(ev.kind, EventKind::AreaEntered { .. } | EventKind::Death { .. } | EventKind::LevelUp { .. }) {
            self.refresh_hud();
        }
    }

    // ---- chat and keys ----------------------------------------------------------------------

    fn tap(&mut self, chord: &str, held: Modifiers) {
        let (Some(keys), Ok(chord)) = (self.keys.as_mut(), Chord::parse(chord)) else { return };
        if let Err(e) = keys.tap_clean(&chord, held) {
            eprintln!("sextant: key injection failed: {e}");
        }
    }

    pub fn chat(&mut self, text: &str, send: bool) -> bool {
        self.chat_held(text, send, Modifiers::NONE)
    }

    /// Types a line into game chat by pasting it: Enter opens chat, Ctrl+A replaces whatever
    /// channel prefix is there, Ctrl+V pastes, and Enter sends. `{last}` is the last whisperer.
    pub fn chat_held(&mut self, text: &str, send: bool, held: Modifiers) -> bool {
        let mut text = text.to_owned();
        if text.contains("{last}") {
            match &self.last_whisper {
                Some(name) => text = text.replace("{last}", name),
                None => {
                    self.toast("Nobody has whispered you yet", Tone::Warn, 3);
                    return false;
                }
            }
        }
        self.paste("enter", &text, send, held)
    }

    /// Opens a text field in the game with `open`, replaces its content with `text` through the
    /// clipboard, and optionally confirms with Enter.
    pub fn paste(&mut self, open: &str, text: &str, confirm: bool, held: Modifiers) -> bool {
        if self.keys.is_none() || self.clipboard.is_none() {
            self.toast("Cannot type into the game here: run `sextant doctor`", Tone::Bad, 5);
            return false;
        }
        if self.ui.panel_shown() {
            // A click on the panel moved the keyboard to it; give it back before typing.
            self.ui.set_panel_keys(false);
            std::thread::sleep(Duration::from_millis(90));
        }
        let (Some(keys), Some(cb)) = (self.keys.as_mut(), self.clipboard.as_ref()) else { return false };
        let chords = [open, "ctrl+a", "ctrl+v", "enter"].map(|c| Chord::parse(c).expect("chord"));
        let result = cb.with_restored(|cb| -> sextant_platform::Result<()> {
            cb.set_text(text)?;
            keys.tap_clean(&chords[0], held)?;
            std::thread::sleep(Duration::from_millis(35));
            keys.tap_clean(&chords[1], held)?;
            keys.tap_clean(&chords[2], held)?;
            std::thread::sleep(Duration::from_millis(35));
            if confirm {
                keys.tap_clean(&chords[3], held)?;
            }
            // The game reads the clipboard when it handles the paste, a frame or two later.
            std::thread::sleep(Duration::from_millis(120));
            Ok(())
        });
        match result {
            Ok(()) => true,
            Err(e) => {
                self.toast(format!("Could not type into the game: {e}"), Tone::Bad, 5);
                false
            }
        }
    }

    /// Copies the item under the cursor: Ctrl+Alt+C (with mod tiers) first, plain Ctrl+C second.
    fn copy_item(&mut self, held: Modifiers) -> Result<String, String> {
        let timeout = Duration::from_millis(self.cfg.price_check.clipboard_timeout_ms.clamp(100, 3000));
        let advanced = self.cfg.price_check.advanced_copy;
        let restore = self.cfg.price_check.restore_clipboard;
        let (Some(keys), Some(cb)) = (self.keys.as_mut(), self.clipboard.as_ref()) else {
            return Err("Sextant cannot send keys or read the clipboard on this compositor. Run `sextant doctor` for details.".into());
        };
        let mut copy = |cb: &Clipboard| -> Result<String, String> {
            let attempts: &[&str] = if advanced { &["ctrl+alt+c", "ctrl+c"] } else { &["ctrl+c"] };
            for chord in attempts {
                let chord = Chord::parse(chord).expect("chord");
                let mark = cb.mark();
                keys.tap_clean(&chord, held).map_err(|e| format!("Could not send the copy key: {e}"))?;
                if let Some(text) = cb.wait_for_change_since(mark, timeout, |t| !t.trim().is_empty()) {
                    return Ok(text);
                }
            }
            Err("Nothing was copied. Hover an item in the game and press the hotkey again.".into())
        };
        if restore { cb.with_restored(|cb| copy(cb)) } else { copy(cb) }
    }

    fn save_history(&self, game: Game) {
        trade::save_history(game, self.g(game).tracker.history(), self.cfg.trade.history_days);
    }
}
