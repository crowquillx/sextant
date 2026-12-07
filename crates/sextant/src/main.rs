mod action;
mod bus;
mod config;
mod engine;
mod ipc;
mod ui;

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

const HELP: &str = "\
Sextant: a Path of Exile 1 & 2 overlay for Wayland.

Usage: sextant [command]

  (no command)          start the overlay
  trigger <action>      run an action in the running instance (for compositor keybinds)
  actions               list actions and their hotkeys
  settings              open the settings window
  show <tab>            open market, history, stash or account
  game <1|2>            switch between Path of Exile 1 and 2
  check [file]          price check item text from a file or stdin, as if copied in game
  doctor                report what this compositor supports
  umbriel-config        print optional additions for Umbriel's configuration
  history [poe1|poe2]   print completed trades as CSV
  quit                  stop the running instance
  preview <view>        render one overlay as a window with sample data (development)
";

fn main() {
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
        Err(_) => {
            eprintln!("sextant: not running (start it with `sextant`)");
            1
        }
    }
}

fn check(file: Option<&String>) -> i32 {
    let path = match file {
        Some(f) => match std::fs::canonicalize(f) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("sextant: {f}: {e}");
                return 2;
            }
        },
        None => {
            let mut text = String::new();
            if std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).is_err() || text.trim().is_empty() {
                eprintln!("sextant: no item text on stdin");
                return 2;
            }
            let path = std::env::temp_dir().join(format!("sextant-check-{}.txt", std::process::id()));
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("sextant: {e}");
                return 2;
            }
            path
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
    for g in games {
        if let Ok(text) = std::fs::read_to_string(engine::history_path(*g)) {
            all.extend(serde_json::from_str::<Vec<sextant_log::CompletedTrade>>(&text).unwrap_or_default());
        }
    }
    print!("{}", sextant_log::to_csv(&all));
    0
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

/// One portal shortcut handler per slot: the portal wants plain function pointers, so the
/// slot number is baked into the type and the action is looked up at press time.
fn slot<const N: usize>(s: &mut SettingsState, _: &mut Tx) {
    if let Some(action) = s.slots.get(N) {
        s.bus.send(Cmd::Action(action.clone()));
    }
}

macro_rules! slots {
    ($($n:literal)*) => { [$(slot::<$n> as fn(&mut SettingsState, &mut Tx)),*] };
}

const SLOTS: [fn(&mut SettingsState, &mut Tx); 48] = slots!(
    0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23
    24 25 26 27 28 29 30 31 32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47
);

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
        eprintln!("sextant: already running; opening its settings");
        return remote("trigger settings");
    }
    let (cfg, warning) = Config::load();
    if let Some(w) = warning {
        eprintln!("sextant: {w}");
    }
    let (tx, rx) = channel();
    let bus = Bus(tx);
    if let Err(e) = ipc::serve(bus.clone()) {
        eprintln!("sextant: control socket unavailable ({e}); `sextant trigger` will not work");
    }

    let portal = match cfg.hotkeys.backend {
        HotkeyBackend::Portal => true,
        HotkeyBackend::Auto => sextant_platform::env::global_shortcuts_portal().is_ok(),
        HotkeyBackend::Evdev | HotkeyBackend::None => false,
    };
    rune::tooling::set_app_id(APP_ID);
    rune::run_windows_with(RunOptions { accessory: true }, move |_| {
        let spec = AppSpec { min_size: Some((640.0, 420.0)), ..AppSpec::new("Sextant", (800.0, 640.0), || unreachable!("state comes from App::init"), settings::view) };
        let state = SettingsState::new(bus.clone(), cfg.clone());
        let mut app = App::new(spec).init(move || state).windowless().app_id(APP_ID).allow_unmodified_shortcuts();

        let mut slots = Vec::new();
        if portal {
            for (action, chord) in cfg.bound_actions() {
                if slots.len() == SLOTS.len() {
                    eprintln!("sextant: more than {} hotkeys; “{}” is not bound", SLOTS.len(), action.id());
                    continue;
                }
                app = app.global_shortcut_named(&chord, action.id(), action.describe(), SLOTS[slots.len()]);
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
                .wayland_layer(WaylandLayer::Overlay),
            panel::PanelState::new(bus.clone()),
        );
        let trades = app.overlay(
            OverlaySpec { edge: trade_edge, align: trade_align, margin: 10.0, inset: 12.0, ..OverlaySpec::new(shell::NS_TRADES, (trades::TRADES_WIDTH, 120.0), trades::view) }
                .options(regions.clone())
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay),
            trades::TradesState::new(bus.clone()),
        );
        let hud = app.overlay(
            OverlaySpec { edge: hud_edge, align: hud_align, margin: 10.0, inset: 12.0, ..OverlaySpec::new(shell::NS_HUD, (hud::HUD_WIDTH, 120.0), hud::view) }
                .options(regions)
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay),
            hud::HudState::new(bus.clone()),
        );
        let grid = app.overlay(
            OverlaySpec::new(shell::NS_GRID, (640.0, 480.0), grid::view)
                .options(OverlayOptions { placement: Some(OverlayPlacement::FullScreen), ..passive.clone() })
                .wayland_layer(WaylandLayer::Overlay),
            grid::GridState::default(),
        );
        let toast = app.overlay(
            OverlaySpec { edge: ScreenEdge::Top, align: Align::Center, margin: 72.0, ..OverlaySpec::new(shell::NS_TOAST, (420.0, 56.0), hud::toast_view) }
                .options(passive)
                .sizing(ContentSizing::Fit)
                .wayland_layer(WaylandLayer::Overlay),
            hud::ToastState { text: String::new(), tone: ui::model::Tone::Neutral, busy: false },
        );

        let handle = app.handle();
        {
            let own = handle.clone();
            let umbriel = if sextant_platform::UmbrielClient::detect().is_some() { umbriel_config(&cfg) } else { String::new() };
            handle.update(move |s, _| {
                s.slots = slots;
                s.app = Some(own);
                s.umbriel = umbriel;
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
            let spec = TraySpec::new(APP_ID, "Sextant", tray_icon()).tooltip("Sextant: Path of Exile overlay").menu(vec![
                TrayItem::action("settings", "Settings"),
                TrayItem::action("toggle-overlay", "Show or hide overlays"),
                TrayItem::action("market", "Market search"),
                TrayItem::Separator,
                TrayItem::action("game:poe1", "Path of Exile"),
                TrayItem::action("game:poe2", "Path of Exile 2"),
                TrayItem::Separator,
                TrayItem::action("quit", "Quit"),
            ]);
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
                // The icon lives as long as the process.
                Ok(tray) => std::mem::forget(tray),
                Err(e) => eprintln!("sextant: no tray icon ({e:?}); use `sextant settings`"),
            }
        }

        let ui = Ui::new(panel, trades, hud, grid, toast, handle);
        let (cfg, bus) = (cfg.clone(), bus.clone());
        std::thread::Builder::new()
            .name("sextant-engine".into())
            .spawn(move || engine::Engine::new(cfg, ui, bus, rx, portal).run())
            .expect("engine thread");
        vec![WindowSpec::from_app("settings", app)]
    });
    let _ = std::fs::remove_file(ipc::path());
    0
}
