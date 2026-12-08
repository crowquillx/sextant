//! The decisions of the Win32 focus backend that need no Win32, so that they
//! are unit tested on every system.

#![cfg_attr(not(windows), allow(dead_code))]

use crate::windows::{Rect, is_game_window};

/// The window class both Path of Exile games register (`ahk_class
/// POEWindowClass` in Exile UI's `modules/_functions.ahk`).
pub(crate) const POE_WINDOW_CLASS: &str = "POEWindowClass";

/// What a Windows window reports as its `app_id`: the executable's file
/// name, or the window class when the executable cannot be read. A window
/// of the game's class whose executable name the built-in rules do not know
/// (a renamed or regional client) reports the class instead, so that it is
/// still recognised.
pub(crate) fn app_id(exe: Option<&str>, class: &str, title: &str) -> String {
    let game_class = class.eq_ignore_ascii_case(POE_WINDOW_CLASS);
    match exe {
        Some(exe) if !game_class || is_game_window(exe, title).is_some() => exe.to_string(),
        _ if game_class => POE_WINDOW_CLASS.to_string(),
        _ => class.to_string(),
    }
}

/// Whether a window's frame covers its whole monitor: borderless
/// ("windowed fullscreen") and exclusive fullscreen both do.
pub(crate) fn covers(frame: Rect, monitor: Rect) -> bool {
    monitor.width > 0
        && monitor.height > 0
        && frame.x <= monitor.x
        && frame.y <= monitor.y
        && frame.x + frame.width >= monitor.x + monitor.width
        && frame.y + frame.height >= monitor.y + monitor.height
}

/// A Win32 `RECT` (left, top, right, bottom) as a [`Rect`]; `None` when empty.
pub(crate) fn rect_from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Option<Rect> {
    let (width, height) = (right.checked_sub(left)?, bottom.checked_sub(top)?);
    (width > 0 && height > 0).then_some(Rect {
        x: left,
        y: top,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::Game;

    #[test]
    fn app_id_prefers_the_executable() {
        assert_eq!(
            app_id(Some("PathOfExile_x64Steam.exe"), POE_WINDOW_CLASS, "Path of Exile 2"),
            "PathOfExile_x64Steam.exe"
        );
        assert_eq!(app_id(Some("firefox.exe"), "MozillaWindowClass", "x"), "firefox.exe");
        // Executable unreadable: the class stands in.
        assert_eq!(app_id(None, POE_WINDOW_CLASS, "Path of Exile"), POE_WINDOW_CLASS);
        assert_eq!(app_id(None, "Notepad", "x"), "Notepad");
        // A game window with an unknown executable name keeps being recognised.
        let id = app_id(Some("poe_renamed.exe"), "poewindowclass", "Path of Exile 2");
        // Off Windows any `.exe` titled like the game already counts (Wine,
        // Proton), so the executable name is kept there.
        if cfg!(windows) {
            assert_eq!(id, POE_WINDOW_CLASS);
        }
        assert_eq!(is_game_window(&id, "Path of Exile 2"), Some(Game::Poe2));
    }

    #[test]
    fn fullscreen_means_covering_the_monitor() {
        let monitor = Rect { x: 1920, y: 0, width: 2560, height: 1440 };
        assert!(covers(monitor, monitor));
        // Exclusive or borderless windows sometimes overhang by a few pixels.
        assert!(covers(Rect { x: 1912, y: -8, width: 2576, height: 1456 }, monitor));
        assert!(!covers(Rect { x: 1920, y: 0, width: 2560, height: 1400 }, monitor));
        assert!(!covers(Rect { x: 0, y: 0, width: 1920, height: 1080 }, monitor));
        assert!(!covers(monitor, Rect::default()));
    }

    #[test]
    fn rects_convert() {
        assert_eq!(
            rect_from_ltrb(-1920, 0, 0, 1080),
            Some(Rect { x: -1920, y: 0, width: 1920, height: 1080 })
        );
        assert_eq!(rect_from_ltrb(10, 10, 10, 20), None);
        assert_eq!(rect_from_ltrb(10, 10, 5, 20), None);
    }
}
