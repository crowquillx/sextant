//! Focus tracking through the X11 window manager state on XWayland.
//!
//! Every Wayland compositor that runs XWayland is also the X11 window
//! manager of that server and keeps the EWMH root properties up to date.
//! `_NET_ACTIVE_WINDOW` names the focused X11 window, or `None` while a
//! native Wayland window (or nothing) has focus. Path of Exile is an X11
//! client under Proton, so this is enough to answer "is the game focused,
//! and where is it" on compositors without a usable native protocol (KDE
//! Plasma, GNOME, COSMIC).
//!
//! What is read per window: `WM_CLASS`, `_NET_WM_NAME` (else `WM_NAME`),
//! `_NET_WM_PID`, `_NET_WM_STATE` (fullscreen), geometry translated to root
//! coordinates, and the RandR monitor it is on.
//!
//! Coordinates: X11 knows pixels of the XWayland screen. Where the
//! compositor scales XWayland (fractional scaling on KDE and GNOME) those
//! differ from the logical coordinates Wayland surfaces use, so each RandR
//! monitor is matched by name to the Wayland output and the window box is
//! rescaled into that output's logical box. When names cannot be matched
//! (and there is more than one output) X11 pixels are reported unchanged,
//! which is exact at scale 1.
//!
//! Exercised against labwc's XWayland in `tests/labwc.rs`; not against
//! Mutter, KWin or cosmic-comp, which this machine does not have.

use std::sync::{Arc, Mutex};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window,
};

use crate::error::{Error, Result};
use crate::status::BackendState;
use crate::windows::outputs::{LogicalOutput, logical_outputs};
use crate::windows::{Emitter, Found, Rect, Running, WindowInfo, spawn_thread};
use crate::wl;
use crate::x11::{self, X};

struct Atoms {
    net_active_window: Atom,
    net_supported: Atom,
    net_supporting_wm_check: Atom,
    net_wm_name: Atom,
    net_wm_pid: Atom,
    net_wm_state: Atom,
    net_wm_state_fullscreen: Atom,
    utf8_string: Atom,
}

impl Atoms {
    fn intern(x: &X) -> Result<Atoms> {
        Ok(Atoms {
            net_active_window: x.atom("_NET_ACTIVE_WINDOW")?,
            net_supported: x.atom("_NET_SUPPORTED")?,
            net_supporting_wm_check: x.atom("_NET_SUPPORTING_WM_CHECK")?,
            net_wm_name: x.atom("_NET_WM_NAME")?,
            net_wm_pid: x.atom("_NET_WM_PID")?,
            net_wm_state: x.atom("_NET_WM_STATE")?,
            net_wm_state_fullscreen: x.atom("_NET_WM_STATE_FULLSCREEN")?,
            utf8_string: x.atom("UTF8_STRING")?,
        })
    }
}

/// A RandR monitor in X11 pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Monitor {
    pub(crate) name: String,
    pub(crate) rect: Rect,
}

/// Splits a `WM_CLASS` value (`instance\0class\0`) into its two strings.
pub(crate) fn parse_wm_class(value: &[u8]) -> (String, String) {
    let mut parts = value
        .split(|b| *b == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned());
    let instance = parts.next().unwrap_or_default();
    let class = parts.next().unwrap_or_default();
    (instance, class)
}

/// The identifier compositors report as the app id of an X11 window: the
/// class, or the instance when the class is empty.
pub(crate) fn app_id_from_wm_class(value: &[u8]) -> String {
    let (instance, class) = parse_wm_class(value);
    if class.is_empty() { instance } else { class }
}

/// Decodes a text property: UTF-8 for `UTF8_STRING`, Latin-1 for `STRING`.
pub(crate) fn decode_text(value: &[u8], utf8: bool) -> String {
    let end = value.iter().position(|b| *b == 0).unwrap_or(value.len());
    let value = &value[..end];
    if utf8 {
        String::from_utf8_lossy(value).into_owned()
    } else {
        value.iter().map(|b| char::from(*b)).collect()
    }
}

fn overlap(a: Rect, b: Rect) -> i64 {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    if w <= 0 || h <= 0 {
        0
    } else {
        i64::from(w) * i64::from(h)
    }
}

/// The monitor showing most of `window` (the first one on a tie; none when
/// the window is entirely off-screen).
pub(crate) fn monitor_for(window: Rect, monitors: &[Monitor]) -> Option<&Monitor> {
    let mut best: Option<(&Monitor, i64)> = None;
    for monitor in monitors {
        let area = overlap(window, monitor.rect);
        if area > 0 && best.is_none_or(|(_, most)| area > most) {
            best = Some((monitor, area));
        }
    }
    best.map(|(monitor, _)| monitor)
}

/// The Wayland output a RandR monitor corresponds to: by name, or the only
/// one when both sides have exactly one.
pub(crate) fn logical_for<'a>(
    monitor: &Monitor,
    monitors: &[Monitor],
    outputs: &'a [LogicalOutput],
) -> Option<&'a LogicalOutput> {
    outputs
        .iter()
        .find(|output| output.name == monitor.name)
        .or_else(|| (monitors.len() == 1 && outputs.len() == 1).then(|| &outputs[0]))
}

/// Converts a window box from X11 pixels into logical coordinates, given the
/// monitor it is on and that monitor's logical box.
pub(crate) fn to_logical(window: Rect, monitor: Rect, logical: Rect) -> Rect {
    if monitor.width <= 0 || monitor.height <= 0 {
        return window;
    }
    let sx = f64::from(logical.width) / f64::from(monitor.width);
    let sy = f64::from(logical.height) / f64::from(monitor.height);
    let scale = |value: i32, factor: f64| (f64::from(value) * factor).round() as i32;
    Rect {
        x: logical.x + scale(window.x - monitor.x, sx),
        y: logical.y + scale(window.y - monitor.y, sy),
        width: scale(window.width, sx),
        height: scale(window.height, sy),
    }
}

/// Places a window (X11 pixels) on its output: returns the window box, the
/// output name and the output box, in logical coordinates where the output
/// could be matched, else in X11 pixels.
pub(crate) fn place(
    window: Rect,
    monitors: &[Monitor],
    outputs: &[LogicalOutput],
) -> (Rect, Option<String>, Option<Rect>) {
    let Some(monitor) = monitor_for(window, monitors) else {
        return (window, None, None);
    };
    match logical_for(monitor, monitors, outputs) {
        Some(output) => (
            to_logical(window, monitor.rect, output.rect),
            Some(output.name.clone()),
            Some(output.rect),
        ),
        None => (window, Some(monitor.name.clone()), Some(monitor.rect)),
    }
}

struct Tracker {
    x: X,
    atoms: Atoms,
    active: Option<Window>,
    monitors: Vec<Monitor>,
    outputs: Vec<LogicalOutput>,
    has_randr: bool,
}

impl Tracker {
    fn property(&self, window: Window, atom: Atom) -> Result<Option<(Atom, Vec<u8>)>> {
        let reply = self
            .x
            .conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 1 << 20)?
            .reply()?;
        Ok((reply.type_ != x11rb::NONE).then_some((reply.type_, reply.value)))
    }

    fn cardinals(&self, window: Window, atom: Atom) -> Result<Vec<u32>> {
        let reply = self
            .x
            .conn
            .get_property(false, window, atom, AtomEnum::ANY, 0, 1 << 16)?
            .reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    /// Whether the window manager maintains `_NET_ACTIVE_WINDOW`.
    fn check_window_manager(&self) -> Result<()> {
        let root = self.x.root;
        let has_wm = !self
            .cardinals(root, self.atoms.net_supporting_wm_check)?
            .is_empty();
        let supported = self
            .cardinals(root, self.atoms.net_supported)?
            .contains(&self.atoms.net_active_window);
        let present = self.property(root, self.atoms.net_active_window)?.is_some();
        if supported || present {
            return Ok(());
        }
        Err(Error::unsupported(
            "_NET_ACTIVE_WINDOW",
            if has_wm {
                "the window manager on this X11 display does not publish the active window"
            } else {
                "no window manager is running on this X11 display (is this really the session's XWayland?)"
            },
        ))
    }

    fn refresh_monitors(&mut self) {
        self.monitors = self.read_monitors().unwrap_or_default();
        // The Wayland side is optional: without it (a plain X11 session, or a
        // compositor hiding outputs) X11 pixels are used as they are.
        self.outputs = logical_outputs().unwrap_or_default();
    }

    fn read_monitors(&self) -> Result<Vec<Monitor>> {
        let mut monitors = Vec::new();
        if self.has_randr {
            let reply = self
                .x
                .conn
                .randr_get_monitors(self.x.root, true)?
                .reply()?;
            for info in reply.monitors {
                let name = self.x.conn.get_atom_name(info.name)?.reply()?.name;
                monitors.push(Monitor {
                    name: String::from_utf8_lossy(&name).into_owned(),
                    rect: Rect {
                        x: i32::from(info.x),
                        y: i32::from(info.y),
                        width: i32::from(info.width),
                        height: i32::from(info.height),
                    },
                });
            }
        }
        if monitors.is_empty() {
            let geometry = self.x.conn.get_geometry(self.x.root)?.reply()?;
            monitors.push(Monitor {
                name: "screen".into(),
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: i32::from(geometry.width),
                    height: i32::from(geometry.height),
                },
            });
        }
        Ok(monitors)
    }

    /// Reads `_NET_ACTIVE_WINDOW` and moves our event selection to it.
    fn refresh_active(&mut self) -> Result<()> {
        let active = self
            .cardinals(self.x.root, self.atoms.net_active_window)?
            .first()
            .copied()
            .filter(|window| *window != x11rb::NONE);
        if active == self.active {
            return Ok(());
        }
        if let Some(old) = self.active.take() {
            // The old window may be gone already; that error is expected.
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
            if let Ok(cookie) = self.x.conn.change_window_attributes(old, &aux) {
                cookie.ignore_error();
            }
        }
        if let Some(window) = active {
            let aux = ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY);
            self.x
                .conn
                .change_window_attributes(window, &aux)?
                .ignore_error();
        }
        self.active = active;
        Ok(())
    }

    /// Describes the active window. A window that vanished mid-query (an X11
    /// error on any request) is reported as "nothing focused"; the root
    /// property change that follows brings the next state.
    fn describe(&self) -> Result<Option<WindowInfo>> {
        let Some(window) = self.active else {
            return Ok(None);
        };
        match self.describe_window(window) {
            Ok(info) => Ok(Some(info)),
            Err(Error::Ipc(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn describe_window(&self, window: Window) -> Result<WindowInfo> {
        let conn = &self.x.conn;
        let app_id = self
            .property(window, AtomEnum::WM_CLASS.into())?
            .map(|(_, value)| app_id_from_wm_class(&value))
            .unwrap_or_default();
        let title = match self.property(window, self.atoms.net_wm_name)? {
            Some((_, value)) => decode_text(&value, true),
            None => self
                .property(window, AtomEnum::WM_NAME.into())?
                .map(|(kind, value)| decode_text(&value, kind == self.atoms.utf8_string))
                .unwrap_or_default(),
        };
        let pid = self
            .cardinals(window, self.atoms.net_wm_pid)?
            .first()
            .copied()
            .filter(|pid| *pid > 0);
        let state_fullscreen = self
            .cardinals(window, self.atoms.net_wm_state)?
            .contains(&self.atoms.net_wm_state_fullscreen);
        let geometry = conn.get_geometry(window)?.reply()?;
        let origin = conn
            .translate_coordinates(window, self.x.root, 0, 0)?
            .reply()?;
        let pixels = Rect {
            x: i32::from(origin.dst_x),
            y: i32::from(origin.dst_y),
            width: i32::from(geometry.width),
            height: i32::from(geometry.height),
        };
        let (rect, output, output_geometry) = place(pixels, &self.monitors, &self.outputs);
        Ok(WindowInfo {
            id: Some(format!("0x{window:x}")),
            app_id,
            title,
            pid,
            geometry: Some(rect),
            output,
            output_geometry,
            // Borderless-fullscreen games often cover the output without
            // setting the EWMH state.
            fullscreen: state_fullscreen || output_geometry == Some(rect),
            windowed_fullscreen: false,
            dpi: None,
            xwayland: Some(true),
        })
    }

    /// Handles one event; returns whether the reported window may have changed.
    fn handle(&mut self, event: Event) -> Result<bool> {
        match event {
            Event::PropertyNotify(event)
                if event.window == self.x.root && event.atom == self.atoms.net_active_window =>
            {
                self.refresh_active()?;
                Ok(true)
            }
            Event::PropertyNotify(event) => Ok(Some(event.window) == self.active),
            Event::ConfigureNotify(event) => Ok(Some(event.window) == self.active),
            Event::DestroyNotify(event) => Ok(Some(event.window) == self.active),
            Event::UnmapNotify(event) => Ok(Some(event.window) == self.active),
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                self.refresh_monitors();
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let x = x11::connect()?;
    let atoms = Atoms::intern(&x)?;
    let has_randr = x
        .conn
        .extension_information(randr::X11_EXTENSION_NAME)?
        .is_some()
        && x.conn
            .randr_query_version(1, 5)?
            .reply()
            .is_ok_and(|v| (v.major_version, v.minor_version) >= (1, 5));
    let mut tracker = Tracker {
        x,
        atoms,
        active: None,
        monitors: Vec::new(),
        outputs: Vec::new(),
        has_randr,
    };
    tracker.check_window_manager()?;
    let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    tracker
        .x
        .conn
        .change_window_attributes(tracker.x.root, &aux)?
        .check()?;
    if has_randr {
        tracker
            .x
            .conn
            .randr_select_input(
                tracker.x.root,
                randr::NotifyMask::SCREEN_CHANGE
                    | randr::NotifyMask::CRTC_CHANGE
                    | randr::NotifyMask::OUTPUT_CHANGE,
            )?
            .ignore_error();
    }
    tracker.refresh_monitors();
    tracker.refresh_active()?;
    let initial = tracker.describe()?;

    let matched = tracker
        .monitors
        .iter()
        .all(|monitor| logical_for(monitor, &tracker.monitors, &tracker.outputs).is_some());
    let mut state = crate::windows::FocusBackend::XWayland.inherent_state();
    if !matched && let BackendState::Degraded { reason, .. } = &mut state {
        reason.push_str(
            "; the X11 monitors could not be matched to Wayland outputs, so window positions \
             are in X11 pixels (exact only at scale 1)",
        );
    }
    let note = format!(
        "{} X11 monitor(s), {} matched to Wayland outputs",
        tracker.monitors.len(),
        tracker
            .monitors
            .iter()
            .filter(|m| logical_for(m, &tracker.monitors, &tracker.outputs).is_some())
            .count()
    );

    let (wake_read, wake_write) = wl::waker()?;
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let thread = spawn_thread("x11", move || {
        emitter.focus(initial);
        let outcome = (|| -> Result<()> {
            loop {
                let mut dirty = false;
                while let Some(event) = tracker.x.conn.poll_for_event()? {
                    dirty |= tracker.handle(event)?;
                }
                if dirty {
                    let window = tracker.describe()?;
                    emitter.focus(window);
                    // Describing sent requests; their replies may have queued events.
                    continue;
                }
                tracker.x.wait(&[wake_read.fd()], None)?;
                if stop_rx.try_recv().is_ok() {
                    return Ok(());
                }
            }
        })();
        if let Err(err) = outcome {
            emitter.lost(format!("XWayland: {err}"));
        }
    })?;
    let mut running = Running::new(
        thread,
        Box::new(move || {
            let _ = stop_tx.send(());
            wake_write.wake();
        }),
    );
    running.found = Some(Arc::new(Mutex::new(Found { state, note: Some(note) })));
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn monitor(name: &str, rect: Rect) -> Monitor {
        Monitor {
            name: name.into(),
            rect,
        }
    }

    fn output(name: &str, rect: Rect) -> LogicalOutput {
        LogicalOutput {
            name: name.into(),
            rect,
        }
    }

    #[test]
    fn wm_class_and_titles() {
        assert_eq!(
            parse_wm_class(b"steam_app_238960\0steam_app_238960\0"),
            ("steam_app_238960".into(), "steam_app_238960".into())
        );
        assert_eq!(
            app_id_from_wm_class(b"pathofexile.exe\0pathofexile.exe\0"),
            "pathofexile.exe"
        );
        // xev-style: instance from -name, class fixed.
        assert_eq!(app_id_from_wm_class(b"Path of Exile\0Xev\0"), "Xev");
        assert_eq!(app_id_from_wm_class(b"only-instance\0"), "only-instance");
        assert_eq!(app_id_from_wm_class(b""), "");
        assert_eq!(decode_text("Path of Exile 2".as_bytes(), true), "Path of Exile 2");
        assert_eq!(decode_text("Ångström".as_bytes(), true), "Ångström");
        assert_eq!(decode_text(&[0xc5, b'n', b'g'], false), "Ång");
        assert_eq!(decode_text(b"title\0junk", true), "title");
    }

    #[test]
    fn picks_the_monitor_showing_most_of_the_window() {
        let monitors = [
            monitor("DP-1", rect(0, 0, 1920, 1080)),
            monitor("DP-2", rect(1920, 0, 2560, 1440)),
        ];
        assert_eq!(
            monitor_for(rect(100, 100, 800, 600), &monitors).unwrap().name,
            "DP-1"
        );
        assert_eq!(
            monitor_for(rect(1900, 0, 800, 600), &monitors).unwrap().name,
            "DP-2"
        );
        assert_eq!(
            monitor_for(rect(1920, 0, 2560, 1440), &monitors).unwrap().name,
            "DP-2"
        );
        assert!(monitor_for(rect(9000, 9000, 10, 10), &monitors).is_none());
    }

    #[test]
    fn unscaled_outputs_keep_coordinates() {
        let monitors = [
            monitor("DP-1", rect(0, 0, 1920, 1080)),
            monitor("DP-2", rect(1920, 0, 2560, 1440)),
        ];
        let outputs = [
            output("DP-1", rect(0, 0, 1920, 1080)),
            output("DP-2", rect(1920, 0, 2560, 1440)),
        ];
        let (window, name, on) = place(rect(2000, 100, 800, 600), &monitors, &outputs);
        assert_eq!(window, rect(2000, 100, 800, 600));
        assert_eq!(name.as_deref(), Some("DP-2"));
        assert_eq!(on, Some(rect(1920, 0, 2560, 1440)));
    }

    #[test]
    fn scaled_xwayland_is_converted_to_logical_coordinates() {
        // KDE at 150 %: XWayland sees physical pixels, Wayland sees logical ones.
        let monitors = [
            monitor("DP-1", rect(0, 0, 3840, 2160)),
            monitor("HDMI-A-1", rect(3840, 0, 1920, 1080)),
        ];
        let outputs = [
            output("DP-1", rect(0, 0, 2560, 1440)),
            output("HDMI-A-1", rect(2560, 0, 1920, 1080)),
        ];
        // Fullscreen on the scaled output.
        let (window, name, on) = place(rect(0, 0, 3840, 2160), &monitors, &outputs);
        assert_eq!((window, name.as_deref()), (rect(0, 0, 2560, 1440), Some("DP-1")));
        assert_eq!(on, Some(window));
        // Windowed on the scaled output.
        let (window, _, _) = place(rect(300, 150, 1920, 1080), &monitors, &outputs);
        assert_eq!(window, rect(200, 100, 1280, 720));
        // On the unscaled output to its right, whose origin differs between the two spaces.
        let (window, name, _) = place(rect(3840 + 100, 50, 800, 600), &monitors, &outputs);
        assert_eq!((window, name.as_deref()), (rect(2660, 50, 800, 600), Some("HDMI-A-1")));
    }

    #[test]
    fn unmatched_names_fall_back_sensibly() {
        // One output on each side: they are the same output whatever it is called.
        let monitors = [monitor("XWAYLAND0", rect(0, 0, 3840, 2160))];
        let outputs = [output("eDP-1", rect(0, 0, 1920, 1080))];
        let (window, name, _) = place(rect(0, 0, 3840, 2160), &monitors, &outputs);
        assert_eq!((window, name.as_deref()), (rect(0, 0, 1920, 1080), Some("eDP-1")));
        // Several unmatched outputs: X11 pixels, X11 names.
        let monitors = [
            monitor("XWAYLAND0", rect(0, 0, 1920, 1080)),
            monitor("XWAYLAND1", rect(1920, 0, 1920, 1080)),
        ];
        let outputs = [
            output("DP-1", rect(0, 0, 1920, 1080)),
            output("DP-2", rect(1920, 0, 1920, 1080)),
        ];
        let (window, name, on) = place(rect(2000, 0, 800, 600), &monitors, &outputs);
        assert_eq!(window, rect(2000, 0, 800, 600));
        assert_eq!(name.as_deref(), Some("XWAYLAND1"));
        assert_eq!(on, Some(rect(1920, 0, 1920, 1080)));
        // No Wayland side at all (plain X11 session).
        let (window, name, _) = place(rect(10, 10, 100, 100), &monitors, &[]);
        assert_eq!((window, name.as_deref()), (rect(10, 10, 100, 100), Some("XWAYLAND0")));
        // Off-screen window: geometry only.
        assert_eq!(place(rect(-5000, 0, 10, 10), &monitors, &outputs).1, None);
    }
}
