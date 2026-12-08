//! Focus tracking through the sway / i3 IPC protocol.
//!
//! One connection subscribes to `window` and `workspace` events; on each
//! event a second connection fetches the tree, in which the focused view and
//! the output it sits on are found. Not exercised against a live sway in
//! this crate's tests.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::windows::{Emitter, Rect, Running, WindowInfo, spawn_thread};

const MAGIC: &[u8; 6] = b"i3-ipc";
const SUBSCRIBE: u32 = 2;
const GET_TREE: u32 = 4;

/// Encodes one i3-ipc message.
pub(crate) fn encode(kind: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    out.extend_from_slice(&kind.to_ne_bytes());
    out.extend_from_slice(payload);
    out
}

/// Reads one i3-ipc message: (type, payload).
pub(crate) fn read_message(stream: &mut impl Read) -> Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 14];
    stream.read_exact(&mut header)?;
    if &header[..6] != MAGIC {
        return Err(Error::Ipc("sway: bad message magic".into()));
    }
    let len = u32::from_ne_bytes([header[6], header[7], header[8], header[9]]) as usize;
    let kind = u32::from_ne_bytes([header[10], header[11], header[12], header[13]]);
    if len > 64 * 1024 * 1024 {
        return Err(Error::Ipc("sway: oversized message".into()));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok((kind, payload))
}

fn rect(value: &Value) -> Option<Rect> {
    Some(Rect {
        x: value.get("x")?.as_i64()? as i32,
        y: value.get("y")?.as_i64()? as i32,
        width: value.get("width")?.as_i64()? as i32,
        height: value.get("height")?.as_i64()? as i32,
    })
}

/// Finds the focused view in a `GET_TREE` reply.
pub(crate) fn focused_in_tree(node: &Value) -> Option<WindowInfo> {
    fn walk<'a>(
        node: &'a Value,
        output: Option<&'a Value>,
    ) -> Option<(&'a Value, Option<&'a Value>)> {
        let output = if node.get("type").and_then(Value::as_str) == Some("output") {
            Some(node)
        } else {
            output
        };
        let is_view = node.get("pid").is_some_and(|pid| !pid.is_null())
            || node.get("app_id").is_some_and(|id| !id.is_null())
            || node.get("window").is_some_and(|w| !w.is_null());
        if is_view && node.get("focused").and_then(Value::as_bool) == Some(true) {
            return Some((node, output));
        }
        ["nodes", "floating_nodes"]
            .iter()
            .filter_map(|key| node.get(*key).and_then(Value::as_array))
            .flatten()
            .find_map(|child| walk(child, output))
    }
    let (view, output) = walk(node, None)?;
    let class = view
        .pointer("/window_properties/class")
        .and_then(Value::as_str);
    let app_id = view
        .get("app_id")
        .and_then(Value::as_str)
        .or(class)
        .unwrap_or_default();
    Some(WindowInfo {
        id: view
            .get("id")
            .and_then(Value::as_i64)
            .map(|id| id.to_string()),
        app_id: app_id.to_string(),
        title: view
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        pid: view
            .get("pid")
            .and_then(Value::as_i64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0),
        geometry: view.get("rect").and_then(rect),
        output: output
            .and_then(|o| o.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        output_geometry: output.and_then(|o| o.get("rect")).and_then(rect),
        fullscreen: view
            .get("fullscreen_mode")
            .and_then(Value::as_i64)
            .is_some_and(|mode| mode != 0),
        windowed_fullscreen: false,
        dpi: None,
        xwayland: view
            .get("shell")
            .and_then(Value::as_str)
            .map(|shell| shell == "xwayland"),
    })
}

fn query_tree(path: &Path) -> Result<Option<WindowInfo>> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&encode(GET_TREE, b""))?;
    let (_, payload) = read_message(&mut stream)?;
    Ok(focused_in_tree(&serde_json::from_slice(&payload)?))
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let path: PathBuf = std::env::var_os("SWAYSOCK")
        .or_else(|| std::env::var_os("I3SOCK"))
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::unsupported("sway IPC", "SWAYSOCK is not set"))?
        .into();
    let mut events = UnixStream::connect(&path)
        .map_err(|err| Error::unsupported("sway IPC socket", err.to_string()))?;
    events.write_all(&encode(SUBSCRIBE, br#"["window","workspace"]"#))?;
    let (_, reply) = read_message(&mut events)?;
    let reply: Value = serde_json::from_slice(&reply)?;
    if reply.get("success").and_then(Value::as_bool) != Some(true) {
        return Err(Error::Ipc(format!(
            "sway refused the subscription: {reply}"
        )));
    }
    let initial = query_tree(&path)?;
    let stopper = events.try_clone()?;
    let thread = spawn_thread("sway", move || {
        emitter.focus(initial);
        loop {
            if let Err(err) = read_message(&mut events) {
                return emitter.lost(format!("sway event stream ended: {err}"));
            }
            match query_tree(&path) {
                Ok(window) => emitter.focus(window),
                Err(err) => return emitter.lost(err.to_string()),
            }
        }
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
    fn message_round_trip() {
        let bytes = encode(GET_TREE, b"{}");
        assert_eq!(&bytes[..6], b"i3-ipc");
        let (kind, payload) = read_message(&mut bytes.as_slice()).unwrap();
        assert_eq!((kind, payload.as_slice()), (GET_TREE, b"{}".as_slice()));
        assert!(read_message(&mut b"not-i3-ipc-data-at-all".as_slice()).is_err());
    }

    #[test]
    fn finds_focused_view() {
        let tree = json!({
            "type": "root", "focused": false, "nodes": [
                {"type": "output", "name": "DP-1", "rect": {"x": 0, "y": 0, "width": 2560, "height": 1440},
                 "focused": false, "nodes": [
                    {"type": "workspace", "name": "1", "focused": false, "nodes": [
                        {"type": "con", "id": 7, "name": "foot", "app_id": "foot", "pid": 100, "focused": false,
                         "rect": {"x": 0, "y": 0, "width": 1280, "height": 1440}, "fullscreen_mode": 0,
                         "shell": "xdg_shell", "nodes": [], "floating_nodes": []}
                    ], "floating_nodes": [
                        {"type": "floating_con", "id": 9, "name": "Path of Exile", "app_id": null, "pid": 200,
                         "focused": true, "rect": {"x": 100, "y": 50, "width": 1920, "height": 1080},
                         "fullscreen_mode": 1, "shell": "xwayland",
                         "window_properties": {"class": "steam_app_238960", "title": "Path of Exile"},
                         "nodes": [], "floating_nodes": []}
                    ]}
                ]}
            ]
        });
        let info = focused_in_tree(&tree).unwrap();
        assert_eq!(info.app_id, "steam_app_238960");
        assert_eq!(info.id.as_deref(), Some("9"));
        assert_eq!(
            info.geometry,
            Some(Rect {
                x: 100,
                y: 50,
                width: 1920,
                height: 1080
            })
        );
        assert_eq!(info.output.as_deref(), Some("DP-1"));
        assert!(info.fullscreen);
        assert_eq!(info.xwayland, Some(true));
        // A focused workspace (empty desktop) is not a window.
        assert_eq!(
            focused_in_tree(&json!({"type": "workspace", "focused": true, "nodes": []})),
            None
        );
    }
}
