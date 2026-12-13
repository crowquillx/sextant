//! What the app does differently on Linux and Windows around the desktop: hotkey swallowing,
//! overlay coordinates, game-window checks, and the words the settings use. The engine and the
//! UI call these so their own code stays free of `cfg`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use sextant_platform::{HotkeyListener, SwallowSwitch, TrackerEvent};

// ---------------------------------------------------------------------------------------------
// Hotkey swallowing (Windows)
//
// The Windows keyboard and mouse hooks can keep a hotkey from the focused application, the way a
// compositor's own shortcuts do on Linux. They do that only while the game has focus: elsewhere
// the keys are observed, so Alt+D still works in a browser and Ctrl+wheel still zooms. The
// engine reports focus through `crate::ipc::set_game_focused`, which forwards it here.

static SWITCH: Mutex<Option<SwallowSwitch>> = Mutex::new(None);
static FOCUSED: AtomicBool = AtomicBool::new(false);

/// Makes `listener` follow the game's focus from now on.
pub fn follow_focus(listener: &HotkeyListener) {
    let switch = listener.swallow_switch();
    switch.set_swallowing(FOCUSED.load(Ordering::Relaxed));
    if let Ok(mut slot) = SWITCH.lock() {
        *slot = Some(switch);
    }
}

/// The game gained or lost focus (called often; acts on changes).
pub fn game_focused(on: bool) {
    let was = FOCUSED.swap(on, Ordering::Relaxed);
    if let Ok(slot) = SWITCH.lock()
        && let Some(switch) = slot.as_ref()
    {
        switch.set_swallowing(on);
    }
    if on && !was {
        check_game_window();
    }
}

/// The options for the hotkey listener: swallowing exists only on Windows.
pub fn hotkey_options(swallow_setting: bool) -> sextant_platform::HotkeyOptions {
    sextant_platform::HotkeyOptions { swallow: cfg!(windows) && swallow_setting }
}

// ---------------------------------------------------------------------------------------------
// Game window

/// A focus change to one of Sextant's own windows counts as "no window": the overlays stay as
/// they are. On Windows clicking the price panel makes it the foreground window, and treating
/// that as "the game lost focus" would close the panel. On Linux the overlays are layer surfaces
/// that are never reported, but the settings window is: opening it over the game leaves the HUD
/// and trade cards up (they show settings changes as they are made), and it keeps overlays from
/// being torn down at the very moment the compositor hands Sextant the keyboard and the
/// clipboard, a race that can cost the display connection (see `recover`).
pub fn ignore_own_windows(ev: TrackerEvent) -> TrackerEvent {
    ignore_own(ev, std::process::id(), crate::config::APP_ID)
}

fn ignore_own(ev: TrackerEvent, own: u32, app_id: &str) -> TrackerEvent {
    match ev {
        TrackerEvent::Changed(Some(w)) if w.pid == Some(own) || w.app_id == app_id => TrackerEvent::Changed(None),
        other => other,
    }
}

/// Converts the game window's rectangle on its output, `[x, y, w, h]`, into the logical points
/// overlays are placed in. Windows reports physical pixels plus the monitor's DPI; Rune places
/// overlays in points that it multiplies by that monitor's scale (DPI / 96). Linux backends
/// report logical units and no DPI, so nothing changes there.
pub fn to_points(rect: [f32; 4], dpi: Option<u32>) -> [f32; 4] {
    match dpi {
        Some(dpi) if dpi > 0 && dpi != 96 => {
            let scale = dpi as f32 / 96.0;
            rect.map(|v| v / scale)
        }
        _ => rect,
    }
}

/// On Windows, two things about the game window are worth a status row each time it gains
/// focus: whether it runs elevated (keys and hotkeys are then blocked) and whether it is in
/// exclusive fullscreen (no overlay can draw above it). Probed on a helper thread.
fn check_game_window() {
    #[cfg(windows)]
    {
        let _ = std::thread::Builder::new().name("sextant-gamecheck".into()).spawn(|| {
            let facts = sextant_platform::Capabilities::detect().facts;
            report_game_window(facts.foreground_blocked, facts.notification_state, facts.elevated);
        });
    }
}

/// `SHQueryUserNotificationState`'s "exclusive-fullscreen Direct3D application running".
const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;

/// The status rows for an elevated game and exclusive fullscreen, from the probed facts.
#[cfg_attr(not(windows), allow(dead_code))]
fn report_game_window(blocked: Option<bool>, notification: Option<i32>, self_elevated: Option<bool>) {
    for (key, label, level, text, remedy) in game_window_rows(blocked, notification, self_elevated) {
        match level {
            Some(crate::status::Level::Error) => crate::status::error(key, label, text, remedy),
            Some(_) => crate::status::warn(key, label, text, remedy),
            None => crate::status::clear(key),
        }
    }
}

type Row = (&'static str, &'static str, Option<crate::status::Level>, &'static str, &'static str);

fn game_window_rows(blocked: Option<bool>, notification: Option<i32>, self_elevated: Option<bool>) -> [Row; 2] {
    let elevated = if blocked == Some(true) {
        (
            "game.elevated",
            "Game runs as administrator",
            Some(crate::status::Level::Error),
            "Path of Exile is running with higher privileges than Sextant. Windows blocks Sextant from sending keys to the game and hides the game's key presses from Sextant's hotkeys.",
            if self_elevated == Some(true) {
                "Sextant is already running as administrator, but is still blocked: the game may be running under another account. Start both as the same user."
            } else {
                "Start the game without administrator rights (check the Compatibility tab on the shortcuts for the game and its launcher), or start Sextant as administrator too."
            },
        )
    } else {
        ("game.elevated", "", None, "", "")
    };
    let fullscreen = if notification == Some(QUNS_RUNNING_D3D_FULL_SCREEN) {
        (
            "game.fullscreen",
            "Exclusive fullscreen",
            Some(crate::status::Level::Warn),
            "The game is running in exclusive fullscreen. Windows does not allow other windows to draw above it, so Sextant's overlays stay hidden while it has focus.",
            "In Path of Exile choose Options → Graphics → Display Mode → Windowed Fullscreen.",
        )
    } else {
        ("game.fullscreen", "", None, "", "")
    };
    [elevated, fullscreen]
}

// ---------------------------------------------------------------------------------------------
// Words

/// The hotkey backend choices as the settings show them: (config value, label). The config
/// values stay the same everywhere (`auto`, `portal`, `evdev`, `none`) so a file moves between
/// systems; on Windows `portal` means RegisterHotKey and `evdev` the keyboard and mouse hooks.
pub const BACKEND_CHOICES: &[(&str, &str)] = if cfg!(windows) {
    &[("auto", "Automatic"), ("evdev", "Hook"), ("portal", "RegisterHotKey"), ("none", "Off")]
} else {
    &[("auto", "Automatic"), ("portal", "Portal"), ("evdev", "Devices"), ("none", "Off")]
};

pub const HOTKEYS_INTRO: &str = if cfg!(windows) {
    "Press Record and then the keys, or type combinations like ctrl+d, ctrl+shift+f, f5, mouse4 or numpadadd. Leave a field empty to unbind."
} else {
    "Press Record and then the keys, or type combinations like ctrl+d, ctrl+shift+f, f5, mouse4 or numpadadd. Leave a field empty to unbind. On Umbriel, KDE and GNOME the compositor owns the final binding and can change it in its own shortcut settings."
};

pub const THUMB_PRESET_HELP: &str = if cfg!(windows) {
    "Bind price check to the back button (mouse4) and inspect to the forward button (mouse5), keeping your hand on WASD. Needs the Automatic or Hook backend."
} else {
    "Bind price check to the back button (mouse4) and inspect to the forward button (mouse5), keeping your hand on WASD. Mouse buttons are read from the input devices (the “input” group), never through the portal."
};

pub const BACKEND_HELP: &str = if cfg!(windows) {
    "Automatic and Hook use a keyboard and mouse hook: every combination works, including mouse buttons and Ctrl+wheel. RegisterHotKey asks Windows for each combination instead (no hook, but no mouse buttons or wheel, and a combination held by another program fails). “Off” leaves hotkeys to other tools that run “sextant trigger <action>”."
} else {
    "Automatic uses the GlobalShortcuts portal and falls back to reading input devices. “Off” leaves binding to compositor shortcuts that run “sextant trigger <action>”."
};

pub const STASH_SCROLL_HELP: &str = if cfg!(windows) {
    "Uses the mouse hook (not available with RegisterHotKey alone). With the pointer over the stash, the game also switches tabs on its own, so a step counts twice there unless “Keep hotkeys from the game” is on."
} else {
    "Needs read access to input devices (the “input” group). With the pointer over the stash, the game also switches tabs on its own, so a step counts twice there: scroll with the pointer beside the stash."
};

pub const SWALLOW_LABEL: &str = "Keep hotkeys from the game";
pub const SWALLOW_HELP: &str = "While the game has focus, hotkeys (and Ctrl+wheel when enabled) do not pass through to the game. In other windows they work normally. Applies after a restart.";

/// Where secrets are kept, for the account and Telegram texts.
pub const KEYRING_NAME: &str = if cfg!(windows) { "Windows Credential Manager" } else { "system keyring (Secret Service)" };

pub const NO_DEVICES: &str = if cfg!(windows) { "The keyboard and mouse hooks are not installed." } else { "No input devices are visible to Sextant (a container or sandbox hides /dev/input)." };

/// The status line for a running hotkey listener. `devices` is the device count on Linux and
/// the hook count on Windows.
pub fn listening_line(devices: usize, what: &str) -> String {
    if cfg!(windows) {
        let hooks = if devices >= 2 { "the keyboard and mouse hooks".to_owned() } else { format!("{devices} {}", if devices == 1 { "hook" } else { "hooks" }) };
        format!("Listening through {hooks}{what}.")
    } else {
        format!("Listening on {devices} {}{what}.", if devices == 1 { "device" } else { "devices" })
    }
}

/// The two switches of Settings → System → Desktop, and what they say when used.
pub const MENU_SWITCH: (&str, &str) = if cfg!(windows) {
    ("Show Sextant in the Start Menu", "Adds a shortcut to your Start Menu.")
} else {
    ("Show Sextant in the application menu", "Adds a launcher entry for your user.")
};
pub const MENU_REMOVED: &str = if cfg!(windows) { "Removed from the Start Menu" } else { "Removed from the application menu" };
pub const AUTOSTART_SWITCH: (&str, &str) = if cfg!(windows) {
    ("Start Sextant when you sign in", "It stays in the notification area until the game is focused.")
} else {
    ("Start Sextant with the session", "It stays in the tray until the game is focused.")
};
pub const AUTOSTART_REMOVED: &str = if cfg!(windows) { "Sextant no longer starts when you sign in" } else { "Sextant no longer starts with the session" };
pub const THIS_SYSTEM_HELP: &str = if cfg!(windows) {
    "What Sextant can use on this PC: elevation, fullscreen mode, hooks and key sending. The same report is printed by “sextant doctor”."
} else {
    "What Sextant can use on this compositor. The same report is printed by “sextant doctor”."
};

/// The status row for the hotkey listener, and what its failure is called.
pub const LISTENER_LABEL: &str = if cfg!(windows) { "Keyboard and mouse hooks" } else { "Input devices" };
pub const LISTENER_FAILED: &str = if cfg!(windows) { "Installing the keyboard and mouse hooks failed" } else { "Reading the input devices failed" };

/// What the system's own hotkey service is called, for status lines.
pub const SYSTEM_HOTKEYS: &str = if cfg!(windows) { "Windows (RegisterHotKey)" } else { "the GlobalShortcuts portal" };

/// Who refused a system hotkey registration, at the start of a sentence.
pub const SYSTEM_HOTKEYS_SUBJECT: &str = if cfg!(windows) { "Windows" } else { "The portal" };

/// What a refused system hotkey registration should lead to.
pub const SYSTEM_HOTKEYS_REFUSED_REMEDY: &str = if cfg!(windows) {
    "Another program holds that combination. Change it in Settings → Hotkeys, or switch the hotkey backend to Hook."
} else {
    "Change the combination in Settings → Hotkeys, or switch the hotkey backend to Devices."
};

/// What to do while portal hotkeys are registered and none has arrived yet, for this desktop
/// only (advice for other desktops is noise).
#[cfg(not(windows))]
pub fn portal_waiting_remedy(compositor: &sextant_platform::Compositor) -> String {
    use sextant_platform::Compositor as C;
    let fallback = "or set Settings → Hotkeys → Backend to Devices.";
    match compositor {
        C::Umbriel => format!("Umbriel asks you to approve them once, on a physical keyboard; after that press one in the game. To bind them in Umbriel's own configuration instead, run “sextant umbriel-config”, {fallback}"),
        C::Hyprland => format!("Hyprland needs a “bind = …, global, dev.sextant.Sextant:<action>” line per hotkey: copy them from Settings → System, {fallback}"),
        C::Gnome => format!("GNOME asks you to approve them once; check them in Settings → Keyboard → Keyboard Shortcuts, {fallback}"),
        C::Kde => format!("Check them in System Settings → Keyboard → Shortcuts (Sextant), {fallback}"),
        _ => format!("Press one in the game. If nothing happens, bind the keys in your desktop's own shortcut settings, {fallback}"),
    }
}

/// The hotkey status row from what Umbriel says about Sextant's shortcuts: amber while they
/// wait for approval, green once approved, amber naming the ones it could not assign.
/// `None` when Umbriel does not list them (yet).
#[cfg(not(windows))]
pub fn umbriel_hotkey_status(apps: &[sextant_platform::umbriel::ShortcutApplication], app_id: &str) -> Option<(crate::status::Level, String, String)> {
    use crate::status::Level;
    let app = apps.iter().find(|a| a.application == app_id && a.live)?;
    let live: Vec<_> = app.shortcuts.iter().filter(|s| s.session.is_some()).collect();
    if live.is_empty() {
        return None;
    }
    let pending = live.iter().filter(|s| s.pending).count();
    if pending > 0 {
        return Some((
            Level::Warn,
            format!("Umbriel is waiting for you to approve {pending} {}.", if pending == 1 { "hotkey" } else { "hotkeys" }),
            "Confirm Umbriel's shortcut dialog with a physical keyboard; the hotkeys work from then on.".to_owned(),
        ));
    }
    let unassigned: Vec<String> = live
        .iter()
        .filter(|s| s.trigger.is_none() || !matches!(s.conflict.as_str(), "" | "none"))
        .map(|s| match (&s.candidate, s.conflict.as_str()) {
            (Some(keys), "in_use") => format!("{} ({keys} is taken)", s.id),
            (Some(keys), "reserved") => format!("{} ({keys} is reserved by Umbriel)", s.id),
            (_, "disabled") => format!("{} (turned off in Umbriel)", s.id),
            _ => format!("{} (no keys assigned)", s.id),
        })
        .collect();
    if unassigned.is_empty() {
        return Some((Level::Ok, format!("{} {} approved in Umbriel and delivered by the GlobalShortcuts portal.", live.len(), if live.len() == 1 { "hotkey" } else { "hotkeys" }), String::new()));
    }
    Some((
        Level::Warn,
        format!("Umbriel approved {} of {} {}. Not assigned: {}.", live.len() - unassigned.len(), live.len(), if live.len() == 1 { "hotkey" } else { "hotkeys" }, unassigned.join(", ")),
        "Pick other combinations in Settings → Hotkeys, or assign them in Umbriel's configuration (“sextant umbriel-config”).".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_platform::WindowInfo;

    #[test]
    fn choices_cover_every_backend() {
        let values: Vec<&str> = BACKEND_CHOICES.iter().map(|(v, _)| *v).collect();
        for v in ["auto", "portal", "evdev", "none"] {
            assert!(values.contains(&v), "{v}");
        }
        assert!(!hotkey_options(false).swallow);
        assert_eq!(hotkey_options(true).swallow, cfg!(windows));
    }

    #[test]
    fn points_follow_the_monitor_dpi() {
        let r = [960.0, 540.0, 2880.0, 1620.0];
        assert_eq!(to_points(r, None), r);
        assert_eq!(to_points(r, Some(96)), r);
        assert_eq!(to_points(r, Some(144)), [640.0, 360.0, 1920.0, 1080.0]);
        assert_eq!(to_points([125.0, 0.0, 2500.0, 1250.0], Some(120)), [100.0, 0.0, 2000.0, 1000.0]);
        assert_eq!(to_points(r, Some(0)), r);
    }

    #[test]
    fn own_windows_count_as_none() {
        let id = crate::config::APP_ID;
        let w = WindowInfo { pid: Some(42), ..Default::default() };
        assert!(matches!(ignore_own(TrackerEvent::Changed(Some(w.clone())), 42, id), TrackerEvent::Changed(None)));
        assert!(matches!(ignore_own(TrackerEvent::Changed(Some(w)), 7, id), TrackerEvent::Changed(Some(_))));
        // wlr-foreign-toplevel reports no process: the settings window is known by its app id.
        let settings = WindowInfo { app_id: id.into(), ..Default::default() };
        assert!(matches!(ignore_own(TrackerEvent::Changed(Some(settings)), 7, id), TrackerEvent::Changed(None)));
        let browser = WindowInfo { app_id: "firefox".into(), ..Default::default() };
        assert!(matches!(ignore_own(TrackerEvent::Changed(Some(browser)), 7, id), TrackerEvent::Changed(Some(_))));
    }

    #[test]
    fn game_window_rows() {
        let [e, f] = super::game_window_rows(Some(true), Some(QUNS_RUNNING_D3D_FULL_SCREEN), Some(false));
        assert!(matches!(e.2, Some(crate::status::Level::Error)));
        assert!(e.4.contains("without administrator"));
        assert!(matches!(f.2, Some(crate::status::Level::Warn)));
        assert!(f.4.contains("Windowed Fullscreen"));
        let [e, f] = super::game_window_rows(Some(false), Some(5), None);
        assert!(e.2.is_none() && f.2.is_none());
        let [e, _] = super::game_window_rows(Some(true), None, Some(true));
        assert!(e.4.contains("another account"));
    }

    #[test]
    fn listening_line_reads_right() {
        let line = listening_line(2, " for hotkeys and Ctrl+wheel");
        if cfg!(windows) {
            assert_eq!(line, "Listening through the keyboard and mouse hooks for hotkeys and Ctrl+wheel.");
        } else {
            assert_eq!(line, "Listening on 2 devices for hotkeys and Ctrl+wheel.");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn umbriel_hotkey_rows_follow_approval() {
        use crate::status::Level;
        use sextant_platform::umbriel::{Shortcut, ShortcutApplication};
        let shortcut = |id: &str, pending: bool, trigger: Option<&str>, conflict: &str| Shortcut {
            id: id.into(),
            trigger: trigger.map(Into::into),
            candidate: Some("Alt+D".into()),
            conflict: conflict.into(),
            session: Some(1),
            pending,
            ..Shortcut::default()
        };
        let app = |shortcuts| vec![ShortcutApplication { application: "dev.sextant.Sextant".into(), live: true, shortcuts }];
        let id = "dev.sextant.Sextant";
        assert!(umbriel_hotkey_status(&[], id).is_none());
        let waiting = umbriel_hotkey_status(&app(vec![shortcut("price-check", true, None, "none"), shortcut("dismiss", true, None, "none")]), id).unwrap();
        assert_eq!(waiting.0, Level::Warn);
        assert!(waiting.1.contains("approve 2"), "{}", waiting.1);
        let approved = umbriel_hotkey_status(&app(vec![shortcut("price-check", false, Some("Alt+D"), "none")]), id).unwrap();
        assert_eq!(approved.0, Level::Ok);
        let partly = umbriel_hotkey_status(&app(vec![shortcut("price-check", false, Some("Alt+D"), "none"), shortcut("wiki", false, None, "in_use")]), id).unwrap();
        assert_eq!(partly.0, Level::Warn);
        assert!(partly.1.contains("wiki (Alt+D is taken)"), "{}", partly.1);
        // Remembered entries from an earlier run, without a live session, say nothing.
        let mut old = app(vec![shortcut("price-check", false, Some("Alt+D"), "none")]);
        old[0].shortcuts[0].session = None;
        assert!(umbriel_hotkey_status(&old, id).is_none());
    }

    #[cfg(not(windows))]
    #[test]
    fn waiting_advice_names_only_this_desktop() {
        use sextant_platform::Compositor;
        let umbriel = portal_waiting_remedy(&Compositor::Umbriel);
        assert!(umbriel.contains("Umbriel") && !umbriel.contains("GNOME") && !umbriel.contains("Hyprland"), "{umbriel}");
        assert!(portal_waiting_remedy(&Compositor::Hyprland).contains("global, dev.sextant.Sextant"));
    }
}
