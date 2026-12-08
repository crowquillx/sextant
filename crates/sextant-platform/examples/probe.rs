//! Exercises the platform layer from the command line.
//!
//! ```text
//! probe env                      print the capability report
//! probe keymap                   print where the keymap comes from
//! probe clip-get                 print the clipboard text
//! probe clip-set TEXT [MS]       set the clipboard and keep serving it for MS (default 2000)
//! probe clip-wait MS             wait for the next clipboard change and print it
//! probe clip-restore TEXT        set TEXT inside `with_restored`, then print what was restored
//! probe type TEXT                type TEXT into the focused window
//! probe tap CHORD...             tap chords (`ctrl+c`, `enter`)
//! probe clean HELD CHORD         tap CHORD after releasing HELD modifiers (`alt`)
//! probe focus [SECONDS]          print focus events for SECONDS (default 5)
//! probe hotkeys [SECONDS]        print alt+d / ctrl+wheel events (evdev; hooks on Windows)
//! probe umbriel                  print the recommended Umbriel config and live IPC state
//! probe all                      env, clipboard round trip, focus snapshot
//! ```

use std::time::{Duration, Instant};

use sextant_platform::clipboard::Clipboard;
use sextant_platform::env::Capabilities;
use sextant_platform::hotkeys::{Binding, HotkeyListener, WheelDirection};
use sextant_platform::input::{self, KeySender};
use sextant_platform::umbriel::{
    ConfigRequest, FallbackKeybind, ShortcutOverride, UmbrielClient, generate_config,
};
use sextant_platform::windows::{FocusEvent, FocusWatcher};
use sextant_platform::{Chord, Error, Modifiers, Result};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Err(err) = run(&refs) {
        eprintln!("probe: {err}");
        std::process::exit(1);
    }
}

fn millis(text: Option<&&str>, default: u64) -> Result<Duration> {
    match text {
        None => Ok(Duration::from_millis(default)),
        Some(text) => text
            .parse()
            .map(Duration::from_millis)
            .map_err(|_| Error::Parse(format!("`{text}` is not a number of milliseconds"))),
    }
}

fn sender() -> Result<Box<dyn KeySender>> {
    let selection = input::connect()?;
    eprintln!(
        "input backend: {:?} ({})",
        selection.backend, selection.reason
    );
    Ok(selection.sender)
}

fn parse_mods(text: &str) -> Result<Modifiers> {
    // Reuse the chord parser: "alt+shift" is "alt+shift+<any key>".
    Ok(Chord::parse(&format!("{text}+a"))?.mods)
}

fn print_focus(event: &FocusEvent) {
    match event {
        FocusEvent::Changed(Some(w)) => println!(
            "focus app_id={:?} title={:?} pid={:?} fullscreen={} output={:?} geometry={:?} game={:?}",
            w.app_id,
            w.title,
            w.pid,
            w.fullscreen,
            w.output,
            w.geometry,
            w.game()
        ),
        FocusEvent::Changed(None) => println!("focus none"),
        FocusEvent::Lost(reason) => println!("focus lost: {reason}"),
    }
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["env"] => print!("{}", Capabilities::detect().report()),
        // Every backend's observable state, as a settings page would show it.
        ["status"] => {
            let tracker = sextant_platform::FocusTracker::spawn()?;
            let focus = tracker.status();
            println!("focus:     {}: {}", focus.backend.name(), focus.state);
            println!("           assumed={} ({})", focus.assumed, focus.detail);
            let clipboard = Clipboard::resilient()?;
            println!("clipboard: {}", clipboard.status());
            let mut keys = sextant_platform::ResilientSender::new();
            if let Err(err) = keys.connect_now() {
                println!("keys:      (connect failed: {err})");
            }
            println!("keys:      {}", keys.status());
            let access = sextant_platform::input_access();
            println!("evdev:     {}", access.state());
            match HotkeyListener::spawn(Vec::new()) {
                Ok(listener) => println!(
                    "hotkeys:   evdev: {} (layout: {:?})",
                    listener.state(),
                    listener.keymap_source()
                ),
                Err(err) => println!("hotkeys:   evdev: {err}"),
            }
            match sextant_platform::env::remote_desktop_portal() {
                Ok(version) => println!("libei:     RemoteDesktop portal v{version}"),
                Err(err) => println!("libei:     {err}"),
            }
            if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
                let ids = vec!["price-check".to_string()];
                match sextant_platform::keybinds::hyprland_missing_binds("dev.sextant.Sextant", &ids) {
                    Ok(missing) => println!("hyprland:  shortcuts without a bind: {missing:?}"),
                    Err(err) => println!("hyprland:  {err}"),
                }
            }
        }
        // Bind snippets for compositors whose portal does not fire shortcuts by itself.
        ["binds", compositor] => {
            let request = sextant_platform::keybinds::BindRequest::new(vec![
                ("price-check".into(), "alt+d".parse()?),
                ("hideout".into(), "f5".parse()?),
                ("stash-next".into(), "ctrl+mouse5".parse()?),
            ]);
            match *compositor {
                "hyprland" => print!("{}", sextant_platform::keybinds::hyprland_snippet(&request, None)),
                "sway" => print!("{}", sextant_platform::keybinds::sway_snippet(&request)),
                "niri" => print!("{}", sextant_platform::keybinds::niri_snippet(&request)),
                other => return Err(Error::Parse(format!("unknown compositor `{other}`"))),
            }
        }
        #[cfg(target_os = "linux")]
        ["keymap"] => match input::seat_keymap()? {
            Some(text) => println!("seat keymap: {} bytes", text.len()),
            None => println!("seat has no keyboard; a generated US keymap would be used"),
        },
        #[cfg(windows)]
        ["keymap"] => {
            let layout = sextant_platform::Layout::foreground()?;
            println!("foreground keyboard layout: language {:04x?}", layout.language_id());
        }
        ["clip-get"] => match Clipboard::connect()?.get_text()? {
            Some(text) => println!("{text}"),
            None => eprintln!("(no text on the clipboard)"),
        },
        ["clip-set", text, rest @ ..] => {
            let clipboard = Clipboard::connect()?;
            clipboard.set_text(text)?;
            println!("set via {:?}", clipboard.protocol());
            std::thread::sleep(millis(rest.first(), 2000)?);
        }
        ["clip-wait", ms] => {
            let clipboard = Clipboard::connect()?;
            println!("ready");
            match clipboard.wait_for_change(millis(Some(ms), 0)?, |_| true) {
                Some(text) => println!("changed: {text}"),
                None => println!("timeout"),
            }
        }
        ["clip-restore", text] => {
            let clipboard = Clipboard::connect()?;
            let inside =
                clipboard.with_restored(|cb| cb.set_text(text).and_then(|()| cb.get_text()))?;
            println!("inside: {}", inside.unwrap_or_default());
            println!("restored: {}", clipboard.get_text()?.unwrap_or_default());
            // Keep serving the restored text long enough for the caller to read it.
            std::thread::sleep(Duration::from_millis(1500));
        }
        ["type", text] => sender()?.type_text(text)?,
        ["tap", chords @ ..] if !chords.is_empty() => {
            let mut sender = sender()?;
            for chord in chords {
                sender.tap(&chord.parse()?)?;
            }
        }
        ["clean", held, chord] => sender()?.tap_clean(&chord.parse()?, parse_mods(held)?)?,
        ["focus", rest @ ..] => {
            let seconds: u64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(5);
            let watcher = FocusWatcher::spawn()?;
            println!("backend {:?}: {}", watcher.backend(), watcher.reason());
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                match watcher.recv_timeout(left)? {
                    Some(event) => {
                        print_focus(&event);
                        if matches!(event, FocusEvent::Lost(_)) {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
        ["hotkeys", rest @ ..] => {
            let seconds: u64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(10);
            let listener = HotkeyListener::spawn(vec![
                ("price-check".into(), Binding::Key("alt+d".parse()?)),
                (
                    "stash-prev".into(),
                    Binding::Wheel {
                        mods: Modifiers::CTRL,
                        direction: WheelDirection::Up,
                    },
                ),
                (
                    "stash-next".into(),
                    Binding::Wheel {
                        mods: Modifiers::CTRL,
                        direction: WheelDirection::Down,
                    },
                ),
            ])?;
            println!(
                "listening on {} devices: alt+d, ctrl+wheel",
                listener.device_count()
            );
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                if let Some(event) = listener.recv_timeout(left)? {
                    println!("{event:?} (held: {:?})", listener.held_modifiers());
                }
            }
        }
        ["umbriel"] => {
            let request = ConfigRequest {
                shortcuts: vec![ShortcutOverride::new("price-check", "alt+d".parse()?)],
                fallback_keybinds: vec![FallbackKeybind::new("alt+d".parse()?, "price-check")],
                ..ConfigRequest::default()
            };
            print!("{}", generate_config(&request));
            match UmbrielClient::detect() {
                None => eprintln!("(Umbriel is not running in this session)"),
                Some(umbriel) => {
                    println!("focused window: {:?}", umbriel.focused_window()?);
                    println!("outputs: {:?}", umbriel.outputs()?);
                    println!("layers: {:?}", umbriel.layers()?);
                    println!("global shortcuts: {:?}", umbriel.global_shortcuts()?);
                }
            }
        }
        ["all"] => {
            print!("{}", Capabilities::detect().report());
            let clipboard = Clipboard::connect()?;
            println!("clipboard before: {:?}", clipboard.get_text()?);
            clipboard.set_text("sextant probe")?;
            println!("clipboard after set: {:?}", clipboard.get_text()?);
            let watcher = FocusWatcher::spawn()?;
            println!(
                "focus backend {:?}: {}",
                watcher.backend(),
                watcher.reason()
            );
            if let Some(event) = watcher.recv_timeout(Duration::from_millis(500))? {
                print_focus(&event);
            }
        }
        _ => {
            return Err(Error::Parse(
                "usage: probe env|keymap|clip-get|clip-set TEXT [MS]|clip-wait MS|clip-restore TEXT|type TEXT|\
                 tap CHORD...|clean HELD CHORD|focus [SECONDS]|hotkeys [SECONDS]|umbriel|all"
                    .into(),
            ));
        }
    }
    Ok(())
}
