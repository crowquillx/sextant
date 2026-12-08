//! The Windows doctor report's verdicts, derived from plain facts so that
//! they are unit tested on every system (the probing lives in
//! `env_win32.rs`).

#![cfg_attr(not(windows), allow(dead_code))]

use crate::env_common::{Capability, Compositor, Status};

/// `SHQueryUserNotificationState`: an exclusive-fullscreen Direct3D
/// application is running (`QUNS_RUNNING_D3D_FULL_SCREEN`).
pub(crate) const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;

/// The raw facts a Windows [`Capabilities`](crate::env::Capabilities)
/// report is derived from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Always [`Compositor::Windows`].
    pub compositor: Compositor,
    /// Product name, display version and build, e.g. "Windows 10 Pro 22H2
    /// (build 19045)", when the registry tells.
    pub windows_version: Option<String>,
    /// Whether Sextant runs elevated (as administrator), when known.
    pub elevated: Option<bool>,
    /// `SHQueryUserNotificationState`, when it answered (`QUNS_*` value).
    pub notification_state: Option<i32>,
    /// Whether the foreground window's process has a higher integrity
    /// level than Sextant (keys and hotkeys are blocked for it), when known.
    pub foreground_blocked: Option<bool>,
}

/// The per-feature verdicts.
pub(crate) fn evaluate(facts: &Facts, elevation_remedy: &str) -> Vec<Capability> {
    let mut items = Vec::new();
    let blocked = facts.foreground_blocked == Some(true);

    items.push(Capability {
        name: "windows",
        status: Status::Ok,
        detail: facts
            .windows_version
            .clone()
            .unwrap_or_else(|| "version unknown (the registry did not tell)".into()),
        hint: None,
    });

    items.push(match facts.notification_state {
        Some(QUNS_RUNNING_D3D_FULL_SCREEN) => Capability {
            name: "overlay surfaces",
            status: Status::Degraded,
            detail: "an application runs in exclusive fullscreen right now; no window can appear \
                     above it"
                .into(),
            hint: Some(
                "set Path of Exile to \"Windowed Fullscreen\" (Options → Graphics → Display Mode)"
                    .into(),
            ),
        },
        _ => Capability {
            name: "overlay surfaces",
            status: Status::Ok,
            detail: "topmost windows above windowed and borderless-fullscreen games".into(),
            hint: Some(
                "exclusive fullscreen cannot be overlaid; use \"Windowed Fullscreen\" in the game"
                    .into(),
            ),
        },
    });

    items.push(if blocked {
        Capability {
            name: "synthetic input",
            status: Status::Missing,
            detail: "SendInput; the focused window runs with higher privileges, so Windows drops \
                     Sextant's keys for it"
                .into(),
            hint: Some(elevation_remedy.to_string()),
        }
    } else {
        Capability {
            name: "synthetic input",
            status: Status::Ok,
            detail: "SendInput by scan code (Unicode packets for other text); waits for you to \
                     release a hotkey's modifiers (GetAsyncKeyState)"
                .into(),
            hint: None,
        }
    });

    items.push(if blocked {
        Capability {
            name: "global hotkeys",
            status: Status::Degraded,
            detail: "low-level keyboard and mouse hooks; they are not called while the elevated \
                     window is focused"
                .into(),
            hint: Some(elevation_remedy.to_string()),
        }
    } else {
        Capability {
            name: "global hotkeys",
            status: Status::Ok,
            detail: "low-level keyboard and mouse hooks (mouse buttons and wheel included)".into(),
            hint: None,
        }
    });

    items.push(Capability {
        name: "focus tracking",
        status: Status::Ok,
        detail: "Win32 WinEvents (EVENT_SYSTEM_FOREGROUND), DWM window bounds, per-monitor DPI".into(),
        hint: None,
    });

    items.push(Capability {
        name: "clipboard",
        status: Status::Ok,
        detail: "Win32 clipboard (CF_UNICODETEXT) with change notifications; Sextant's own writes \
                 are kept out of clipboard history and cloud sync"
            .into(),
        hint: None,
    });

    items.push(match facts.elevated {
        Some(true) => Capability {
            name: "privileges",
            status: Status::Ok,
            detail: "Sextant runs as administrator; it reaches games whether or not they are \
                     elevated"
                .into(),
            hint: None,
        },
        Some(false) => Capability {
            name: "privileges",
            status: Status::Ok,
            detail: "Sextant runs without administrator rights; a game started as administrator \
                     would block its keys and hotkeys"
                .into(),
            hint: None,
        },
        None => Capability {
            name: "privileges",
            status: Status::Degraded,
            detail: "could not tell whether Sextant runs as administrator".into(),
            hint: Some(
                "if keys or hotkeys do nothing in the game, start the game without administrator \
                 rights"
                    .into(),
            ),
        },
    });

    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            compositor: Compositor::Windows,
            windows_version: Some("Windows 11 Pro 24H2 (build 26100)".into()),
            elevated: Some(false),
            notification_state: Some(5),
            foreground_blocked: Some(false),
        }
    }

    fn status(items: &[Capability], name: &str) -> Status {
        items.iter().find(|i| i.name == name).unwrap().status
    }

    #[test]
    fn a_normal_desktop_is_fully_usable() {
        let items = evaluate(&facts(), "remedy");
        assert!(items.iter().all(|i| i.status == Status::Ok), "{items:#?}");
        assert!(items[0].detail.contains("26100"));
    }

    #[test]
    fn an_elevated_game_blocks_keys_and_hides_hotkeys() {
        let items = evaluate(&Facts { foreground_blocked: Some(true), ..facts() }, "run it unelevated");
        assert_eq!(status(&items, "synthetic input"), Status::Missing);
        assert_eq!(status(&items, "global hotkeys"), Status::Degraded);
        let input = items.iter().find(|i| i.name == "synthetic input").unwrap();
        assert_eq!(input.hint.as_deref(), Some("run it unelevated"));
    }

    #[test]
    fn exclusive_fullscreen_is_called_out() {
        let items = evaluate(
            &Facts { notification_state: Some(QUNS_RUNNING_D3D_FULL_SCREEN), ..facts() },
            "",
        );
        assert_eq!(status(&items, "overlay surfaces"), Status::Degraded);
        let unknown = evaluate(&Facts { elevated: None, windows_version: None, ..facts() }, "");
        assert_eq!(status(&unknown, "privileges"), Status::Degraded);
        assert!(unknown[0].detail.contains("unknown"));
    }
}
