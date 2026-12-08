//! Focus tracking through niri's IPC.
//!
//! One connection sends the JSON string `"EventStream"`; niri answers
//! `{"Ok":"Handled"}` and then streams one JSON event per line, starting
//! with the full state (`WorkspacesChanged`, `WindowsChanged`). Outputs are
//! not part of the stream: they are fetched with `"Outputs"` on a second
//! connection, at start and whenever workspaces or the configuration change.
//!
//! JSON shapes are those of the `niri-ipc` crate (read at version 26.4.0:
//! `Window`, `WindowLayout`, `Workspace`, `Output`, `LogicalOutput`, `Event`),
//! which serialises with serde's default externally-tagged enums and tuples
//! as arrays.
//!
//! Geometry. `Window::layout` carries `window_size`,
//! `window_offset_in_tile` and, for some windows,
//! `tile_pos_in_workspace_view`: the tile's position in the workspace view,
//! whose origin is the top-left corner of the output (see
//! `ScrollingSpace::tiles_with_ipc_layouts` in niri's `src/layout/scrolling.rs`:
//! the view is `Rectangle::from_size(view_size)`). A window's global box is
//! therefore `output.logical.(x, y) + tile_pos + window_offset_in_tile` with
//! size `window_size`. The position is present
//!
//! * for floating windows, and
//! * for tiled windows that intersect the view, on niri releases after
//!   25.11 (25.11 itself reports it for floating windows only).
//!
//! Where it is absent the window's geometry is unknown and reported as such.
//! niri has no fullscreen flag in its IPC: a window is taken to be fullscreen
//! when its box equals its output's.
//!
//! Not exercised against a live niri: the parsers run against fixtures built
//! from the type definitions above.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::{Error, Result};
use crate::windows::{Emitter, Rect, Running, WindowInfo, spawn_thread};

/// How stale the output list may get before a focus change refreshes it
/// (temporary `niri msg output` changes produce no event).
const OUTPUT_MAX_AGE: Duration = Duration::from_secs(5);

/// niri's state as rebuilt from events.
#[derive(Default)]
pub(crate) struct Model {
    windows: HashMap<u64, Value>,
    /// Workspace id -> output name.
    workspaces: HashMap<u64, Option<String>>,
    /// Output name -> logical box.
    outputs: HashMap<String, Rect>,
    focused: Option<u64>,
}

/// What an event means for the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    /// Nothing we track changed.
    None,
    /// The focused window or its properties may have changed.
    Focus,
    /// As [`Effect::Focus`], and the outputs should be fetched again.
    Outputs,
}

fn pair_f64(value: &Value) -> Option<(f64, f64)> {
    let list = value.as_array()?;
    Some((list.first()?.as_f64()?, list.get(1)?.as_f64()?))
}

/// Parses the reply to `"Outputs"`: `{"Ok":{"Outputs":{"<name>":{..,"logical":{..}}}}}`.
/// Disabled outputs (`"logical": null`) are left out.
pub(crate) fn parse_outputs(reply: &Value) -> Result<HashMap<String, Rect>> {
    if let Some(err) = reply.get("Err") {
        return Err(Error::Ipc(format!("niri: {err}")));
    }
    let outputs = reply
        .get("Ok")
        .and_then(|ok| ok.get("Outputs"))
        .and_then(Value::as_object)
        .ok_or_else(|| Error::Ipc("niri: unexpected reply to the Outputs request".into()))?;
    let mut boxes = HashMap::new();
    for (name, output) in outputs {
        let Some(logical) = output.get("logical").filter(|l| !l.is_null()) else {
            continue;
        };
        let int = |key: &str| logical.get(key).and_then(Value::as_i64).map(|v| v as i32);
        if let (Some(x), Some(y), Some(width), Some(height)) =
            (int("x"), int("y"), int("width"), int("height"))
        {
            boxes.insert(
                name.clone(),
                Rect {
                    x,
                    y,
                    width,
                    height,
                },
            );
        }
    }
    Ok(boxes)
}

impl Model {
    fn upsert(&mut self, window: &Value) {
        let Some(id) = window.get("id").and_then(Value::as_u64) else {
            return;
        };
        if window.get("is_focused").and_then(Value::as_bool) == Some(true) {
            self.focused = Some(id);
        } else if self.focused == Some(id) {
            self.focused = None;
        }
        self.windows.insert(id, window.clone());
    }

    pub(crate) fn set_outputs(&mut self, outputs: HashMap<String, Rect>) {
        self.outputs = outputs;
    }

    /// Applies one event line.
    pub(crate) fn apply(&mut self, event: &Value) -> Effect {
        if let Some(body) = event.get("WindowsChanged") {
            self.windows.clear();
            self.focused = None;
            for window in body
                .get("windows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                self.upsert(window);
            }
        } else if let Some(body) = event.get("WindowOpenedOrChanged") {
            if let Some(window) = body.get("window") {
                self.upsert(window);
            }
        } else if let Some(body) = event.get("WindowClosed") {
            if let Some(id) = body.get("id").and_then(Value::as_u64) {
                self.windows.remove(&id);
                if self.focused == Some(id) {
                    self.focused = None;
                }
            }
        } else if let Some(body) = event.get("WindowFocusChanged") {
            self.focused = body.get("id").and_then(Value::as_u64);
        } else if let Some(body) = event.get("WindowLayoutsChanged") {
            // `changes: Vec<(u64, WindowLayout)>`: an array of [id, layout] pairs.
            for change in body
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (Some(id), Some(layout)) = (
                    change.get(0).and_then(Value::as_u64),
                    change.get(1).filter(|l| l.is_object()),
                ) else {
                    continue;
                };
                if let Some(window) = self.windows.get_mut(&id).and_then(Value::as_object_mut) {
                    window.insert("layout".into(), layout.clone());
                }
            }
        } else if let Some(body) = event.get("WorkspacesChanged") {
            self.workspaces.clear();
            for workspace in body
                .get("workspaces")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(id) = workspace.get("id").and_then(Value::as_u64) {
                    let output = workspace
                        .get("output")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    self.workspaces.insert(id, output);
                }
            }
            // Workspaces move between outputs when outputs come and go.
            return Effect::Outputs;
        } else if event.get("ConfigLoaded").is_some() {
            // Output scale, position and transform live in the configuration.
            return Effect::Outputs;
        } else {
            return Effect::None;
        }
        Effect::Focus
    }

    pub(crate) fn focused(&self) -> Option<WindowInfo> {
        let id = self.focused?;
        let window = self.windows.get(&id)?;
        let output = window
            .get("workspace_id")
            .and_then(Value::as_u64)
            .and_then(|workspace| self.workspaces.get(&workspace))
            .and_then(Option::as_ref);
        let output_geometry = output.and_then(|name| self.outputs.get(name)).copied();
        let geometry = output_geometry.and_then(|output| {
            let layout = window.get("layout")?;
            let (tile_x, tile_y) = layout
                .get("tile_pos_in_workspace_view")
                .and_then(pair_f64)?;
            let (offset_x, offset_y) = layout
                .get("window_offset_in_tile")
                .and_then(pair_f64)
                .unwrap_or_default();
            let (width, height) = layout.get("window_size").and_then(pair_f64)?;
            Some(Rect {
                x: output.x + (tile_x + offset_x).round() as i32,
                y: output.y + (tile_y + offset_y).round() as i32,
                width: width.round() as i32,
                height: height.round() as i32,
            })
        });
        Some(WindowInfo {
            id: Some(id.to_string()),
            app_id: window
                .get("app_id")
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
            output: output.cloned(),
            output_geometry,
            fullscreen: geometry.is_some() && geometry == output_geometry,
            windowed_fullscreen: false,
            dpi: None,
            xwayland: None,
        })
    }
}

fn socket_path() -> Result<PathBuf> {
    std::env::var_os("NIRI_SOCKET")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| Error::unsupported("niri IPC", "NIRI_SOCKET is not set"))
}

/// Sends one request on a fresh connection and reads its one-line reply.
fn request(path: &Path, request: &str) -> Result<Value> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(format!("\"{request}\"\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let path = socket_path()?;
    let mut stream = UnixStream::connect(&path)
        .map_err(|err| Error::unsupported("niri IPC socket", err.to_string()))?;
    stream.write_all(b"\"EventStream\"\n")?;
    let stopper = stream.try_clone()?;
    // Fail now, not later, if this niri cannot describe its outputs.
    let outputs = parse_outputs(&request(&path, "Outputs")?)?;
    let thread = spawn_thread("niri", move || {
        let mut model = Model::default();
        model.set_outputs(outputs);
        let mut outputs_at = Instant::now();
        let mut primed = false;
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let Ok(event) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(err) = event.get("Err") {
                return emitter.lost(format!("niri: {err}"));
            }
            // The initial burst ends with the full window list; before that
            // nothing meaningful can be reported.
            primed |= event.get("WindowsChanged").is_some();
            let effect = model.apply(&event);
            if effect == Effect::None {
                continue;
            }
            if effect == Effect::Outputs || outputs_at.elapsed() > OUTPUT_MAX_AGE {
                // A failed refresh keeps the previous boxes: stale geometry
                // beats none, and a dead compositor ends the stream anyway.
                if let Ok(outputs) = request(&path, "Outputs").and_then(|r| parse_outputs(&r)) {
                    model.set_outputs(outputs);
                }
                outputs_at = Instant::now();
            }
            if primed {
                emitter.focus(model.focused());
            }
        }
        emitter.lost("niri closed the event stream");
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

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// `Reply::Ok(Response::Outputs(HashMap<String, Output>))` per niri-ipc 26.4.0.
    fn outputs_reply() -> Value {
        json!({"Ok": {"Outputs": {
            "DP-1": {
                "name": "DP-1", "make": "Dell", "model": "U2720Q", "serial": "ABC",
                "physical_size": [600, 340],
                "modes": [{"width": 3840, "height": 2160, "refresh_rate": 60000, "is_preferred": true}],
                "current_mode": 0, "is_custom_mode": false, "vrr_supported": false, "vrr_enabled": false,
                "logical": {"x": 0, "y": 0, "width": 2560, "height": 1440, "scale": 1.5, "transform": "Normal"}
            },
            "HDMI-A-1": {
                "name": "HDMI-A-1", "make": "LG", "model": "x", "serial": null,
                "physical_size": null,
                "modes": [{"width": 1920, "height": 1080, "refresh_rate": 60000, "is_preferred": true}],
                "current_mode": 0, "is_custom_mode": false, "vrr_supported": false, "vrr_enabled": false,
                "logical": {"x": 2560, "y": 180, "width": 1080, "height": 1920, "scale": 1.0, "transform": "90"}
            },
            "eDP-1": {
                "name": "eDP-1", "make": "x", "model": "y", "serial": null, "physical_size": null,
                "modes": [], "current_mode": null, "is_custom_mode": false,
                "vrr_supported": false, "vrr_enabled": false, "logical": null
            }
        }}})
    }

    /// `Event::WorkspacesChanged` per niri-ipc 26.4.0.
    fn workspaces() -> Value {
        json!({"WorkspacesChanged": {"workspaces": [
            {"id": 1, "idx": 1, "name": null, "output": "DP-1", "is_urgent": false,
             "is_active": true, "is_focused": true, "active_window_id": 2},
            {"id": 2, "idx": 1, "name": "side", "output": "HDMI-A-1", "is_urgent": false,
             "is_active": true, "is_focused": false, "active_window_id": null}
        ]}})
    }

    /// A `Window` per niri-ipc 26.4.0.
    fn window(id: u64, app_id: &str, title: &str, focused: bool, layout: Value) -> Value {
        json!({
            "id": id, "title": title, "app_id": app_id, "pid": 1000 + id,
            "workspace_id": 1, "is_focused": focused, "is_floating": false, "is_urgent": false,
            "layout": layout,
            "focus_timestamp": {"secs": 100, "nanos": 5}
        })
    }

    fn tiled(pos: Option<(f64, f64)>, size: (i32, i32), offset: (f64, f64)) -> Value {
        json!({
            "pos_in_scrolling_layout": [1, 1],
            "tile_size": [size.0 as f64 + 2.0 * offset.0, size.1 as f64 + 2.0 * offset.1],
            "window_size": [size.0, size.1],
            "tile_pos_in_workspace_view": pos.map(|(x, y)| json!([x, y])),
            "window_offset_in_tile": [offset.0, offset.1]
        })
    }

    fn primed() -> Model {
        let mut model = Model::default();
        model.set_outputs(parse_outputs(&outputs_reply()).unwrap());
        assert_eq!(model.apply(&workspaces()), Effect::Outputs);
        model
    }

    #[test]
    fn parses_outputs() {
        let outputs = parse_outputs(&outputs_reply()).unwrap();
        assert_eq!(outputs.len(), 2, "the disabled output is left out");
        assert_eq!(outputs["DP-1"], rect(0, 0, 2560, 1440));
        // `width`/`height` of a rotated output are already the logical (rotated) ones.
        assert_eq!(outputs["HDMI-A-1"], rect(2560, 180, 1080, 1920));
        assert!(matches!(
            parse_outputs(&json!({"Err": "nope"})),
            Err(Error::Ipc(_))
        ));
        assert!(parse_outputs(&json!({"Ok": "Handled"})).is_err());
    }

    #[test]
    fn follows_focus_through_events() {
        let mut model = primed();
        assert_eq!(model.apply(&json!({"Ok": "Handled"})), Effect::None);
        assert_eq!(
            model.apply(&json!({"WindowsChanged": {"windows": [
                window(1, "foot", "foot", false, tiled(None, (800, 600), (0.0, 0.0))),
                window(2, "steam_app_238960", "Path of Exile", true, tiled(None, (800, 600), (0.0, 0.0)))
            ]}})),
            Effect::Focus
        );
        let focused = model.focused().unwrap();
        assert_eq!(
            (focused.app_id.as_str(), focused.pid),
            ("steam_app_238960", Some(1002))
        );

        assert_eq!(
            model.apply(&json!({"WindowFocusChanged": {"id": 1}})),
            Effect::Focus
        );
        assert_eq!(model.focused().unwrap().app_id, "foot");

        let mut changed = window(1, "foot", "vim", true, tiled(None, (800, 600), (0.0, 0.0)));
        changed["pid"] = Value::Null;
        model.apply(&json!({"WindowOpenedOrChanged": {"window": changed}}));
        let focused = model.focused().unwrap();
        assert_eq!((focused.title.as_str(), focused.pid), ("vim", None));

        model.apply(&json!({"WindowClosed": {"id": 1}}));
        assert_eq!(model.focused(), None);
        model.apply(&json!({"WindowFocusChanged": {"id": null}}));
        assert_eq!(model.focused(), None);
        assert_eq!(
            model.apply(&json!({"WorkspaceActivated": {"id": 3, "focused": true}})),
            Effect::None
        );
        assert_eq!(
            model.apply(&json!({"ConfigLoaded": {"failed": false}})),
            Effect::Outputs
        );
    }

    #[test]
    fn geometry_from_layout_and_output() {
        let mut model = primed();
        // A tiled window with a 4 px border, 16 px from the output's corner.
        model.apply(&json!({"WindowsChanged": {"windows": [
            window(2, "steam_app_2694490", "Path of Exile 2", true,
                   tiled(Some((16.0, 16.0)), (1920, 1080), (4.0, 4.0)))
        ]}}));
        let focused = model.focused().unwrap();
        assert_eq!(focused.output.as_deref(), Some("DP-1"));
        assert_eq!(focused.output_geometry, Some(rect(0, 0, 2560, 1440)));
        assert_eq!(focused.geometry, Some(rect(20, 20, 1920, 1080)));
        assert!(!focused.fullscreen);

        // It moves: `WindowLayoutsChanged` carries [id, layout] pairs.
        assert_eq!(
            model.apply(&json!({"WindowLayoutsChanged": {"changes": [
                [2, tiled(Some((0.0, 0.0)), (2560, 1440), (0.0, 0.0))],
                [99, tiled(None, (1, 1), (0.0, 0.0))]
            ]}})),
            Effect::Focus
        );
        let focused = model.focused().unwrap();
        assert_eq!(focused.geometry, Some(rect(0, 0, 2560, 1440)));
        assert!(focused.fullscreen, "covering the output counts as fullscreen");
    }

    #[test]
    fn geometry_is_offset_by_the_output_and_absent_when_niri_omits_it() {
        let mut model = primed();
        let mut on_side = window(
            5,
            "steam_app_238960",
            "Path of Exile",
            true,
            // Fractional logical positions occur at fractional scales.
            tiled(Some((10.4, 99.6)), (800, 600), (0.0, 0.0)),
        );
        on_side["workspace_id"] = json!(2);
        on_side["is_floating"] = json!(true);
        model.apply(&json!({"WindowsChanged": {"windows": [on_side]}}));
        let focused = model.focused().unwrap();
        assert_eq!(focused.output.as_deref(), Some("HDMI-A-1"));
        assert_eq!(focused.geometry, Some(rect(2570, 280, 800, 600)));
        assert_eq!(focused.geometry_on_output(), Some(rect(10, 100, 800, 600)));

        // niri 25.11 reports no position for tiled windows; older niri has no layout at all.
        model.apply(&json!({"WindowLayoutsChanged": {"changes": [
            [5, tiled(None, (800, 600), (0.0, 0.0))]
        ]}}));
        let focused = model.focused().unwrap();
        assert_eq!(focused.geometry, None);
        assert_eq!(focused.output_geometry, Some(rect(2560, 180, 1080, 1920)));
        assert!(!focused.fullscreen);
        model.apply(&json!({"WindowsChanged": {"windows": [
            {"id": 6, "title": "old", "app_id": "foot", "pid": 1, "workspace_id": 1, "is_focused": true}
        ]}}));
        let focused = model.focused().unwrap();
        assert_eq!(
            (focused.geometry, focused.output.as_deref()),
            (None, Some("DP-1"))
        );

        // A workspace without an output (all outputs unplugged).
        model.apply(&json!({"WorkspacesChanged": {"workspaces": [
            {"id": 1, "idx": 1, "name": null, "output": null, "is_urgent": false,
             "is_active": true, "is_focused": true, "active_window_id": 6}
        ]}}));
        let focused = model.focused().unwrap();
        assert_eq!((focused.output, focused.output_geometry), (None, None));
    }
}
