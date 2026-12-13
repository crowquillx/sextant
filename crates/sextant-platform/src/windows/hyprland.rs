//! Focus tracking through Hyprland's sockets.
//!
//! `.socket2.sock` streams `EVENT>>DATA` lines; whenever one may have changed
//! the focused window we ask `.socket.sock` for `j/activewindow` (and
//! `j/monitors` for the output box). Not exercised against a live Hyprland in
//! this crate's tests; the parsers are unit-tested with recorded shapes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::windows::{Emitter, Rect, Running, WindowInfo, spawn_thread};

pub(crate) fn socket_dir() -> Result<PathBuf> {
    let signature = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            Error::unsupported("Hyprland IPC", "HYPRLAND_INSTANCE_SIGNATURE is not set")
        })?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let modern = PathBuf::from(&runtime).join("hypr").join(&signature);
    if modern.exists() {
        return Ok(modern);
    }
    // Hyprland before 0.40 kept its sockets in /tmp.
    Ok(PathBuf::from("/tmp/hypr").join(signature))
}

pub(crate) fn request(dir: &std::path::Path, command: &str) -> Result<Value> {
    let mut stream = UnixStream::connect(dir.join(".socket.sock"))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(command.as_bytes())?;
    // A window title is passed on as the application set it, which need not be UTF-8.
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply)?;
    Ok(serde_json::from_str(&String::from_utf8_lossy(&reply))?)
}

/// The next line of the event socket, or `None` at its end. A line that is not UTF-8 (a
/// window title in another encoding) is read with replacement characters rather than ending
/// the stream, as `BufRead::lines` would.
fn next_event(reader: &mut impl BufRead, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    buf.clear();
    if reader.read_until(b'\n', buf)? == 0 {
        return Ok(None);
    }
    Ok(Some(String::from_utf8_lossy(buf).trim_end_matches(['\n', '\r']).to_string()))
}

/// How often a failed `activewindow` query is repeated before the backend gives up.
const QUERY_RETRIES: usize = 3;
const QUERY_RETRY_PAUSE: Duration = Duration::from_millis(150);

fn pair(value: &Value) -> Option<(i32, i32)> {
    let list = value.as_array()?;
    Some((
        list.first()?.as_i64()? as i32,
        list.get(1)?.as_i64()? as i32,
    ))
}

/// Converts `j/activewindow` (+ `j/monitors`) replies into a [`WindowInfo`].
pub(crate) fn parse_active(window: &Value, monitors: &Value) -> Option<WindowInfo> {
    // Hyprland answers `{}` when nothing is focused.
    let address = window.get("address")?.as_str()?;
    let geometry = match (
        window.get("at").and_then(pair),
        window.get("size").and_then(pair),
    ) {
        (Some((x, y)), Some((width, height))) => Some(Rect {
            x,
            y,
            width,
            height,
        }),
        _ => None,
    };
    let monitor = window
        .get("monitor")
        .and_then(Value::as_i64)
        .and_then(|id| {
            monitors
                .as_array()?
                .iter()
                .find(|m| m.get("id").and_then(Value::as_i64) == Some(id))
        });
    let output_geometry = monitor.and_then(|m| {
        let scale = m
            .get("scale")
            .and_then(Value::as_f64)
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0);
        let mut width = (m.get("width")?.as_f64()? / scale).round() as i32;
        let mut height = (m.get("height")?.as_f64()? / scale).round() as i32;
        // Transforms 1, 3, 5 and 7 are the 90° rotations.
        if m.get("transform")
            .and_then(Value::as_i64)
            .is_some_and(|t| t % 2 == 1)
        {
            std::mem::swap(&mut width, &mut height);
        }
        Some(Rect {
            x: m.get("x")?.as_i64()? as i32,
            y: m.get("y")?.as_i64()? as i32,
            width,
            height,
        })
    });
    // `fullscreen` was a bool, then an integer mode (0 none, 1 maximized, 2 fullscreen).
    let fullscreen = match window.get("fullscreen") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(mode)) => mode.as_i64().is_some_and(|mode| mode >= 2),
        _ => false,
    };
    Some(WindowInfo {
        id: Some(address.to_string()),
        app_id: window
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        title: window
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pid: window
            .get("pid")
            .and_then(Value::as_i64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0),
        geometry,
        output: monitor
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        output_geometry,
        fullscreen,
        windowed_fullscreen: false,
        dpi: None,
        xwayland: window.get("xwayland").and_then(Value::as_bool),
    })
}

/// Whether a socket2 event can change what [`parse_active`] reports.
pub(crate) fn is_relevant(line: &str) -> bool {
    let event = line.split(">>").next().unwrap_or_default();
    matches!(
        event,
        "activewindow"
            | "activewindowv2"
            | "windowtitle"
            | "windowtitlev2"
            | "fullscreen"
            | "movewindow"
            | "movewindowv2"
            | "closewindow"
            | "openwindow"
            | "changefloatingmode"
            | "workspace"
            | "workspacev2"
            | "focusedmon"
            | "focusedmonv2"
            | "monitoradded"
            | "monitorremoved"
            | "configreloaded"
    )
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let dir = socket_dir()?;
    let events = UnixStream::connect(dir.join(".socket2.sock"))
        .map_err(|err| Error::unsupported("Hyprland event socket", err.to_string()))?;
    let stopper = events.try_clone()?;
    let query = move || -> Result<Option<WindowInfo>> {
        let window = request(&dir, "j/activewindow")?;
        let monitors = request(&dir, "j/monitors").unwrap_or(Value::Null);
        Ok(parse_active(&window, &monitors))
    };
    let initial = query()?;
    let thread = spawn_thread("hyprland", move || {
        emitter.focus(initial);
        let mut events = BufReader::new(events);
        let mut buf = Vec::new();
        loop {
            let line = match next_event(&mut events, &mut buf) {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(err) => return emitter.lost(format!("reading Hyprland's events failed: {err}")),
            };
            if !is_relevant(&line) {
                continue;
            }
            // One slow answer (the compositor busy for a moment) is not the
            // end of the session: ask again before giving up.
            let mut answer = query();
            for _ in 0..QUERY_RETRIES {
                if answer.is_ok() {
                    break;
                }
                std::thread::sleep(QUERY_RETRY_PAUSE);
                answer = query();
            }
            match answer {
                Ok(window) => emitter.focus(window),
                Err(err) => return emitter.lost(format!("Hyprland stopped answering: {err}")),
            }
        }
        emitter.lost("Hyprland closed the event socket");
    })?;
    Ok(Running::new(
        thread,
        Box::new(move || {
            let _ = stopper.shutdown(Shutdown::Both);
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_title_that_is_not_utf8_does_not_end_the_events() {
        let mut stream = std::io::Cursor::new(b"windowtitlev2>>55d0,caf\xe9\nactivewindowv2>>55d0\r\nlast".to_vec());
        let mut buf = Vec::new();
        assert_eq!(next_event(&mut stream, &mut buf).unwrap().as_deref(), Some("windowtitlev2>>55d0,caf\u{fffd}"));
        assert_eq!(next_event(&mut stream, &mut buf).unwrap().as_deref(), Some("activewindowv2>>55d0"));
        assert_eq!(next_event(&mut stream, &mut buf).unwrap().as_deref(), Some("last"));
        assert_eq!(next_event(&mut stream, &mut buf).unwrap(), None);
    }

    #[test]
    fn parses_active_window() {
        let window = json!({
            "address": "0x55d0c0ffee", "mapped": true, "hidden": false,
            "at": [1920, 0], "size": [2560, 1440],
            "workspace": {"id": 2, "name": "2"}, "floating": false, "monitor": 1,
            "class": "steam_app_2694490", "title": "Path of Exile 2",
            "pid": 4242, "xwayland": true, "fullscreen": 2, "fullscreenClient": 2
        });
        let monitors = json!([
            {"id": 0, "name": "DP-1", "width": 1920, "height": 1080, "x": 0, "y": 0, "scale": 1.0, "transform": 0},
            {"id": 1, "name": "DP-2", "width": 3840, "height": 2160, "x": 1920, "y": 0, "scale": 1.5, "transform": 0}
        ]);
        let info = parse_active(&window, &monitors).unwrap();
        assert_eq!(info.app_id, "steam_app_2694490");
        assert_eq!(info.pid, Some(4242));
        assert_eq!(
            info.geometry,
            Some(Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(info.output.as_deref(), Some("DP-2"));
        assert_eq!(
            info.output_geometry,
            Some(Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440
            })
        );
        assert!(info.fullscreen);
        assert_eq!(info.xwayland, Some(true));
        assert_eq!(info.game(), Some(crate::windows::Game::Poe2));
    }

    #[test]
    fn handles_no_focus_and_old_fullscreen_flag() {
        assert_eq!(parse_active(&json!({}), &Value::Null), None);
        let window = json!({"address": "0x1", "class": "foot", "title": "t", "fullscreen": true, "monitor": 0});
        let info = parse_active(&window, &Value::Null).unwrap();
        assert!(info.fullscreen);
        assert_eq!(info.output, None);
        let maximized = json!({"address": "0x1", "fullscreen": 1});
        assert!(!parse_active(&maximized, &Value::Null).unwrap().fullscreen);
    }

    #[test]
    fn filters_events() {
        assert!(is_relevant("activewindow>>foot,~"));
        assert!(is_relevant("fullscreen>>1"));
        assert!(!is_relevant("submap>>resize"));
        assert!(!is_relevant("garbage"));
    }
}
