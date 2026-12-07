//! Focus tracking through niri's IPC event stream.
//!
//! The client sends the JSON string `"EventStream"`, niri answers
//! `{"Ok":"Handled"}` and then streams one JSON event per line. niri reports
//! neither window geometry nor fullscreen state. Not exercised against a
//! live niri in this crate's tests.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::windows::{Emitter, Running, WindowInfo, spawn_thread};

/// niri's window list as rebuilt from events.
#[derive(Default)]
pub(crate) struct Model {
    windows: HashMap<u64, Value>,
    focused: Option<u64>,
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

    /// Applies one event line; returns true when focus information may have changed.
    pub(crate) fn apply(&mut self, event: &Value) -> bool {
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
        } else {
            return false;
        }
        true
    }

    pub(crate) fn focused(&self) -> Option<WindowInfo> {
        let id = self.focused?;
        let window = self.windows.get(&id)?;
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
            ..WindowInfo::default()
        })
    }
}

pub(crate) fn start(mut emitter: Emitter) -> Result<Running> {
    let path = std::env::var_os("NIRI_SOCKET")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::unsupported("niri IPC", "NIRI_SOCKET is not set"))?;
    let mut stream = UnixStream::connect(&path)
        .map_err(|err| Error::unsupported("niri IPC socket", err.to_string()))?;
    stream.write_all(b"\"EventStream\"\n")?;
    let stopper = stream.try_clone()?;
    let thread = spawn_thread("niri", move || {
        let mut model = Model::default();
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
            if model.apply(&event) && primed {
                emitter.focus(model.focused());
            }
        }
        emitter.lost("niri closed the event stream");
    })?;
    Ok(Running {
        thread,
        stop: Box::new(move || {
            let _ = stopper.shutdown(Shutdown::Both);
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn follows_focus_through_events() {
        let mut model = Model::default();
        assert!(!model.apply(&json!({"Ok": "Handled"})));
        assert!(model.apply(&json!({"WindowsChanged": {"windows": [
            {"id": 1, "title": "foot", "app_id": "foot", "pid": 10, "workspace_id": 1, "is_focused": false},
            {"id": 2, "title": "Path of Exile", "app_id": "steam_app_238960", "pid": 20, "workspace_id": 1, "is_focused": true}
        ]}})));
        let focused = model.focused().unwrap();
        assert_eq!(
            (focused.app_id.as_str(), focused.pid),
            ("steam_app_238960", Some(20))
        );

        assert!(model.apply(&json!({"WindowFocusChanged": {"id": 1}})));
        assert_eq!(model.focused().unwrap().app_id, "foot");

        assert!(model.apply(&json!({"WindowOpenedOrChanged": {"window":
            {"id": 1, "title": "vim", "app_id": "foot", "pid": null, "is_focused": true}}})));
        let focused = model.focused().unwrap();
        assert_eq!((focused.title.as_str(), focused.pid), ("vim", None));

        assert!(model.apply(&json!({"WindowClosed": {"id": 1}})));
        assert_eq!(model.focused(), None);
        assert!(model.apply(&json!({"WindowFocusChanged": {"id": null}})));
        assert_eq!(model.focused(), None);
        assert!(!model.apply(&json!({"WorkspaceActivated": {"id": 3, "focused": true}})));
    }
}
