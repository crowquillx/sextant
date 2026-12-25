//! `wlr-foreign-toplevel` focus tracking, completed with X11 geometry.
//!
//! The Wayland protocol knows which toplevel is activated, its title, app id
//! and output, for native and XWayland windows alike, but neither position
//! nor size nor process. The XWayland backend knows exactly those for X11
//! windows. Running both and joining them on (class, title) gives a windowed
//! game its real box on labwc, river and other wlroots compositors.
//!
//! The X11 side is optional: without a reachable display, or after losing
//! it, the Wayland side carries on alone (and the X11 side is retried with
//! backoff).

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::Result;
use crate::status::{BackendState, Backoff};
use crate::windows::{Emitter, FocusBackend, FocusEvent, Found, Running, WindowInfo, spawn_thread, wlr, x11};

enum Message {
    Wayland(FocusEvent),
    X11(FocusEvent),
    Stop,
}

/// Completes the Wayland view of the focused window with what X11 knows
/// about its own active window, when both describe the same window.
pub(crate) fn merge(wayland: Option<&WindowInfo>, x11: Option<&WindowInfo>) -> Option<WindowInfo> {
    let mut window = wayland?.clone();
    let Some(x11) = x11 else {
        return Some(window);
    };
    // XWayland's window manager clears the X11 active window whenever a
    // native Wayland window takes focus, so an active X11 window *is* the
    // focused toplevel; the title guards the moment in which the two event
    // streams disagree. The app id is deliberately not compared:
    // compositors differ in whether they report an X11 window's class or
    // its instance name (labwc reports the instance, observed live).
    if window.title != x11.title {
        return Some(window);
    }
    window.xwayland = Some(true);
    window.pid = window.pid.or(x11.pid);
    if window.geometry.is_none() {
        // Only adopt a box that lies in the same coordinate space, which is
        // the case when X11 resolved the window to the same output.
        let same_output = match (&window.output, &x11.output) {
            (Some(a), Some(b)) => a == b,
            _ => window.output_geometry.is_none() || window.output_geometry == x11.output_geometry,
        };
        if same_output {
            window.geometry = x11.geometry;
            window.output = window.output.or_else(|| x11.output.clone());
            window.output_geometry = window.output_geometry.or(x11.output_geometry);
        }
    }
    Some(window)
}

fn sender(tx: &Sender<Message>, wrap: fn(FocusEvent) -> Message) -> Emitter {
    let tx = tx.clone();
    Emitter::with_sink(Box::new(move |event| {
        let _ = tx.send(wrap(event));
    }))
    .0
}

/// The state while X11 geometry is available, or is not for the reason in `missing`.
fn found(missing: Option<String>) -> Found {
    match missing {
        None => Found {
            state: BackendState::degraded(
                "geometry is known for fullscreen windows and for X11 windows (through XWayland); \
                 other windows have no known position or size",
            ),
            note: Some("X11 geometry through XWayland".to_string()),
        },
        Some(why) => Found {
            state: FocusBackend::WlrForeignToplevel.inherent_state(),
            note: Some(format!("no X11 geometry ({why})")),
        },
    }
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let (tx, rx): (Sender<Message>, Receiver<Message>) = channel();
    let wayland = wlr::start(sender(&tx, Message::Wayland))?;
    let x11_first = x11::start(sender(&tx, Message::X11));
    let found = Arc::new(Mutex::new(found(x11_first.as_ref().err().map(ToString::to_string))));
    let live = Arc::clone(&found);
    let stop_tx = tx.clone();
    let thread = spawn_thread("wlr+x11", move || {
        let mut x11_side = x11_first.ok();
        let mut backoff = Backoff::default();
        // XWayland may not be up yet (labwc and river start it on demand): a failed first
        // start is retried like a lost one, or a windowed game never gets its box.
        let mut retry_at: Option<Instant> = x11_side.is_none().then(|| Instant::now() + backoff.fail());
        let (mut from_wayland, mut from_x11): (Option<WindowInfo>, Option<WindowInfo>) =
            (None, None);
        let mut primed = false;
        let finish = |side: Option<Running>| {
            if let Some(side) = side {
                (side.stop)();
                let _ = side.thread.join();
            }
        };
        let report = |missing| *live.lock().unwrap_or_else(|p| p.into_inner()) = self::found(missing);
        loop {
            let message = match retry_at {
                Some(at) => {
                    match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                        Ok(message) => message,
                        Err(RecvTimeoutError::Timeout) => {
                            retry_at = None;
                            match x11::start(sender(&tx, Message::X11)) {
                                Ok(side) => {
                                    backoff.succeed();
                                    x11_side = Some(side);
                                    report(None);
                                }
                                Err(_) => retry_at = Some(Instant::now() + backoff.fail()),
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                None => match rx.recv() {
                    Ok(message) => message,
                    Err(_) => break,
                },
            };
            match message {
                Message::Stop => break,
                Message::Wayland(FocusEvent::Changed(window)) => {
                    from_wayland = window;
                    primed = true;
                }
                Message::Wayland(FocusEvent::Lost(reason)) => {
                    finish(x11_side.take());
                    finish(Some(wayland));
                    return emitter.lost(reason);
                }
                Message::X11(FocusEvent::Changed(window)) => from_x11 = window,
                Message::X11(FocusEvent::Lost(reason)) => {
                    // XWayland went away (compositors restart it on demand).
                    finish(x11_side.take());
                    from_x11 = None;
                    report(Some(reason));
                    retry_at = Some(Instant::now() + backoff.fail().max(Duration::from_secs(1)));
                }
            }
            if primed {
                emitter.focus(merge(from_wayland.as_ref(), from_x11.as_ref()));
            }
        }
        finish(x11_side.take());
        finish(Some(wayland));
    })?;
    let mut running = Running::new(
        thread,
        Box::new(move || {
            let _ = stop_tx.send(Message::Stop);
        }),
    );
    running.found = Some(found);
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::Rect;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn wayland() -> WindowInfo {
        WindowInfo {
            id: Some("7".into()),
            app_id: "steam_app_238960".into(),
            title: "Path of Exile".into(),
            output: Some("DP-1".into()),
            output_geometry: Some(rect(0, 0, 2560, 1440)),
            ..WindowInfo::default()
        }
    }

    fn x11() -> WindowInfo {
        WindowInfo {
            id: Some("0x400001".into()),
            app_id: "steam_app_238960".into(),
            title: "Path of Exile".into(),
            pid: Some(4242),
            geometry: Some(rect(320, 180, 1920, 1080)),
            output: Some("DP-1".into()),
            output_geometry: Some(rect(0, 0, 2560, 1440)),
            xwayland: Some(true),
            ..WindowInfo::default()
        }
    }

    #[test]
    fn windowed_x11_game_gets_its_real_box() {
        let merged = merge(Some(&wayland()), Some(&x11())).unwrap();
        assert_eq!(merged.geometry, Some(rect(320, 180, 1920, 1080)));
        assert_eq!(merged.pid, Some(4242));
        assert_eq!(merged.xwayland, Some(true));
        // The Wayland identity is kept.
        assert_eq!(merged.id.as_deref(), Some("7"));
        assert_eq!(
            merged.geometry_on_output(),
            Some(rect(320, 180, 1920, 1080))
        );
    }

    #[test]
    fn unrelated_or_missing_x11_window_changes_nothing() {
        let native = WindowInfo {
            app_id: "foot".into(),
            title: "sh".into(),
            ..wayland()
        };
        assert_eq!(merge(Some(&native), Some(&x11())), Some(native.clone()));
        assert_eq!(merge(Some(&native), None), Some(native));
        // Nothing focused on the Wayland side wins, whatever X11 still says.
        assert_eq!(merge(None, Some(&x11())), None);
    }

    #[test]
    fn instance_versus_class_app_ids_still_join() {
        // labwc reports the WM_CLASS instance, the X11 side the class.
        let by_instance = WindowInfo {
            app_id: "sextant-instance".into(),
            ..wayland()
        };
        let by_class = WindowInfo {
            app_id: "Xmessage".into(),
            ..x11()
        };
        let merged = merge(Some(&by_instance), Some(&by_class)).unwrap();
        assert_eq!(merged.geometry, Some(rect(320, 180, 1920, 1080)));
        // The compositor's own naming is kept.
        assert_eq!(merged.app_id, "sextant-instance");
    }

    #[test]
    fn known_geometry_and_other_outputs_are_respected() {
        // Fullscreen: the Wayland side already has the output's box.
        let fullscreen = WindowInfo {
            geometry: Some(rect(0, 0, 2560, 1440)),
            fullscreen: true,
            ..wayland()
        };
        let merged = merge(Some(&fullscreen), Some(&x11())).unwrap();
        assert_eq!(merged.geometry, Some(rect(0, 0, 2560, 1440)));
        // X11 placed the window on another output: its box is not adopted.
        let elsewhere = WindowInfo {
            output: Some("DP-2".into()),
            ..x11()
        };
        let merged = merge(Some(&wayland()), Some(&elsewhere)).unwrap();
        assert_eq!(merged.geometry, None);
        assert_eq!(merged.pid, Some(4242));
    }
}
