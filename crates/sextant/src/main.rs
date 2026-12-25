mod action;
mod bus;
mod config;
mod desktop;
mod engine;
mod install;
mod ipc;
mod mcp;
mod os;
mod pob;
mod recover;
mod status;
mod store;
mod ui;
#[cfg(test)]
mod winres;

use std::sync::mpsc::channel;

use rune::{
    Align, App, AppSpec, ContentSizing, KeyPolicy, OverlayInput, OverlayOptions, OverlayPlacement, OverlaySpec, RunOptions, ScreenEdge, Tray, TrayEvent, TrayIcon, TrayItem,
    TraySpec, Tx, WaylandLayer, WindowSpec,
};
use sextant_platform::umbriel::{ConfigRequest, FallbackKeybind, ShortcutOverride};
use sextant_platform::{Capabilities, Chord};

use action::Action;
use bus::{Bus, Cmd};
use config::{APP_ID, Config, HotkeyBackend};
use ui::settings::SettingsState;
use ui::shell::{self, Ui};
use ui::{grid, hud, panel, settings, trades};

#[cfg(windows)]
const HELP: &str = "\
Sextant: a Path of Exile 1 & 2 overlay for Windows.

Usage: sextant [command]

  (no command)          start the overlay
  trigger <action>      run an action in the running instance (for other hotkey tools)
  actions               list actions and their hotkeys
  settings              open the settings window
  show <view>           open market, history, build, tree, tools, guide, session, trades,
                        stash, sales or account
  game <1|2>            switch between Path of Exile 1 and 2
  check [file]          price check item text from a file or stdin, as if copied in game
  mcp                   serve Sextant's checks to an AI assistant (Model Context Protocol)
  pob find | check      find Path of Building, or compare an item with a build in it
  doctor                report what works on this PC (elevation, fullscreen, hooks)
  install [--autostart] add a Start Menu shortcut (and start Sextant when you sign in)
  install --root-setup  explain what can block keys and overlays (nothing to install)
  uninstall             remove the shortcut and the sign-in entry (settings are kept)
  history [poe1|poe2]   print completed trades as CSV
  quit                  stop the running instance
  preview <view>        render one overlay as a window with sample data (development)
";

#[cfg(not(windows))]
const HELP: &str = "\
Sextant: a Path of Exile 1 & 2 overlay for Wayland.

Usage: sextant [command]

  (no command)          start the overlay
  trigger <action>      run an action in the running instance (for compositor keybinds)
  actions               list actions and their hotkeys
  settings              open the settings window
  show <view>           open market, history, build, tree, tools, guide, session, trades,
                        stash, sales or account
  game <1|2>            switch between Path of Exile 1 and 2
  check [file]          price check item text from a file or stdin, as if copied in game
  mcp                   serve Sextant's checks to an AI assistant (Model Context Protocol)
  pob find | check      find Path of Building, or compare an item with a build in it
  doctor                report what this compositor supports
  install [--autostart] add Sextant to the application menu (and to session start)
  install --root-setup  print the optional one-time system setup for key sending
  uninstall             remove the menu and autostart entries (settings are kept)
  umbriel-config        print optional additions for Umbriel's configuration
  history [poe1|poe2]   print completed trades as CSV
  quit                  stop the running instance
  preview <view>        render one overlay as a window with sample data (development)
";

fn main() {
    // Path of Building's worker process: nothing of the overlay is set up for it.
    if std::env::args_os().nth(1).is_some_and(|a| a == "pob-worker") {
        std::process::exit(sextant_pob::worker::run(std::env::args_os().skip(2)));
    }
    ui::theme::load_fonts();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        None | Some("run") => run(),
        Some("preview") => {
            let view = args.get(1).cloned().unwrap_or_default();
            let rest = args.split_off(2.min(args.len()));
            ui::preview::run(&view, rest).map_err(|e| eprintln!("sextant: {e}")).map_or(2, |()| 0)
        }
        Some("trigger") => match args.get(1) {
            Some(action) => remote(&format!("trigger {action}")),
            None => {
                eprintln!("sextant: trigger needs an action (see `sextant actions`)");
                2
            }
        },
        Some("settings") => remote("trigger settings"),
        Some("quit") => remote("quit"),
        Some(verb @ ("show" | "game")) => remote(&format!("{verb} {}", args.get(1).map(String::as_str).unwrap_or(""))),
        Some("check") => check(args.get(1)),
        Some("mcp") => mcp::run(),
        Some("pob") => pob::cli(&args[1..]),
        Some("actions") => {
            let (cfg, _) = Config::load();
            let mut all: Vec<Action> = Action::BUILTIN.to_vec();
            all.extend(cfg.commands.iter().map(|c| Action::Command(c.id.clone())));
            for a in all {
                println!("{:<26} {:<12} {}", a.id(), cfg.chord_for(&a).unwrap_or("-"), a.describe());
            }
            0
        }
        Some("doctor") => {
            println!("{}", Capabilities::detect().report());
            0
        }
        Some("umbriel-config") => {
            print!("{}", umbriel_config(&Config::load().0));
            0
        }
        Some("history") => history(args.get(1).map(String::as_str)),
        Some("install") => install::cli(&args[1..], false),
        Some("uninstall") => install::cli(&[], true),
        Some("-V" | "--version" | "version") => {
            println!("sextant {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("-h" | "--help" | "help") => {
            print!("{HELP}");
            0
        }
        Some(other) => {
            eprintln!("sextant: unknown command “{other}”\n\n{HELP}");
            2
        }
    };
    std::process::exit(code);
}

/// Sends a command to the running instance.
fn remote(line: &str) -> i32 {
    match ipc::send(line) {
        Ok(reply) if reply == "ok" => 0,
        Ok(reply) => {
            eprintln!("sextant: {}", reply.strip_prefix("error: ").unwrap_or(&reply));
            1
        }
        Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
            eprintln!("sextant: the running Sextant did not answer in time");
            1
        }
        Err(_) => {
            eprintln!("sextant: not running (start it with `sextant`)");
            1
        }
    }
}

fn check(file: Option<&String>) -> i32 {
    let path = match file {
        Some(f) => match std::fs::canonicalize(f) {
            // Checked here too, so what the running instance would refuse is said plainly.
            Ok(p) => match ipc::read_check_file(&p) {
                Ok(_) => p,
                Err(e) => {
                    eprintln!("sextant: {e}");
                    return 2;
                }
            },
            Err(e) => {
                eprintln!("sextant: {f}: {e}");
                return 2;
            }
        },
        None => {
            let mut text = String::new();
            let read = std::io::Read::read_to_string(&mut std::io::Read::take(std::io::stdin(), ipc::CHECK_MAX_BYTES + 1), &mut text);
            if read.is_err() || text.trim().is_empty() {
                eprintln!("sextant: no item text on stdin");
                return 2;
            }
            if text.len() as u64 > ipc::CHECK_MAX_BYTES {
                eprintln!("sextant: what came on stdin is too large to be copied item text");
                return 2;
            }
            // The running instance reads the file before it answers, so it can go right after.
            let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let path = dir.join(format!("sextant-check-{}.txt", std::process::id()));
            if let Err(e) = config::write_private(&path, text.as_bytes()) {
                eprintln!("sextant: {e}");
                return 2;
            }
            let code = remote(&format!("check {}", path.display()));
            let _ = std::fs::remove_file(&path);
            return code;
        }
    };
    remote(&format!("check {}", path.display()))
}

fn history(game: Option<&str>) -> i32 {
    let games: &[sextant_core::Game] = match game {
        Some("poe1") => &[sextant_core::Game::Poe1],
        Some("poe2") => &[sextant_core::Game::Poe2],
        None => &sextant_core::Game::ALL,
        Some(other) => {
            eprintln!("sextant: unknown game “{other}” (poe1 or poe2)");
            return 2;
        }
    };
    let mut all: Vec<sextant_log::CompletedTrade> = Vec::new();
    let mut code = 0;
    for g in games {
        let path = engine::history_path(*g);
        let read = match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(text) if text.trim().is_empty() => continue,
            Ok(text) => serde_json::from_str::<Vec<sextant_log::CompletedTrade>>(&text).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        // A file that cannot be read is said so, not printed as a history with no trades.
        match read {
            Ok(trades) => all.extend(trades),
            Err(e) => {
                eprintln!("sextant: {}: {e}", path.display());
                code = 1;
            }
        }
    }
    print!("{}", sextant_log::to_csv(&all));
    code
}

/// Optional Umbriel configuration: shortcut overrides, layer rules and CLI keybind fallbacks.
pub fn umbriel_config(cfg: &Config) -> String {
    let bound: Vec<(Action, Chord)> = cfg.bound_actions().into_iter().filter_map(|(a, c)| Some((a, Chord::parse(&c).ok()?))).collect();
    sextant_platform::umbriel::generate_config(&ConfigRequest {
        app_id: APP_ID.into(),
        shortcuts: bound.iter().map(|(a, c)| ShortcutOverride::new(a.id(), *c)).collect(),
        fallback_keybinds: bound.iter().map(|(a, c)| FallbackKeybind::new(*c, a.id())).collect(),
        fallback_keybinds_active: cfg.hotkeys.backend == HotkeyBackend::None,
        cli: "sextant".into(),
        layer_namespace: "sextant-.*".into(),
        game_window_rule: true,
    })
}

/// Set by the first portal shortcut that arrives. Until then nobody knows whether the compositor
/// really delivers them: some portals accept the registration and leave the key binding to the
/// user's compositor configuration.
static PORTAL_FIRED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One portal shortcut handler per slot: the portal wants plain function pointers, so the
/// slot number is baked into the type and the action is looked up at press time.
fn slot<const N: usize>(s: &mut SettingsState, _: &mut Tx) {
    if !PORTAL_FIRED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        status::ok("hotkeys", "Hotkeys", format!("Delivered by {}.", desktop::SYSTEM_HOTKEYS));
    }
    if let Some(action) = s.slots.get(N) {
        s.bus.send(Cmd::Portal(action.clone()));
    }
}

macro_rules! slots {
    ($($n:literal)*) => { [$(slot::<$n> as fn(&mut SettingsState, &mut Tx)),*] };
}

const SLOTS: [fn(&mut SettingsState, &mut Tx); 48] = slots!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23
    24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
);

/// The tray icon, once it is up.
static TRAY: std::sync::OnceLock<Tray> = std::sync::OnceLock::new();

/// The tray's menu. A switch between the games only for someone who asked for both;
/// otherwise the game being played is the only one there is.
fn tray_menu(game: config::GameChoice) -> Vec<TrayItem> {
    let mut menu = vec![
        TrayItem::action("settings", "Settings"),
        TrayItem::action("toggle-overlay", "Show or hide all overlays"),
        TrayItem::action("market", "Market search"),
        TrayItem::action("build", "Build"),
        TrayItem::action("tree", "Passive tree"),
        TrayItem::action("tools", "Tools"),
    ];
    if game == config::GameChoice::Both {
        menu.extend([TrayItem::Separator, TrayItem::action("game:poe1", "Path of Exile"), TrayItem::action("game:poe2", "Path of Exile 2")]);
    }
    menu.extend([TrayItem::Separator, TrayItem::action("quit", "Quit")]);
    menu
}

/// Gives the tray the menu for the games chosen now (Settings → General → Games).
pub(crate) fn follow_games_in_tray(game: config::GameChoice) {
    if let Some(tray) = TRAY.get() {
        tray.set_menu(tray_menu(game));
    }
}

/// A gold compass point on transparency, for the tray.
fn tray_icon() -> TrayIcon {
    const N: u32 = 32;
    let mut px = vec![0u8; (N * N * 4) as usize];
    let c = (N as f32 - 1.0) / 2.0;
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = ((x as f32 - c).abs(), (y as f32 - c).abs());
            // A four-pointed star: the astroid |x|^(2/3) + |y|^(2/3) <= r^(2/3).
            let inside = dx.powf(0.66) + dy.powf(0.66) <= 14.5f32.powf(0.66);
            let ring = ((dx * dx + dy * dy).sqrt() - 7.0).abs() < 1.2;
            if inside || ring {
                let i = ((y * N + x) * 4) as usize;
                px[i..i + 4].copy_from_slice(&[0xE6, 0xB4, 0x50, 0xFF]);
            }
        }
    }
    TrayIcon::rgba(N, N, px)
}

fn run() -> i32 {
    if ipc::send("ping").is_ok() {
        eprintln!("sextant: already running; opening Settings");
        return remote("trigger settings");
    }
    // Started from the Start Menu or at sign-in: close the console window Windows opened.
    #[cfg(windows)]
    os::win::detach_own_console();
    // What libwayland and the toolkit print goes to stderr only; keep it in the log too.
    recover::tee_stderr();
    let restarted = std::env::var(recover::RESTARTS_ENV).ok();
    let first_run = !Config::path().exists();
    let (cfg, warning) = Config::load();
    status::log(&format!("starting Sextant {}", env!("CARGO_PKG_VERSION")));
    // Before the first request: a lockout from the last run, or another copy's requests, count.
    sextant_net::persist_rate_limits(&Config::state_dir());
    if restarted.is_some() {
        status::warn("ui", "Display connection", "Sextant restarted itself after the display connection failed. The cause is in sextant.log, just before this start.", "If this keeps happening, send sextant.log with a bug report.");
    }
    if let Some(w) = warning {
        let trimmed = w.trim().trim_end_matches('.');
        status::error("config", "Settings file", format!("{trimmed}. Defaults are in use for this run."), "Fix the file and restart. If you save settings first, the file is kept beside it as config.toml.bad-<timestamp>.");
    }
    let (tx, rx) = channel();
    let bus = Bus(tx);
    match serve_ipc(&bus) {
        Ok(()) => {}
        // Started at the same moment as another instance, which won: it answers, so leave it to
        // that one rather than run two overlays.
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && ipc::send("ping").is_ok() => {
            status::log("another instance started at the same time; leaving it to that one");
            return 0;
        }
        Err(e) => {
            let (label, remedy) = if cfg!(windows) {
                ("Control pipe", "“sextant trigger” and other hotkey tools that call it will not work.")
            } else {
                ("Control socket", "“sextant trigger” and compositor shortcuts that call it will not work.")
            };
            status::warn("ipc", label, format!("Unavailable: {e}"), remedy);
        }
    }

    let portal = match cfg.hotkeys.backend {
        HotkeyBackend::Portal => true,
        HotkeyBackend::Auto => sextant_platform::env::global_shortcuts_portal().is_ok(),
        HotkeyBackend::Evdev | HotkeyBackend::None => false,
    };
    rune::tooling::set_app_id(APP_ID);
    if std::env::var_os("SX_WARM").is_some() { rune::warm_gpu(Default::default()); }
    let engine_bus = bus.clone();
    // A normal quit ends the process as soon as the windows are gone, without returning here:
    // the engine's last save happens in `last_save`.
    let _ = ENGINE_BUS.set(bus.clone());
    rune::fast_exit(last_save);
    let result = rune::tooling::try_run_windows_with(RunOptions { accessory: true }, move |_| {
        let spec = AppSpec { min_size: Some((640.0, 420.0)), ..AppSpec::new("Sextant", (800.0, 640.0), || unreachable!("state comes from App::init"), settings::view) };
        let state = SettingsState::new(bus.clone(), cfg.clone());
        let mut app = App::new(spec).init(move || state).windowless().app_id(APP_ID).allow_unmodified_shortcuts().on_key_capture(settings::on_key_capture);

        let mut slots = Vec::new();
        if portal {
            for (action, chord) in cfg.bound_actions() {
                if slots.len() == SLOTS.len() {
                    status::error(&format!("hotkey.{}", action.id()), "Hotkeys", format!("More than {} hotkeys are bound; “{}” was left out.", SLOTS.len(), action.describe()), "Unbind hotkeys you do not use.");
                    continue;
                }
                // The portal's own spelling of the chord; what it cannot express (mouse buttons)
                // is left to the input-device listener, which the engine binds for exactly those.
                let Ok(accelerator) = sextant_platform::Chord::parse(&chord).and_then(|c| c.to_portal_accelerator()) else { continue };
                app = app.global_shortcut_named(&accelerator, action.id(), action.describe(), SLOTS[slots.len()]);
                slots.push(action);
            }
        }

        let regions = OverlayOptions { input: OverlayInput::Regions, ..OverlayOptions::default() };
        let passive = OverlayOptions { input: OverlayInput::None, ..OverlayOptions::default() };
        let (trade_edge, trade_align) = shell::corner(&cfg.trade.position);
        let (hud_edge, hud_align) = shell::corner(&cfg.hud.position);

        let panel = app.overlay(
            OverlaySpec::new(shell::NS_PANEL, (panel::PANEL_WIDTH, 860.0), panel::view)
                .options(OverlayOptions { keys: KeyPolicy::Exclusive, ..regions.clone() })
                .on_key(panel::on_key)
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            panel::PanelState::new(bus.clone()),
        );
        let trades = app.overlay(
            OverlaySpec { edge: trade_edge, align: trade_align, margin: 10.0, inset: 12.0, ..OverlaySpec::new(shell::NS_TRADES, (trades::TRADES_WIDTH, 120.0), trades::view) }
                .options(regions.clone())
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            trades::TradesState::new(bus.clone()),
        );
        let hud = app.overlay(
            OverlaySpec { edge: hud_edge, align: hud_align, margin: 10.0, inset: 12.0, ..OverlaySpec::new(shell::NS_HUD, (hud::HUD_WIDTH, 120.0), hud::view) }
                .options(regions)
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            hud::HudState::new(bus.clone()),
        );
        let grid = app.overlay(
            OverlaySpec::new(shell::NS_GRID, (640.0, 480.0), grid::view)
                .options(OverlayOptions { placement: Some(OverlayPlacement::FullScreen), ..passive.clone() })
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            grid::GridState::default(),
        );
        let tree = app.overlay(
            OverlaySpec::new(shell::NS_TREE, (1280.0, 800.0), ui::tree::view)
                .options(OverlayOptions { placement: Some(OverlayPlacement::FullScreen), keys: KeyPolicy::Exclusive, ..OverlayOptions::default() })
                .on_key(ui::tree::on_key)
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            ui::tree::TreeState::new(bus.clone()),
        );
        let toast = app.overlay(
            OverlaySpec { edge: ScreenEdge::Top, align: Align::Center, margin: 72.0, ..OverlaySpec::new(shell::NS_TOAST, (420.0, 56.0), hud::toast_view) }
                .options(passive)
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay).hunt(),
            hud::ToastState { text: String::new(), tone: ui::model::Tone::Neutral, busy: false },
        );

        let handle = app.handle();
        let slots_len = slots.len();
        {
            let own = handle.clone();
            let umbriel = if sextant_platform::UmbrielClient::detect().is_some() { umbriel_config(&cfg) } else { String::new() };
            handle.update(move |s, _| {
                s.slots = slots;
                if first_run {
                    s.show_setup();
                }
                s.app = Some(own);
                s.umbriel = umbriel;
            });
        }
        if portal {
            let registered = slots_len;
            let hotkey_word = if registered == 1 { "hotkey" } else { "hotkeys" };
            // Windows answers each RegisterHotKey at once; a refusal arrives as an error below.
            #[cfg(windows)]
            status::ok("hotkeys", "Hotkeys", format!("{registered} {hotkey_word} registered with Windows (RegisterHotKey). Combinations another program holds are listed as errors."));
            #[cfg(not(windows))]
            {
                let compositor = sextant_platform::env::detect_compositor();
                // Usually settled within seconds (Umbriel's approval, the first press): logged
                // only if it is still true a minute on.
                status::warn_unless_settled(
                    "hotkeys",
                    "Hotkeys",
                    format!("{registered} {hotkey_word} registered with the GlobalShortcuts portal; waiting for approval or first press."),
                    desktop::portal_waiting_remedy(&compositor),
                    std::time::Duration::from_secs(60),
                );
                // Umbriel says when the user has approved them: no need to wait for a key press.
                if matches!(compositor, sextant_platform::Compositor::Umbriel) {
                    engine::spawn("umbriel-shortcuts", watch_umbriel_shortcuts);
                }
            }
            // Registration answers arrive after the portal's dialog; collect what it refused.
            let handle = handle.clone();
            engine::spawn("shortcut-errors", move || {
                for _ in 0..12 {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    let errors = handle.take_shortcut_errors();
                    if !errors.is_empty() {
                        let text = errors.iter().map(|e| e.to_string()).collect::<Vec<_>>().join("; ");
                        let word = if errors.len() == 1 { "hotkey" } else { "hotkeys" };
                        status::error("hotkeys.portal", "Hotkey registration", format!("{} refused {} {word}: {text}.", desktop::SYSTEM_HOTKEYS_SUBJECT, errors.len()), desktop::SYSTEM_HOTKEYS_REFUSED_REMEDY);
                    }
                }
            });
        }
        {
            let handle = handle.clone();
            engine::spawn("doctor", move || {
                let report = Capabilities::detect().report();
                handle.update(move |s, _| s.doctor = report);
            });
        }

        if !rune::tooling::is_headless() {
            let bus = bus.clone();
            let spec = TraySpec::new(APP_ID, "Sextant", tray_icon()).tooltip("Sextant: Path of Exile overlay").menu(tray_menu(cfg.general.game));
            let tray = Tray::new(spec, move |event| match event {
                TrayEvent::Activate { .. } => bus.send(Cmd::Action(Action::Settings)),
                TrayEvent::Menu(id) => {
                    if let Some(game) = id.strip_prefix("game:") {
                        return bus.send(Cmd::SetGame(game == "poe2"));
                    }
                    if let Some(action) = Action::parse(&id) {
                        bus.send(Cmd::Action(action));
                    }
                }
                _ => {}
            });
            match tray {
                // The icon lives as long as the process; its menu follows the settings.
                Ok(tray) => {
                    let _ = TRAY.set(tray);
                }
                Err(e) => status::warn("tray", "Tray icon", format!("Tray icon unavailable ({e})."), "Open Settings with “sextant settings” or the settings hotkey."),
            }
        }

        let ui = Ui::new(panel, trades, hud, grid, toast, tree, handle);
        if first_run {
            // Nothing else on screen says Sextant started: no window, and maybe no tray. Open
            // settings on the status page, and write the config so this happens once.
            if let Err(e) = cfg.save() {
                status::error("config.save", "Settings file", format!("Could not create initial settings file: {e}"), "Check permissions on your configuration directory.");
            }
            bus.send(Cmd::Action(Action::Settings));
        }
        let (cfg, bus) = (cfg.clone(), bus.clone());
        let engine = std::thread::Builder::new()
            .name("sextant-engine".into())
            .spawn(move || engine::Engine::new(cfg, ui, bus, rx, portal).run())
            .expect("engine thread");
        *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
        vec![WindowSpec::from_app("settings", app)]
    });
    // Let the engine save the session, trade history and caches before the process ends.
    engine_bus.send(Cmd::Shutdown);
    stop_engine(std::time::Duration::from_secs(5));
    ipc::cleanup();
    let Err(error) = result else { return 0 };
    status::error("ui", "Display connection", format!("The overlay stopped: {error}"), "The lines above this one in sextant.log (marked [stderr]) say why.");
    if recover::is_display_failure(&error) && recover::display_reachable() {
        match recover::restart_budget(std::env::var(recover::RESTARTS_ENV).ok().as_deref(), recover::unix_now()) {
            Some(history) => {
                status::log("restarting after the display connection failed");
                let e = recover::restart(&history);
                status::log(&format!("could not restart: {e}"));
            }
            None => status::log("not restarting: the display connection failed three times in ten minutes"),
        }
    }
    1
}

/// Follows Umbriel's list of Sextant's shortcuts until they are approved (ten minutes at most),
/// keeping the Hotkeys row in step. A key arriving later is reported by the engine as usual.
#[cfg(not(windows))]
fn watch_umbriel_shortcuts() {
    let Some(client) = sextant_platform::UmbrielClient::detect() else { return };
    let mut shown = None;
    for _ in 0..200 {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let Ok(apps) = client.global_shortcuts() else { continue };
        let Some((level, text, remedy)) = desktop::umbriel_hotkey_status(&apps, APP_ID) else { continue };
        if shown.as_ref() != Some(&(level, text.clone())) {
            status::set("hotkeys", "Hotkeys", level, text.clone(), remedy);
            shown = Some((level, text));
        }
        if level == status::Level::Ok {
            return;
        }
    }
}

/// The engine thread, joined on the way out so it can save.
static ENGINE: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// The engine's inbox, for [`last_save`].
static ENGINE_BUS: std::sync::OnceLock<Bus> = std::sync::OnceLock::new();

/// The last thing a quitting Sextant does: the engine saves the session, trade history and
/// caches. The control socket goes first, so that a Sextant started by "Restart" waits for this
/// one's lock instead of leaving the overlay to an instance that is going away.
fn last_save() {
    ipc::cleanup();
    if let Some(bus) = ENGINE_BUS.get() {
        bus.send(Cmd::Shutdown);
    }
    stop_engine(std::time::Duration::from_secs(5));
}

/// Serves the control socket. While another instance holds it and does not answer, it may be
/// quitting (a restart): its lock is tried again for a few seconds.
fn serve_ipc(bus: &Bus) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match ipc::serve(bus.clone()) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 60 && ipc::send("ping").is_err() => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// Waits up to `limit` for the engine to finish (after `Cmd::Shutdown`).
fn stop_engine(limit: std::time::Duration) {
    let Some(engine) = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let deadline = std::time::Instant::now() + limit;
    while !engine.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if engine.is_finished() {
        let _ = engine.join();
    } else {
        status::log("the engine did not stop in time; some state may not be saved");
    }
}

trait Hunt { fn hunt(self) -> Self; }
impl<S: 'static> Hunt for rune::ConfiguredOverlay<S> {
    fn hunt(self) -> Self {
        match std::env::var("SX_RELEASE").ok().and_then(|v| v.parse::<u64>().ok()) {
            Some(0) => self.release_gpu_when_hidden(),
            Some(n) => self.release_gpu_after(std::time::Duration::from_secs(n)),
            None => self,
        }
    }
}
